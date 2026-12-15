//! The backup engine: watches the folder, scans it, uploads, reports status.
//!
//! One task owns the state. Local work (scans) runs on blocking threads and
//! is awaited in the loop; everything that talks to Drive runs in a "pass"
//! future that the loop can drop at any moment (pause, shutdown). Dropping is
//! safe: records are written only after Drive confirmed a step, and resumable
//! sessions are saved before their first byte is sent.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::auth::AuthError;
use crate::destination::{self, Destination, Resolution};
use crate::drive::{DriveApi, DriveError, RetryPolicy};
use crate::network::{Connection, Network};
use crate::now_ms;
use crate::relpath::RelPath;
use crate::scan::{self, ScanError, is_excluded};
use crate::status::{Attention, BackupState, Progress, StatusSnapshot};
use crate::store::{SharedStore, StoreError, with_store};
use crate::upload::{UploadError, Uploaded, Uploader};

/// The failure text for a file that keeps changing (not an error as such).
const CHANGING: &str = "changing";
/// Concurrent uploads.
const WORKERS: usize = 3;
/// More changed paths than this at once: scan everything instead.
const MAX_SCOPES: usize = 64;

pub enum Command {
    Pause,
    Resume,
    /// Scan everything and re-check Drive now (wake from sleep, retry after
    /// a problem was fixed).
    Rescan,
    Shutdown,
}

/// Timings, adjustable for tests.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// A file must keep its size and modification time this long.
    pub stable: Duration,
    /// Changes are gathered this long before they are scanned.
    pub debounce: Duration,
    /// Full reconciliation scans.
    pub rescan: Duration,
    /// Failed files (locked, unreadable) are retried this often.
    pub retry_failed: Duration,
    /// How often to look again while waiting (network, missing folder).
    pub poll: Duration,
    /// A file failing this long is listed in Needs attention.
    pub stuck_after: Duration,
    /// Longest wait between attempts while Drive or the network fails.
    pub max_backoff: Duration,
    pub retry: RetryPolicy,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            stable: Duration::from_secs(3),
            debounce: Duration::from_secs(1),
            rescan: Duration::from_secs(30 * 60),
            retry_failed: Duration::from_secs(60),
            poll: Duration::from_secs(15),
            stuck_after: Duration::from_secs(60 * 60),
            max_backoff: Duration::from_secs(5 * 60),
            retry: RetryPolicy::default(),
        }
    }
}

/// What is being backed up, and where to.
#[derive(Debug, Clone)]
pub struct Backup {
    pub set: i64,
    pub root: PathBuf,
    pub destination: Destination,
}

pub struct EngineHandle {
    commands: mpsc::UnboundedSender<Command>,
    status: watch::Receiver<StatusSnapshot>,
    task: JoinHandle<()>,
}

impl EngineHandle {
    pub fn send(&self, command: Command) {
        // Only fails if the engine already stopped; nothing left to tell it.
        let _ = self.commands.send(command);
    }

    pub fn status(&self) -> watch::Receiver<StatusSnapshot> {
        self.status.clone()
    }

    pub async fn shutdown(self) {
        self.send(Command::Shutdown);
        let _ = self.task.await;
    }
}

/// Starts the engine on the current tokio runtime.
pub fn start<D: DriveApi + 'static, N: Network>(
    drive: Arc<D>,
    store: Arc<SharedStore>,
    backup: Backup,
    network: N,
    timing: Timing,
    paused: bool,
) -> EngineHandle {
    let (commands, command_rx) = mpsc::unbounded_channel();
    let (events, event_rx) = mpsc::unbounded_channel();
    let (status_tx, status) = watch::channel(StatusSnapshot {
        state: BackupState::BackingUp,
        progress: None,
        last_backup_at: None,
        local_folder: Some(backup.root.display().to_string()),
        destination: Some(backup.destination.display_path.clone()),
    });
    let now = Instant::now();
    let engine = Engine {
        shared: Arc::new(Shared { drive, store, backup, timing, files_done: AtomicU64::new(0), bytes_done: AtomicU64::new(0) }),
        network,
        status: status_tx,
        events,
        watcher: None,
        paused,
        folder_missing: false,
        blocked: None,
        connection: Connection::Unmetered,
        offline_until: None,
        backoff: Duration::ZERO,
        hints: BTreeSet::new(),
        hint_deadline: None,
        full_scan_due: true,
        next_full_scan: now + timing.rescan,
        next_pass: Some(now),
        checks: Checks { destination: true, match_existing: true, removed_in_drive: true, retry_failed: false },
        uploaded_since_complete: false,
    };
    let task = tokio::spawn(engine.run(command_rx, event_rx));
    EngineHandle { commands, status, task }
}

struct Shared<D> {
    drive: Arc<D>,
    store: Arc<SharedStore>,
    backup: Backup,
    timing: Timing,
    files_done: AtomicU64,
    bytes_done: AtomicU64,
}

/// Extra work for the next pass.
#[derive(Debug, Clone, Copy)]
struct Checks {
    destination: bool,
    match_existing: bool,
    removed_in_drive: bool,
    retry_failed: bool,
}

/// Why a pass stopped early.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    Attention(Attention),
    Offline,
    /// Drive is unavailable, or something odd happened: try again later.
    Later,
    FolderMissing,
}

#[derive(Debug, Default)]
struct PassReport {
    stop: Option<Stop>,
    /// The earliest moment a waiting file becomes stable.
    next_ready_ms: Option<i64>,
    /// Some files failed and should be retried later.
    failing: bool,
    /// Files whose new content reached Drive.
    uploaded: u64,
}

type PassFuture = Pin<Box<dyn Future<Output = PassReport> + Send>>;

enum Wake {
    Command(Option<Command>),
    Event(notify::Result<notify::Event>),
    Pass(PassReport),
    Timer,
}

struct Engine<D, N> {
    shared: Arc<Shared<D>>,
    network: N,
    status: watch::Sender<StatusSnapshot>,
    events: mpsc::UnboundedSender<notify::Result<notify::Event>>,
    watcher: Option<RecommendedWatcher>,
    paused: bool,
    folder_missing: bool,
    blocked: Option<Attention>,
    connection: Connection,
    /// Requests failed for lack of a connection: wait until then.
    offline_until: Option<Instant>,
    backoff: Duration,
    hints: BTreeSet<RelPath>,
    hint_deadline: Option<Instant>,
    full_scan_due: bool,
    next_full_scan: Instant,
    next_pass: Option<Instant>,
    checks: Checks,
    /// Something was uploaded since the backup was last complete.
    uploaded_since_complete: bool,
}

impl<D: DriveApi + 'static, N: Network> Engine<D, N> {
    async fn run(
        mut self,
        mut commands: mpsc::UnboundedReceiver<Command>,
        mut events: mpsc::UnboundedReceiver<notify::Result<notify::Event>>,
    ) {
        let mut pass: Option<PassFuture> = None;
        loop {
            let now = Instant::now();
            if self.full_scan_due || now >= self.next_full_scan {
                self.full_scan().await;
            } else if self.hint_deadline.is_some_and(|deadline| now >= deadline) {
                self.scan_hints().await;
            }
            self.ensure_watcher();
            self.connection = self.network.current();
            if pass.is_none() && self.may_upload() && self.next_pass.is_some_and(|at| Instant::now() >= at) {
                self.next_pass = None;
                pass = Some(Box::pin(run_pass(self.shared.clone(), self.checks)));
                self.checks = Checks { destination: false, match_existing: false, removed_in_drive: false, retry_failed: false };
            }
            self.publish();

            let wake = self.next_wake(pass.is_some());
            let woke = tokio::select! {
                command = commands.recv() => Wake::Command(command),
                Some(event) = events.recv() => Wake::Event(event),
                report = poll_pass(&mut pass) => Wake::Pass(report),
                () = tokio::time::sleep_until(wake) => Wake::Timer,
            };
            match woke {
                Wake::Command(None | Some(Command::Shutdown)) => return,
                Wake::Command(Some(Command::Pause)) => {
                    self.paused = true;
                    pass = None; // stops uploads in flight; sessions resume later
                }
                Wake::Command(Some(Command::Resume)) => {
                    self.paused = false;
                    self.soon();
                }
                Wake::Command(Some(Command::Rescan)) => {
                    self.blocked = None;
                    self.offline_until = None;
                    self.full_scan_due = true;
                }
                Wake::Event(event) => self.on_event(event),
                Wake::Pass(report) => {
                    pass = None;
                    self.after_pass(report);
                }
                Wake::Timer => {}
            }
        }
    }

    fn soon(&mut self) {
        self.next_pass = Some(Instant::now());
    }

    fn may_upload(&self) -> bool {
        !self.paused
            && !self.folder_missing
            && self.blocked.is_none()
            && self.connection == Connection::Unmetered
            && self.offline_until.is_none_or(|until| Instant::now() >= until)
    }

    fn next_wake(&self, passing: bool) -> Instant {
        let timing = &self.shared.timing;
        let mut wake = self.next_full_scan;
        if let Some(deadline) = self.hint_deadline {
            wake = wake.min(deadline);
        }
        if !passing && let Some(at) = self.next_pass {
            // Waiting on the network or the folder: look again regularly.
            let waiting = self.folder_missing || self.connection != Connection::Unmetered || self.offline_until.is_some();
            wake = wake.min(if waiting { at.max(Instant::now() + timing.poll) } else { at });
        }
        if self.folder_missing || self.watcher.is_none() {
            wake = wake.min(Instant::now() + timing.poll);
        }
        wake
    }

    // ---- Scanning ---------------------------------------------------------------

    async fn full_scan(&mut self) {
        self.full_scan_due = false;
        self.next_full_scan = Instant::now() + self.shared.timing.rescan;
        self.hints.clear();
        self.hint_deadline = None;
        // Problems that may have been fixed meanwhile get another try.
        if !matches!(self.blocked, Some(Attention::SignInAgain)) {
            self.blocked = None;
        }
        self.checks.destination = true;
        self.checks.removed_in_drive = true;
        self.checks.retry_failed = true;
        self.scan(None).await;
    }

    async fn scan_hints(&mut self) {
        self.hint_deadline = None;
        let hints = std::mem::take(&mut self.hints);
        let mut scopes: Vec<RelPath> = Vec::new();
        for hint in hints {
            let scope = self.widen(hint);
            match scope {
                None => return self.scan(None).await,
                Some(scope) => scopes.push(scope),
            }
        }
        scopes.sort_by_key(RelPath::depth);
        let mut kept: Vec<RelPath> = Vec::new();
        for scope in scopes {
            if !kept.iter().any(|outer| scope.is_within(outer)) {
                kept.push(scope);
            }
        }
        if kept.len() > MAX_SCOPES {
            return self.scan(None).await;
        }
        for scope in kept {
            self.scan(Some(scope)).await;
        }
    }

    /// Scanning a path whose folder Backpack does not know yet would leave the
    /// file without a parent: start from the highest unknown folder instead.
    fn widen(&self, mut path: RelPath) -> Option<RelPath> {
        let set = self.shared.backup.set;
        while let Some(parent) = path.parent() {
            match with_store(&self.shared.store, |s| s.present_entry(set, &parent)) {
                Ok(Some(_)) => return Some(path),
                Ok(None) => path = parent,
                Err(_) => return None,
            }
        }
        Some(path)
    }

    async fn scan(&mut self, scope: Option<RelPath>) {
        let shared = self.shared.clone();
        let result = tokio::task::spawn_blocking(move || {
            let Backup { set, root, .. } = &shared.backup;
            let walk = scan::walk(root, scope.as_ref())?;
            with_store(&shared.store, |s| scan::apply(s, *set, root, scope.as_ref(), walk, now_ms()))
        })
        .await;
        match result {
            Ok(Ok(())) => {
                self.folder_missing = false;
                self.soon();
            }
            Ok(Err(ScanError::FolderNotFound)) => {
                if !self.folder_missing {
                    log::warn!("folder not found: {}", self.shared.backup.root.display());
                }
                self.folder_missing = true;
                self.watcher = None;
                self.full_scan_due = true; // look again when it may be back
            }
            // A database problem: try again with the next scan.
            Ok(Err(ScanError::Store(error))) => {
                log::warn!("scan could not be recorded: {error}");
                self.full_scan_due = true;
            }
            Err(error) => {
                log::warn!("scan stopped: {error}");
                self.full_scan_due = true;
            }
        }
        if self.full_scan_due {
            // Do not spin: the next attempt waits for the poll interval.
            self.full_scan_due = false;
            self.next_full_scan = Instant::now() + self.shared.timing.poll;
        }
    }

    fn on_event(&mut self, event: notify::Result<notify::Event>) {
        let Ok(event) = event else {
            self.full_scan_due = true;
            return;
        };
        if event.need_rescan() {
            self.full_scan_due = true;
            return;
        }
        if matches!(event.kind, EventKind::Access(_)) {
            return;
        }
        for path in &event.paths {
            match relative(&self.shared.backup.root, path) {
                Some(rel) if rel.as_str().split('/').any(is_excluded) => {}
                Some(rel) => {
                    self.hints.insert(rel);
                }
                None => self.full_scan_due = true,
            }
        }
        // A fixed window from the first change, so a file that never stops
        // changing cannot postpone scanning forever.
        if self.hint_deadline.is_none() && !self.hints.is_empty() {
            self.hint_deadline = Some(Instant::now() + self.shared.timing.debounce);
        }
    }

    fn ensure_watcher(&mut self) {
        if self.watcher.is_some() || self.folder_missing {
            return;
        }
        let events = self.events.clone();
        let Ok(mut watcher) = notify::recommended_watcher(move |event| {
            let _ = events.send(event);
        }) else {
            return;
        };
        if watcher.watch(&self.shared.backup.root, RecursiveMode::Recursive).is_ok() {
            self.watcher = Some(watcher);
        }
    }

    // ---- Passes -----------------------------------------------------------------

    fn after_pass(&mut self, report: PassReport) {
        let timing = self.shared.timing;
        let now = Instant::now();
        if let Some(stop) = report.stop {
            log::warn!("uploads stopped: {stop:?}");
        }
        match report.stop {
            Some(Stop::Attention(attention)) => self.blocked = Some(attention),
            Some(Stop::FolderMissing) => {
                self.folder_missing = true;
                self.next_full_scan = now;
            }
            Some(stop @ (Stop::Offline | Stop::Later)) => {
                self.backoff = (self.backoff * 2).clamp(timing.poll, timing.max_backoff);
                if stop == Stop::Offline {
                    self.offline_until = Some(now + self.backoff);
                }
                let retry = now + self.backoff;
                self.next_pass = Some(self.next_pass.map_or(retry, |at| at.min(retry)));
                // The checks that were due have not run.
                self.checks = Checks { destination: true, match_existing: true, removed_in_drive: true, retry_failed: true };
            }
            None => {
                self.backoff = Duration::ZERO;
                self.offline_until = None;
                self.uploaded_since_complete |= report.uploaded > 0;
                self.record_if_complete();
                let mut next = report.next_ready_ms.map(|at| now + Duration::from_millis(u64::try_from(at - now_ms()).unwrap_or(0)));
                if report.failing {
                    self.checks.retry_failed = true;
                    let retry = now + timing.retry_failed;
                    next = Some(next.map_or(retry, |at| at.min(retry)));
                }
                if let Some(at) = next {
                    self.next_pass = Some(self.next_pass.map_or(at, |pending| pending.min(at)));
                }
            }
        }
    }

    /// "Last backup" is the moment everything was in Drive after a change.
    fn record_if_complete(&mut self) {
        let set = self.shared.backup.set;
        let stuck_before = now_ms() - i64::try_from(self.shared.timing.stuck_after.as_millis()).unwrap_or(i64::MAX);
        let recorded = with_store(&self.shared.store, |s| {
            let pending = s.pending(set, stuck_before)?;
            let complete = pending.files == 0 && pending.folders == 0;
            if complete && (self.uploaded_since_complete || s.last_backup_at(set)?.is_none()) {
                s.set_last_backup_at(set, now_ms())?;
                return Ok::<_, StoreError>(true);
            }
            Ok(false)
        });
        if recorded.unwrap_or(false) {
            self.uploaded_since_complete = false;
        }
    }

    fn publish(&self) {
        let snapshot = self.snapshot();
        self.status.send_if_modified(|current| {
            if current.state != snapshot.state {
                log::info!("state: {:?}", snapshot.state);
            }
            let changed = *current != snapshot;
            *current = snapshot;
            changed
        });
    }

    fn snapshot(&self) -> StatusSnapshot {
        let shared = &self.shared;
        let set = shared.backup.set;
        let now = now_ms();
        let stuck_before = now - i64::try_from(shared.timing.stuck_after.as_millis()).unwrap_or(i64::MAX);
        let read = with_store(&shared.store, |s| {
            let pending = s.pending(set, stuck_before)?;
            let stuck = s.failing_since_before(set, stuck_before)?.len();
            Ok::<_, StoreError>((pending, stuck, s.last_backup_at(set)?))
        });
        let (pending, stuck, last) = read.unwrap_or_default();
        let has_work = pending.files > 0 || pending.folders > 0;
        if !has_work {
            shared.files_done.store(0, Ordering::Relaxed);
            shared.bytes_done.store(0, Ordering::Relaxed);
        }
        let offline = self.connection == Connection::Offline || self.offline_until.is_some_and(|until| Instant::now() < until);
        let state = if self.folder_missing {
            BackupState::FolderNotFound
        } else if let Some(reason) = self.blocked {
            BackupState::NeedsAttention { reason }
        } else if self.paused {
            BackupState::Paused
        } else if has_work && offline {
            BackupState::WaitingForConnection
        } else if has_work && self.connection == Connection::Metered {
            BackupState::WaitingForUnmetered
        } else if has_work && last.is_none() {
            BackupState::InitialBackup
        } else if has_work {
            BackupState::BackingUp
        } else if stuck > 0 {
            BackupState::NeedsAttention { reason: Attention::UnreadableFiles { count: u32::try_from(stuck).unwrap_or(u32::MAX) } }
        } else {
            BackupState::UpToDate
        };
        let progress = matches!(state, BackupState::InitialBackup | BackupState::BackingUp).then(|| {
            let files_done = shared.files_done.load(Ordering::Relaxed);
            let bytes_done = shared.bytes_done.load(Ordering::Relaxed);
            Progress {
                files_done,
                files_total: files_done + u64::try_from(pending.files).unwrap_or(0),
                bytes_done,
                bytes_total: bytes_done + u64::try_from(pending.bytes).unwrap_or(0),
            }
        });
        StatusSnapshot {
            state,
            progress,
            last_backup_at: last,
            local_folder: Some(shared.backup.root.display().to_string()),
            destination: Some(shared.backup.destination.display_path.clone()),
        }
    }
}

async fn poll_pass(pass: &mut Option<PassFuture>) -> PassReport {
    match pass {
        Some(future) => future.await,
        None => std::future::pending().await,
    }
}

/// The path relative to `root`, if it is inside it (and not `root` itself).
fn relative(root: &Path, path: &Path) -> Option<RelPath> {
    let rest = path.strip_prefix(root).ok()?;
    let mut names = Vec::new();
    for component in rest.components() {
        match component {
            Component::Normal(name) => names.push(name.to_str()?),
            _ => return None,
        }
    }
    RelPath::parse(&names.join("/"))
}

/// Everything that talks to Drive, in one cancellable future.
async fn run_pass<D: DriveApi>(shared: Arc<Shared<D>>, checks: Checks) -> PassReport {
    let mut report = PassReport::default();
    let Backup { set, root, destination } = &shared.backup;
    let Ok(canonical_root) = std::fs::canonicalize(root) else {
        report.stop = Some(Stop::FolderMissing);
        return report;
    };

    if checks.destination {
        match destination::resolve_known(&*shared.drive, &destination.folder).await {
            Ok(Resolution::Ready(_) | Resolution::HasFiles(_)) => {}
            Ok(Resolution::Trashed) => return stopped(Stop::Attention(Attention::DestinationTrashed)),
            Ok(Resolution::Missing) => return stopped(Stop::Attention(Attention::DestinationMissing)),
            Err(error) => return stopped(stop_for_drive(&error)),
        }
    }

    let uploader = Uploader {
        drive: &*shared.drive,
        store: &shared.store,
        set: *set,
        root,
        canonical_root,
        destination: &destination.folder,
        retry: shared.timing.retry,
    };
    let structure = async {
        if checks.match_existing && with_store(&shared.store, |s| s.match_existing(*set))? {
            uploader.match_existing().await?;
            with_store(&shared.store, |s| s.set_match_existing(*set, false))?;
        }
        if checks.removed_in_drive {
            uploader.find_removed_in_drive().await?;
        }
        uploader.create_folders().await?;
        uploader.apply_moves().await
    };
    if let Err(error) = structure.await {
        return stopped(stop_for(&error).unwrap_or(Stop::Later));
    }

    let Ok(files) = with_store(&shared.store, |s| s.files_to_upload(*set)) else {
        return stopped(Stop::Later);
    };
    let now = now_ms();
    let stable = i64::try_from(shared.timing.stable.as_millis()).unwrap_or(i64::MAX);
    let mut queue = VecDeque::new();
    let mut sizes = HashMap::new();
    for file in files {
        let changing = file.failure.as_deref() == Some(CHANGING);
        if file.failure.is_some() && !changing && !checks.retry_failed {
            report.failing = true;
            continue;
        }
        let ready_at = file.observed_at + stable;
        if ready_at > now {
            report.next_ready_ms = Some(report.next_ready_ms.map_or(ready_at, |at: i64| at.min(ready_at)));
            continue;
        }
        sizes.insert(file.id, (file.local.map_or(0, |stamp| stamp.size), file.rel_path));
        queue.push_back(file.id);
    }

    let queue = Mutex::new(queue);
    let report = Mutex::new(report);
    let worker = || async {
        loop {
            if report.lock().unwrap_or_else(std::sync::PoisonError::into_inner).stop.is_some() {
                return;
            }
            let Some(id) = queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner).pop_front() else { return };
            let result = uploader.upload_file(id).await;
            let mut report = report.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let now = now_ms();
            let noted = match result {
                Ok(outcome @ (Uploaded::Done | Uploaded::AlreadyInDrive)) => {
                    report.uploaded += u64::from(outcome == Uploaded::Done);
                    shared.files_done.fetch_add(1, Ordering::Relaxed);
                    let size = sizes.get(&id).map_or(0, |(size, _)| *size);
                    if outcome == Uploaded::Done {
                        log::info!("uploaded {}", sizes.get(&id).map_or("?", |(_, path)| path.as_str()));
                    }
                    shared.bytes_done.fetch_add(u64::try_from(size).unwrap_or(0), Ordering::Relaxed);
                    with_store(&shared.store, |s| s.clear_failure(id))
                }
                Ok(Uploaded::Changed) => {
                    report.next_ready_ms = Some(report.next_ready_ms.map_or(now + stable, |at| at.min(now + stable)));
                    with_store(&shared.store, |s| s.record_failure(id, CHANGING, now))
                }
                Ok(Uploaded::NeedsParent) => {
                    report.failing = true;
                    Ok(())
                }
                Ok(Uploaded::NotEligible) => Ok(()),
                Err(error) => {
                    log::warn!("could not upload {}: {error}", sizes.get(&id).map_or("?", |(_, path)| path.as_str()));
                    match stop_for(&error) {
                        Some(stop) => {
                            report.stop = Some(stop);
                            Ok(())
                        }
                        None => {
                            report.failing = true;
                            with_store(&shared.store, |s| s.record_failure(id, &failure_text(&error), now))
                        }
                    }
                }
            };
            if noted.is_err() && report.stop.is_none() {
                report.stop = Some(Stop::Later);
            }
        }
    };
    let workers: Vec<_> = (0..WORKERS).map(|_| worker()).collect();
    join_all(workers).await;
    report.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Runs futures concurrently on this task and waits for all of them.
async fn join_all<F: Future<Output = ()>>(futures: Vec<F>) {
    let mut futures: Vec<Pin<Box<F>>> = futures.into_iter().map(Box::pin).collect();
    std::future::poll_fn(|cx| {
        futures.retain_mut(|future| future.as_mut().poll(cx).is_pending());
        if futures.is_empty() { std::task::Poll::Ready(()) } else { std::task::Poll::Pending }
    })
    .await;
}

fn stopped(stop: Stop) -> PassReport {
    PassReport { stop: Some(stop), ..PassReport::default() }
}

/// Errors that stop all uploads; `None` for a problem with one file.
fn stop_for(error: &UploadError) -> Option<Stop> {
    match error {
        UploadError::Drive(DriveError::Api { .. }) | UploadError::Local(_) | UploadError::Mismatch => None,
        UploadError::Drive(error) => Some(stop_for_drive(error)),
        UploadError::Store(_) => Some(Stop::Later),
    }
}

fn stop_for_drive(error: &DriveError) -> Stop {
    match error {
        DriveError::Auth(AuthError::Network(_)) | DriveError::Network(_) => Stop::Offline,
        DriveError::Auth(_) => Stop::Attention(Attention::SignInAgain),
        DriveError::StorageFull => Stop::Attention(Attention::DriveFull),
        // NotFound here: the destination or a folder vanished; the next pass
        // re-checks the destination and Drive's copies first.
        DriveError::NotFound | DriveError::Unavailable | DriveError::Api { .. } => Stop::Later,
    }
}

fn failure_text(error: &UploadError) -> String {
    match error {
        UploadError::Local(_) => "unreadable".into(),
        UploadError::Mismatch => "verification".into(),
        UploadError::Drive(DriveError::Api { status, reason }) => format!("drive {status} {reason}"),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::fake::FakeDrive;
    use crate::drive::{DriveId, FOLDER_MIME_TYPE};
    use crate::store::Store;

    #[derive(Clone)]
    struct FakeNetwork(Arc<Mutex<Connection>>);

    impl Network for FakeNetwork {
        fn current(&self) -> Connection {
            *self.0.lock().unwrap()
        }
    }

    struct Running {
        _dir: tempfile::TempDir,
        root: PathBuf,
        drive: Arc<FakeDrive>,
        store: Arc<SharedStore>,
        backup: Backup,
        destination: DriveId,
        network: FakeNetwork,
        handle: EngineHandle,
    }

    fn timing() -> Timing {
        Timing {
            stable: Duration::from_millis(150),
            debounce: Duration::from_millis(100),
            rescan: Duration::from_secs(3600),
            retry_failed: Duration::from_millis(300),
            poll: Duration::from_millis(150),
            stuck_after: Duration::from_secs(3600),
            max_backoff: Duration::from_millis(500),
            retry: RetryPolicy::immediate(2),
        }
    }

    fn start_with(files: &[(&str, &[u8])]) -> Running {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Docs");
        for (rel, content) in files {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        std::fs::create_dir_all(&root).unwrap();
        let store = Store::open(&dir.path().join("backpack.sqlite")).unwrap();
        let set = store.create_backup_set(&root).unwrap().id;
        let store = Arc::new(SharedStore::new(store));
        let drive = Arc::new(FakeDrive::default());
        let backpack = drive.insert(&DriveId::my_drive(), "Backpack", FOLDER_MIME_TYPE);
        let destination = drive.insert(&backpack, "Docs", FOLDER_MIME_TYPE);
        let network = FakeNetwork(Arc::new(Mutex::new(Connection::Unmetered)));
        let backup = Backup {
            set,
            root: root.clone(),
            destination: Destination { folder: destination.clone(), display_path: "Backpack › Docs".into() },
        };
        let handle = start(drive.clone(), store.clone(), backup.clone(), network.clone(), timing(), false);
        Running { _dir: dir, root, drive, store, backup, destination, network, handle }
    }

    impl Running {
        async fn wait_for(&self, what: &str, done: impl Fn(&StatusSnapshot, &FakeDrive) -> bool) -> StatusSnapshot {
            let mut status = self.handle.status();
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let snapshot = status.borrow_and_update().clone();
                if done(&snapshot, &self.drive) {
                    return snapshot;
                }
                let _ = tokio::time::timeout(Duration::from_millis(50), status.changed()).await;
                assert!(Instant::now() < deadline, "timed out waiting for {what}; last status {:?}", snapshot.state);
            }
        }

        async fn up_to_date(&self) -> StatusSnapshot {
            self.wait_for("up to date", |s, _| s.state == BackupState::UpToDate).await
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = self.drive.children_of(&self.destination).into_iter().map(|i| i.name).collect();
            names.sort();
            names
        }

        fn write(&self, rel: &str, content: &[u8]) {
            std::fs::write(self.root.join(rel), content).unwrap();
        }

        /// Quits the app and starts it again on the same database file.
        async fn restart(mut self) -> Self {
            self.handle.shutdown().await;
            drop(self.store);
            let store = Arc::new(SharedStore::new(Store::open(&self._dir.path().join("backpack.sqlite")).unwrap()));
            self.handle = start(self.drive.clone(), store.clone(), self.backup.clone(), self.network.clone(), timing(), false);
            self.store = store;
            self
        }

        fn uploads(&self) -> usize {
            self.drive.log().iter().filter(|op| op.starts_with("create") || op.starts_with("update")).count()
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_restart_picks_up_pending_uploads() {
        let app = start_with(&[("a.txt", b"alpha"), ("Sub/b.txt", b"beta")]);
        *app.network.0.lock().unwrap() = Connection::Metered;
        app.wait_for("waiting", |s, _| s.state == BackupState::WaitingForUnmetered).await;
        let app = app.restart().await;
        *app.network.0.lock().unwrap() = Connection::Unmetered;
        app.up_to_date().await;
        assert_eq!(app.names(), ["Sub", "a.txt"]);
        app.handle.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn network_interruptions_are_retried_without_loss() {
        let app = start_with(&[]);
        app.up_to_date().await;
        app.drive.fail_next_uploads(4);
        app.write("a.txt", b"alpha");
        app.write("b.txt", b"beta");
        app.wait_for("both uploaded", |s, d| s.state == BackupState::UpToDate && d.children_of(&app.destination).len() == 2).await;
        for (name, content) in [("a.txt", b"alpha".as_slice()), ("b.txt", b"beta")] {
            assert_eq!(app.drive.content(&app.drive.child(&app.destination, name).id), content);
        }
        app.handle.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn repeated_events_without_new_content_upload_nothing() {
        let app = start_with(&[("a.txt", b"alpha")]);
        app.up_to_date().await;
        let uploads = app.uploads();
        for _ in 0..5 {
            app.write("a.txt", b"alpha"); // same bytes, new modification time
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        tokio::time::sleep(Duration::from_millis(800)).await;
        app.up_to_date().await;
        assert_eq!(app.uploads(), uploads, "identical content is not sent again");
        app.handle.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_still_being_written_is_uploaded_once_it_settles() {
        use std::io::Write;
        let app = start_with(&[]);
        app.up_to_date().await;
        let mut file = std::fs::File::create(app.root.join("growing.log")).unwrap();
        for n in 0..15 {
            writeln!(file, "line {n}").unwrap();
            file.flush().unwrap();
            tokio::time::sleep(Duration::from_millis(60)).await;
            assert_eq!(app.uploads(), 0, "uploaded while still being written");
        }
        drop(file);
        app.wait_for("uploaded", |s, d| s.state == BackupState::UpToDate && d.children_of(&app.destination).len() == 1).await;
        let uploaded = app.drive.child(&app.destination, "growing.log");
        assert_eq!(app.drive.content(&uploaded.id), std::fs::read(app.root.join("growing.log")).unwrap());
        assert_eq!(app.uploads(), 1);
        app.handle.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn backs_up_then_follows_new_changes() {
        let app = start_with(&[("a.txt", b"alpha"), ("Sub/b.txt", b"beta")]);
        let first = app.up_to_date().await;
        assert!(first.last_backup_at.is_some());
        assert_eq!(app.names(), ["Sub", "a.txt"]);

        app.write("c.txt", b"gamma");
        app.wait_for("c.txt in Drive", |s, d| s.state == BackupState::UpToDate && d.children_of(&app.destination).len() == 3).await;
        let c = app.drive.child(&app.destination, "c.txt");
        assert_eq!(app.drive.content(&c.id), b"gamma");
        app.handle.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pause_holds_uploads_until_resumed() {
        let app = start_with(&[("a.txt", b"alpha")]);
        app.up_to_date().await;
        app.handle.send(Command::Pause);
        app.wait_for("paused", |s, _| s.state == BackupState::Paused).await;

        app.write("later.txt", b"later");
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert_eq!(app.handle.status().borrow().state, BackupState::Paused, "changes are noticed, not uploaded");
        assert_eq!(app.names(), ["a.txt"]);

        app.handle.send(Command::Resume);
        app.wait_for("later.txt uploaded", |s, d| s.state == BackupState::UpToDate && d.children_of(&app.destination).len() == 2).await;
        app.handle.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn waits_for_an_unmetered_connection() {
        let app = start_with(&[]);
        app.up_to_date().await;
        *app.network.0.lock().unwrap() = Connection::Metered;
        app.write("a.txt", b"alpha");
        app.wait_for("waiting for unmetered", |s, _| s.state == BackupState::WaitingForUnmetered).await;
        assert!(app.names().is_empty());

        *app.network.0.lock().unwrap() = Connection::Offline;
        app.wait_for("waiting for connection", |s, _| s.state == BackupState::WaitingForConnection).await;

        *app.network.0.lock().unwrap() = Connection::Unmetered;
        app.wait_for("uploaded", |s, d| s.state == BackupState::UpToDate && d.children_of(&app.destination).len() == 1).await;
        app.handle.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_missing_folder_is_never_treated_as_deleted() {
        let app = start_with(&[("a.txt", b"alpha")]);
        app.up_to_date().await;
        let operations = app.drive.log().len();
        let away = app.root.with_file_name("Docs-unplugged");
        // Wait out the watcher's handle on the folder (Windows locks it briefly).
        let mut renamed = false;
        for _ in 0..50 {
            if std::fs::rename(&app.root, &away).is_ok() {
                renamed = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(renamed, "could not take the folder away");
        app.handle.send(Command::Rescan);
        app.wait_for("folder not found", |s, _| s.state == BackupState::FolderNotFound).await;
        let set_entries = with_store(&app.store, |s| s.present_ids_in(1, None)).unwrap();
        assert_eq!(set_entries.len(), 1, "records are kept while the folder is missing");

        std::fs::rename(&away, &app.root).unwrap();
        app.up_to_date().await;
        assert_eq!(app.drive.log().len(), operations, "nothing uploaded again, nothing changed in Drive");
        app.handle.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_trashed_destination_stops_and_asks() {
        let app = start_with(&[("a.txt", b"alpha")]);
        app.up_to_date().await;
        app.drive.trash(&app.destination);
        app.write("b.txt", b"beta");
        app.handle.send(Command::Rescan);
        app.wait_for("destination trashed", |s, _| {
            s.state == BackupState::NeedsAttention { reason: Attention::DestinationTrashed }
        })
        .await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(app.drive.log().iter().all(|op| !op.contains("b.txt")), "nothing is written into the trash");
        app.handle.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn local_deletes_never_reach_drive() {
        let app = start_with(&[("a.txt", b"alpha"), ("Sub/b.txt", b"beta")]);
        app.up_to_date().await;
        let (items, operations) = (app.drive.len(), app.drive.log().len());
        std::fs::remove_file(app.root.join("a.txt")).unwrap();
        std::fs::remove_dir_all(app.root.join("Sub")).unwrap();
        tokio::time::sleep(Duration::from_millis(600)).await;
        app.handle.send(Command::Rescan);
        app.up_to_date().await;
        assert_eq!((app.drive.len(), app.drive.log().len()), (items, operations));
        assert_eq!(app.names(), ["Sub", "a.txt"]);
        app.handle.shutdown().await;
    }

    #[test]
    fn event_paths_become_relative_paths() {
        let root = Path::new(r"D:\Docs");
        assert_eq!(relative(root, Path::new(r"D:\Docs\a\b.txt")), RelPath::parse("a/b.txt"));
        assert_eq!(relative(root, root), None);
        assert_eq!(relative(root, Path::new(r"D:\Other\x")), None);
    }
}

//! The application around the engines: the setup steps, Google sign-in, the
//! folders being backed up (one engine each), the destination question,
//! settings, and which status the window shows.
//!
//! The desktop shell calls these methods for the user's actions and shows
//! [`Controller::status`]. Nothing here depends on Tauri, so the whole flow
//! is tested against the fake Drive.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

use crate::auth::{AccessTokens, AuthEndpoints, AuthError, CredentialManager, GoogleSession, OAuthClient};
use crate::destination::{self, Destination, Resolution};
use crate::drive::{DriveApi, DriveError, HttpDrive};
use crate::engine::{self, Backup, Command, EngineHandle, Timing, UploadPool};
use crate::folders::{self, Refusal, SystemFolders};
use crate::network::Network;
use crate::now_ms;
use crate::status::{Attention, BackupState, FolderStatus, Progress, SetupStep, StatusSnapshot};
use crate::store::{BackupSet, SharedStore, StoreError, same_path, with_store};

const PAUSED: &str = "paused";
const START_AT_LOGIN_ASKED: &str = "start_at_login_asked";
const ACCOUNT: &str = "account";

/// What went wrong with an action, as a code the interface turns into words.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("the chosen path is not a folder")]
    NotAFolder,
    #[error(transparent)]
    Refused(#[from] Refusal),
    #[error(transparent)]
    Auth(#[from] AuthError),
    #[error(transparent)]
    Drive(#[from] DriveError),
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl AppError {
    /// A stable code for the interface (`ui/src/lib/copy.ts`).
    pub fn code(&self) -> &'static str {
        match self {
            AppError::NotAFolder => "notAFolder",
            AppError::Refused(Refusal::Overlaps) => "overlaps",
            AppError::Refused(Refusal::SystemFolder) => "systemFolder",
            AppError::Auth(AuthError::ClientConfig(_)) => "googleClientMissing",
            AppError::Auth(AuthError::Denied | AuthError::ScopeNotGranted) => "signInDenied",
            AppError::Auth(AuthError::TimedOut) => "signInTimedOut",
            AppError::Auth(AuthError::Browser(_)) => "browser",
            AppError::Auth(AuthError::Network(_)) | AppError::Drive(DriveError::Network(_) | DriveError::Auth(AuthError::Network(_))) => {
                "offline"
            }
            _ => "failed",
        }
    }
}

/// Access to the user's Google account. A trait so tests can use the fake Drive.
pub trait Google: Send + Sync + 'static {
    type Drive: DriveApi + 'static;

    fn is_signed_in(&self) -> Result<bool, AuthError>;

    /// The browser sign-in; ends early when `cancel` resolves.
    fn sign_in(&self, cancel: impl Future<Output = ()> + Send) -> impl Future<Output = Result<(), AuthError>> + Send;

    /// Forgets the stored sign-in. Drive is not touched.
    fn sign_out(&self) -> impl Future<Output = Result<(), AuthError>> + Send;

    fn drive(&self) -> Result<Arc<Self::Drive>, AuthError>;
}

/// Opens a URL in the user's browser.
pub type OpenBrowser = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// The real Google account: client file in Backpack's folder, refresh token
/// in Credential Manager, sign-in in the default browser.
pub struct GoogleAccount {
    pub http: reqwest::Client,
    /// A client file here takes precedence (development, or your own client)…
    pub client_file: PathBuf,
    /// …over the client built into release builds (`BACKPACK_GOOGLE_CLIENT`).
    pub built_in: Option<&'static str>,
    pub open_browser: OpenBrowser,
}

impl GoogleAccount {
    fn session(&self) -> Result<GoogleSession<CredentialManager>, AuthError> {
        let client = match self.built_in {
            Some(json) if !self.client_file.exists() => OAuthClient::from_google_json(json)?,
            _ => OAuthClient::load(&self.client_file)?,
        };
        Ok(GoogleSession::new(self.http.clone(), client, AuthEndpoints::default(), CredentialManager::open()?))
    }
}

impl Google for GoogleAccount {
    type Drive = HttpDrive<GoogleSession<CredentialManager>>;

    fn is_signed_in(&self) -> Result<bool, AuthError> {
        use crate::auth::SecretStore;
        Ok(CredentialManager::open()?.load()?.is_some())
    }

    async fn sign_in(&self, cancel: impl Future<Output = ()> + Send) -> Result<(), AuthError> {
        let session = self.session()?;
        let open = self.open_browser.clone();
        session.sign_in(move |url| open(url.as_str()), cancel).await?;
        // Fail now, not on the first upload, if the new sign-in cannot be used.
        session.access_token().await.map(|_| ())
    }

    async fn sign_out(&self) -> Result<(), AuthError> {
        use crate::auth::SecretStore;
        CredentialManager::open()?.delete()
    }

    fn drive(&self) -> Result<Arc<Self::Drive>, AuthError> {
        Ok(Arc::new(HttpDrive::new(self.http.clone(), self.session()?)))
    }
}

/// Settings-view data (`ui/src/lib/status.ts` → `Details`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Details {
    pub account: Option<String>,
    pub start_at_login: bool,
    pub version: String,
    pub issues: Vec<Issue>,
    pub recent: Vec<Recent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Issue {
    /// Relative path, with Windows separators.
    pub path: String,
    /// A code: link, online-only, unreadable, unsupported-name, changing, verification, drive.
    pub reason: String,
    /// The folder's name in Drive.
    pub folder: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Recent {
    pub name: String,
    /// Where it is; with several folders it starts with the folder's name.
    pub folder: String,
    pub at: i64,
}

/// Recent files shown in Settings.
const RECENT: usize = 20;

struct Running {
    engine: EngineHandle,
    forward: JoinHandle<()>,
}

/// What the window shows instead of the folders' combined state: a setup
/// step, the sign-in, or the question about an existing destination.
struct Screen {
    state: BackupState,
    /// The folder it is about.
    set: Option<i64>,
    destination: Option<String>,
}

/// Everything the window's status is made of.
#[derive(Default)]
struct View {
    sets: Vec<BackupSet>,
    /// Each running engine's latest status.
    engines: BTreeMap<i64, StatusSnapshot>,
    screen: Option<Screen>,
}

/// The status the window shows, rebuilt whenever a part of it changes.
struct Board {
    status: watch::Sender<StatusSnapshot>,
    view: Mutex<View>,
}

impl Board {
    fn update(&self, change: impl FnOnce(&mut View)) {
        let snapshot = {
            let mut view = self.view.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            change(&mut view);
            view.snapshot()
        };
        self.status.send_if_modified(|current| {
            let changed = *current != snapshot;
            *current = snapshot;
            changed
        });
    }
}

impl View {
    fn snapshot(&self) -> StatusSnapshot {
        let folders: Vec<FolderStatus> = self
            .sets
            .iter()
            .map(|set| {
                let engine = self.engines.get(&set.id);
                FolderStatus {
                    id: set.id,
                    name: set.name.clone(),
                    local_folder: set.local_root.display().to_string(),
                    destination: set.destination.as_ref().map(|d| d.display_path.clone()),
                    state: engine.map_or(BackupState::Connecting, |s| s.state),
                    progress: engine.and_then(|s| s.progress),
                }
            })
            .collect();
        if let Some(screen) = &self.screen {
            let set = screen.set.and_then(|id| self.sets.iter().find(|set| set.id == id));
            return StatusSnapshot {
                state: screen.state,
                progress: None,
                last_backup_at: None,
                local_folder: set.map(|set| set.local_root.display().to_string()),
                destination: screen.destination.clone().or_else(|| set.and_then(|set| set.destination.as_ref()).map(|d| d.display_path.clone())),
                folders,
                subject: None,
            };
        }
        // "Last backup" is honest for every folder: the oldest of them.
        let last_backup_at = self
            .sets
            .iter()
            .map(|set| self.engines.get(&set.id).and_then(|s| s.last_backup_at))
            .collect::<Option<Vec<i64>>>()
            .and_then(|times| times.into_iter().min());
        combine(folders, last_backup_at)
    }
}

/// The one state the window shows for several folders: the one that matters most.
fn combine(folders: Vec<FolderStatus>, last_backup_at: Option<i64>) -> StatusSnapshot {
    let Some(top) = folders.iter().min_by_key(|folder| rank(folder.state)) else {
        return snapshot(BackupState::Setup { step: SetupStep::ChooseFolder });
    };
    let busy = |state: BackupState| matches!(state, BackupState::BackingUp | BackupState::InitialBackup);
    let state = match top.state {
        state if busy(state) && folders.iter().any(|f| f.state == BackupState::BackingUp) => BackupState::BackingUp,
        state => state,
    };
    let several = folders.len() > 1;
    // A problem with one folder names it; problems with the account don't.
    let subject = (several && matches!(rank(top.state), 1 | 2)).then(|| top.name.clone());
    let progress = busy(state).then(|| {
        folders.iter().filter_map(|f| f.progress).fold(Progress { files_done: 0, files_total: 0, bytes_done: 0, bytes_total: 0 }, |sum, p| Progress {
            files_done: sum.files_done + p.files_done,
            files_total: sum.files_total + p.files_total,
            bytes_done: sum.bytes_done + p.bytes_done,
            bytes_total: sum.bytes_total + p.bytes_total,
        })
    });
    let only = (!several).then(|| &folders[0]);
    StatusSnapshot {
        state,
        progress,
        last_backup_at,
        local_folder: only.map(|f| f.local_folder.clone()),
        destination: only.and_then(|f| f.destination.clone()),
        subject,
        folders,
    }
}

/// Lower comes first: needs attention › folder not found › backing up ›
/// waiting › paused › up to date.
fn rank(state: BackupState) -> u8 {
    match state {
        BackupState::NeedsAttention { reason: Attention::SignInAgain | Attention::DriveFull } => 0,
        BackupState::NeedsAttention { .. } => 1,
        BackupState::FolderNotFound => 2,
        BackupState::BackingUp | BackupState::InitialBackup => 3,
        BackupState::WaitingForConnection | BackupState::WaitingForUnmetered => 4,
        BackupState::Connecting | BackupState::Setup { .. } | BackupState::ConfirmDestination => 5,
        BackupState::Paused => 6,
        BackupState::UpToDate => 7,
    }
}

pub struct Controller<G: Google, N: Network + Clone> {
    google: G,
    network: N,
    timing: Timing,
    store: Arc<SharedStore>,
    /// Backpack's data folder, never backed up even if inside a chosen folder.
    own_data: PathBuf,
    system: SystemFolders,
    board: Arc<Board>,
    pool: Arc<UploadPool>,
    /// One Drive client for every folder; replaced when the sign-in changes.
    drive: Mutex<Option<Arc<G::Drive>>>,
    /// Serialises the flow; holds the running engines by backup set.
    flow: tokio::sync::Mutex<BTreeMap<i64, Running>>,
    /// A destination found with files in it, waiting for the user's choice.
    question: Mutex<Option<(i64, Destination)>>,
    cancel: Mutex<Option<oneshot::Sender<()>>>,
}

impl<G: Google, N: Network + Clone> Controller<G, N> {
    pub fn new(google: G, network: N, timing: Timing, store: Arc<SharedStore>, own_data: PathBuf) -> Self {
        let (status, _) = watch::channel(snapshot(BackupState::Setup { step: SetupStep::ChooseFolder }));
        Self {
            google,
            network,
            timing,
            store,
            own_data,
            system: SystemFolders::from_env(),
            board: Arc::new(Board { status, view: Mutex::new(View::default()) }),
            pool: Arc::default(),
            drive: Mutex::new(None),
            flow: tokio::sync::Mutex::new(BTreeMap::new()),
            question: Mutex::new(None),
            cancel: Mutex::new(None),
        }
    }

    pub fn status(&self) -> watch::Receiver<StatusSnapshot> {
        self.board.status.subscribe()
    }

    /// Shows the right first screen, or starts backing up.
    pub async fn start(&self) -> Result<(), AppError> {
        let mut flow = self.flow.lock().await;
        self.route(&mut flow).await
    }

    /// Setup's folder, or "Change folder" while there is one: the new folder
    /// takes the old one's place. The old backup stays in Drive, untouched.
    pub async fn choose_folder(&self, path: &Path) -> Result<(), AppError> {
        if !path.is_dir() {
            return Err(AppError::NotAFolder);
        }
        let mut flow = self.flow.lock().await;
        let sets = self.db(|s| s.backup_sets())?;
        if sets.len() > 1 {
            drop(flow);
            return self.add_folder(path).await;
        }
        if !sets.iter().any(|set| same_path(&set.local_root, path)) {
            folders::check(path, &[], &self.own_data, &self.system)?;
            for set in &sets {
                self.stop_engine(&mut flow, set.id).await;
                self.db(|s| s.stop_backup_set(set.id))?;
            }
            self.question_take();
            self.add(path)?;
            log::info!("folder chosen: {}", path.display());
        }
        self.route(&mut flow).await
    }

    /// Backs up one more folder.
    pub async fn add_folder(&self, path: &Path) -> Result<(), AppError> {
        if !path.is_dir() {
            return Err(AppError::NotAFolder);
        }
        let mut flow = self.flow.lock().await;
        let sets = self.db(|s| s.backup_sets())?;
        if sets.iter().any(|set| same_path(&set.local_root, path)) {
            return Ok(());
        }
        let roots: Vec<PathBuf> = sets.into_iter().map(|set| set.local_root).collect();
        folders::check(path, &roots, &self.own_data, &self.system)?;
        self.add(path)?;
        log::info!("folder added: {}", path.display());
        self.route(&mut flow).await
    }

    /// Stops backing up one folder. Its Drive copy and its records stay, so
    /// adding it again continues where it left off.
    pub async fn stop_folder(&self, id: i64) -> Result<(), AppError> {
        let mut flow = self.flow.lock().await;
        self.stop_engine(&mut flow, id).await;
        self.db(|s| s.stop_backup_set(id))?;
        {
            let mut question = self.question.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if question.as_ref().is_some_and(|(set, _)| *set == id) {
                *question = None;
            }
        }
        log::info!("folder stopped: {id}");
        self.route(&mut flow).await
    }

    pub async fn connect(&self) -> Result<(), AppError> {
        let mut flow = self.flow.lock().await;
        self.stop_all(&mut flow).await;
        self.forget_drive();
        let (cancel, cancelled) = oneshot::channel();
        *self.cancel.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cancel);
        self.show(BackupState::Connecting, None, None);
        let result = self
            .google
            .sign_in(async {
                let _ = cancelled.await;
            })
            .await;
        self.cancel.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        match result {
            Ok(()) => {
                log::info!("signed in to Google");
                self.route(&mut flow).await
            }
            Err(error) => {
                if !matches!(error, AuthError::Cancelled) {
                    log::warn!("sign-in failed: {error}");
                }
                self.route(&mut flow).await?;
                match error {
                    AuthError::Cancelled => Ok(()),
                    error => Err(error.into()),
                }
            }
        }
    }

    pub fn cancel_connect(&self) {
        if let Some(cancel) = self.cancel.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
            let _ = cancel.send(());
        }
    }

    /// The user chose to continue the backup already in the destination.
    pub async fn continue_existing(&self) -> Result<(), AppError> {
        let mut flow = self.flow.lock().await;
        if let Some((set, found)) = self.question_take() {
            self.db(|s| {
                s.set_destination(set, &found)?;
                s.set_match_existing(set, true)
            })?;
        }
        self.route(&mut flow).await
    }

    /// A new destination beside any existing one: for the folder asked about
    /// ("Start a new one"), or for `folder` when its old one is in the trash
    /// or gone.
    pub async fn start_new(&self, folder: Option<i64>) -> Result<(), AppError> {
        let mut flow = self.flow.lock().await;
        let asked = self.question_take().map(|(set, _)| set);
        let Some(set) = folder.or(asked).map(|id| self.db(|s| s.backup_set(id))).transpose()?.flatten() else {
            return self.route(&mut flow).await;
        };
        let fresh = destination::create_fresh(&*self.drive()?, &set.name).await?;
        // Records of the old destination must not lead uploads there: a fresh
        // set for the same folder takes the old one's place.
        let target = if set.destination.is_some() {
            self.stop_engine(&mut flow, set.id).await;
            let target = self.db(|s| s.create_named_backup_set(&set.local_root, &set.name))?.id;
            self.db(|s| s.stop_backup_set(set.id))?;
            target
        } else {
            set.id
        };
        self.db(|s| s.set_destination(target, &fresh))?;
        log::info!("new backup folder: {}", fresh.display_path);
        self.route(&mut flow).await
    }

    /// The start-at-sign-in question was answered (the shell set it up).
    pub async fn start_at_login_answered(&self) -> Result<(), AppError> {
        let mut flow = self.flow.lock().await;
        self.db(|s| s.set_setting(START_AT_LOGIN_ASKED, Some("1")))?;
        self.route(&mut flow).await
    }

    pub async fn pause(&self) -> Result<(), AppError> {
        self.set_paused(true).await
    }

    pub async fn resume(&self) -> Result<(), AppError> {
        self.set_paused(false).await
    }

    /// Scan everything and re-check Drive (after wake from sleep).
    pub async fn rescan(&self) {
        for running in self.flow.lock().await.values() {
            running.engine.send(Command::Rescan);
        }
    }

    /// Stops backing up and forgets the sign-in. Drive is untouched.
    pub async fn disconnect(&self) -> Result<(), AppError> {
        let mut flow = self.flow.lock().await;
        self.stop_all(&mut flow).await;
        self.google.sign_out().await?;
        self.forget_drive();
        self.db(|s| s.set_setting(ACCOUNT, None))?;
        log::info!("disconnected from Google");
        self.route(&mut flow).await
    }

    /// Stops the engines before the app quits.
    pub async fn shutdown(&self) {
        self.stop_all(&mut *self.flow.lock().await).await;
    }

    pub fn details(&self, start_at_login: bool) -> Result<Details, AppError> {
        let account = self.db(|s| s.setting(ACCOUNT))?;
        let sets = self.db(|s| s.backup_sets())?;
        let several = sets.len() > 1;
        let stuck_before = now_ms() - i64::try_from(self.timing.stuck_after.as_millis()).unwrap_or(i64::MAX);
        let windows = |path: &str| path.replace('/', "\\");
        let mut issues = Vec::new();
        let mut recent = Vec::new();
        for set in sets {
            let (skipped, stuck, activity) =
                self.db(|s| Ok::<_, StoreError>((s.skipped(set.id)?, s.failing_since_before(set.id, stuck_before)?, s.recent_activity(set.id)?)))?;
            issues.extend(skipped.into_iter().map(|(path, reason)| Issue { path: windows(path.as_str()), reason, folder: set.name.clone() }));
            issues.extend(stuck.into_iter().map(|entry| Issue {
                path: windows(entry.rel_path.as_str()),
                reason: match entry.failure.as_deref() {
                    Some(code @ ("changing" | "unreadable" | "verification")) => code.into(),
                    _ => "drive".into(),
                },
                folder: set.name.clone(),
            }));
            recent.extend(activity.into_iter().map(|(path, at)| {
                let parent = path.parent().map(|p| windows(p.as_str()));
                let folder = match (several, parent) {
                    (true, Some(parent)) => format!("{} › {parent}", set.name),
                    (true, None) => set.name.clone(),
                    (false, parent) => parent.unwrap_or_default(),
                };
                Recent { name: path.name().into(), folder, at }
            }));
        }
        recent.sort_by_key(|item| std::cmp::Reverse(item.at));
        recent.truncate(RECENT);
        Ok(Details { account, start_at_login, version: version(), issues, recent })
    }

    /// A folder's backup in Google Drive's web interface.
    pub fn drive_folder_url(&self, folder: i64) -> Result<Option<String>, AppError> {
        Ok(self
            .db(|s| s.backup_set(folder))?
            .and_then(|set| set.destination)
            .map(|d| format!("https://drive.google.com/drive/folders/{}", d.folder)))
    }

    /// A folder being backed up, to open on this PC.
    pub fn local_folder(&self, folder: i64) -> Result<Option<PathBuf>, AppError> {
        Ok(self.db(|s| s.backup_set(folder))?.map(|set| set.local_root))
    }

    pub fn is_paused(&self) -> Result<bool, AppError> {
        Ok(self.db(|s| s.setting(PAUSED))?.is_some())
    }

    // ---- The flow -----------------------------------------------------------------

    /// Decides what comes next from what is stored, and shows it.
    async fn route(&self, flow: &mut BTreeMap<i64, Running>) -> Result<(), AppError> {
        let sets = self.db(|s| s.backup_sets())?;
        let stale: Vec<i64> = flow.keys().copied().filter(|id| !sets.iter().any(|set| set.id == *id)).collect();
        for id in stale {
            self.stop_engine(flow, id).await;
        }
        self.board.update(|view| view.sets.clone_from(&sets));
        let Some(first) = sets.first() else {
            self.show(BackupState::Setup { step: SetupStep::ChooseFolder }, None, None);
            return Ok(());
        };
        if !self.google.is_signed_in()? {
            self.stop_all(flow).await;
            self.show(BackupState::Setup { step: SetupStep::ConnectDrive }, Some(first.id), None);
            return Ok(());
        }
        self.remember_account().await?;
        if let Some(set) = sets.iter().find(|set| set.destination.is_none()) {
            // The other folders keep backing up meanwhile.
            self.start_engines(flow, &sets)?;
            let asked = self.question.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
            if let Some((_, found)) = asked.filter(|(id, _)| *id == set.id) {
                self.show(BackupState::ConfirmDestination, Some(set.id), Some(found.display_path));
                return Ok(());
            }
            return self.find_destination(flow, set, sets.len() > 1).await;
        }
        if self.db(|s| s.setting(START_AT_LOGIN_ASKED))?.is_none() {
            self.show(BackupState::Setup { step: SetupStep::StartAtLogin }, Some(first.id), None);
            return Ok(());
        }
        self.start_engines(flow, &sets)?;
        self.board.update(|view| view.screen = None);
        Ok(())
    }

    /// Starts an engine for every folder that has a destination and none yet.
    fn start_engines(&self, flow: &mut BTreeMap<i64, Running>, sets: &[BackupSet]) -> Result<(), AppError> {
        let paused = self.is_paused()?;
        for set in sets {
            let Some(destination) = set.destination.clone() else { continue };
            if flow.contains_key(&set.id) {
                continue;
            }
            let engine = engine::start(
                self.drive()?,
                self.store.clone(),
                Backup {
                    set: set.id,
                    skip: crate::scan::own_data_inside(&set.local_root, &self.own_data),
                    root: set.local_root.clone(),
                    destination,
                },
                self.network.clone(),
                self.timing,
                paused,
                self.pool.clone(),
            );
            let mut engine_status = engine.status();
            let board = self.board.clone();
            let id = set.id;
            let forward = tokio::spawn(async move {
                loop {
                    let snapshot = engine_status.borrow_and_update().clone();
                    board.update(|view| {
                        view.engines.insert(id, snapshot);
                    });
                    if engine_status.changed().await.is_err() {
                        return;
                    }
                }
            });
            flow.insert(set.id, Running { engine, forward });
        }
        Ok(())
    }

    async fn find_destination(&self, flow: &mut BTreeMap<i64, Running>, set: &BackupSet, others: bool) -> Result<(), AppError> {
        // A folder being added shows as "Setting up" in the list; only setup takes over the window.
        if !others {
            self.show(BackupState::Connecting, Some(set.id), None);
        }
        let resolved = match self.drive() {
            Ok(drive) => destination::resolve_by_name(&*drive, &set.name).await.map_err(AppError::from),
            Err(error) => Err(error.into()),
        };
        let error = match resolved {
            Ok(Resolution::Ready(found)) => {
                self.db(|s| s.set_destination(set.id, &found))?;
                return Box::pin(self.route(flow)).await;
            }
            Ok(Resolution::HasFiles(found)) => {
                let shown = found.display_path.clone();
                *self.question.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some((set.id, found));
                self.show(BackupState::ConfirmDestination, Some(set.id), Some(shown));
                return Ok(());
            }
            Ok(Resolution::Trashed | Resolution::Missing) => AppError::Drive(DriveError::NotFound),
            Err(error) => error,
        };
        if others {
            // A folder being added: leave it out for now, the others carry on.
            self.db(|s| s.stop_backup_set(set.id))?;
            Box::pin(self.route(flow)).await?;
        } else {
            self.show(BackupState::Setup { step: SetupStep::ConnectDrive }, Some(set.id), None);
        }
        Err(error)
    }

    /// A folder to back up: the stopped set if it was backed up before, or a new one.
    fn add(&self, path: &Path) -> Result<(), StoreError> {
        self.db(|s| match s.stopped_set_for(path)? {
            Some(set) => s.restart_backup_set(set.id),
            None => s.create_named_backup_set(path, &destination::unique_name(path, &s.taken_names()?)).map(|_| ()),
        })
    }

    /// The account shown in Settings. Best effort: offline it is fetched next time.
    async fn remember_account(&self) -> Result<(), AppError> {
        if self.db(|s| s.setting(ACCOUNT))?.is_some() {
            return Ok(());
        }
        match self.drive()?.account_email().await {
            Ok(email) => self.db(|s| s.set_setting(ACCOUNT, Some(&email)))?,
            Err(error) => log::warn!("account email: {error}"),
        }
        Ok(())
    }

    async fn set_paused(&self, paused: bool) -> Result<(), AppError> {
        let flow = self.flow.lock().await;
        self.db(|s| s.set_setting(PAUSED, paused.then_some("1")))?;
        for running in flow.values() {
            running.engine.send(if paused { Command::Pause } else { Command::Resume });
        }
        Ok(())
    }

    fn show(&self, state: BackupState, set: Option<i64>, destination: Option<String>) {
        self.board.update(|view| view.screen = Some(Screen { state, set, destination }));
    }

    async fn stop_engine(&self, flow: &mut BTreeMap<i64, Running>, id: i64) {
        if let Some(running) = flow.remove(&id) {
            running.forward.abort();
            running.engine.shutdown().await;
        }
        self.board.update(|view| {
            view.engines.remove(&id);
        });
    }

    async fn stop_all(&self, flow: &mut BTreeMap<i64, Running>) {
        let ids: Vec<i64> = flow.keys().copied().collect();
        for id in ids {
            self.stop_engine(flow, id).await;
        }
    }

    fn drive(&self) -> Result<Arc<G::Drive>, AuthError> {
        let mut cached = self.drive.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(drive) = cached.as_ref() {
            return Ok(drive.clone());
        }
        let drive = self.google.drive()?;
        *cached = Some(drive.clone());
        Ok(drive)
    }

    fn forget_drive(&self) {
        self.drive.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    }

    fn question_take(&self) -> Option<(i64, Destination)> {
        self.question.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
    }

    fn db<T, E>(&self, work: impl FnOnce(&crate::store::Store) -> Result<T, E>) -> Result<T, E> {
        with_store(&self.store, work)
    }
}

fn snapshot(state: BackupState) -> StatusSnapshot {
    StatusSnapshot { state, progress: None, last_backup_at: None, local_folder: None, destination: None, folders: Vec::new(), subject: None }
}

fn version() -> String {
    env!("CARGO_PKG_VERSION").into()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use super::*;
    use crate::drive::fake::FakeDrive;
    use crate::drive::{DriveId, FOLDER_MIME_TYPE, RetryPolicy};
    use crate::network::Connection;
    use crate::store::Store;

    #[derive(Default)]
    struct FakeGoogle {
        drive: Arc<FakeDrive>,
        signed_in: AtomicBool,
        deny: AtomicBool,
        /// Sign-in waits for cancellation instead of finishing.
        hang: AtomicBool,
    }

    impl Google for Arc<FakeGoogle> {
        type Drive = FakeDrive;

        fn is_signed_in(&self) -> Result<bool, AuthError> {
            Ok(self.signed_in.load(Ordering::SeqCst))
        }

        async fn sign_in(&self, cancel: impl Future<Output = ()> + Send) -> Result<(), AuthError> {
            if self.hang.load(Ordering::SeqCst) {
                cancel.await;
                return Err(AuthError::Cancelled);
            }
            if self.deny.load(Ordering::SeqCst) {
                return Err(AuthError::Denied);
            }
            self.signed_in.store(true, Ordering::SeqCst);
            Ok(())
        }

        async fn sign_out(&self) -> Result<(), AuthError> {
            self.signed_in.store(false, Ordering::SeqCst);
            Ok(())
        }

        fn drive(&self) -> Result<Arc<FakeDrive>, AuthError> {
            Ok(self.drive.clone())
        }
    }

    #[derive(Clone)]
    struct Online;

    impl Network for Online {
        fn current(&self) -> Connection {
            Connection::Unmetered
        }
    }

    struct Fixture {
        dir: tempfile::TempDir,
        google: Arc<FakeGoogle>,
        app: Arc<Controller<Arc<FakeGoogle>, Online>>,
    }

    fn timing() -> Timing {
        Timing {
            stable: Duration::from_millis(100),
            debounce: Duration::from_millis(50),
            retry: RetryPolicy::immediate(2),
            poll: Duration::from_millis(100),
            ..Timing::default()
        }
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir(dir.path().join("Documents")).unwrap();
            let google = Arc::new(FakeGoogle::default());
            let app = Self::controller(&dir, &google);
            Self { dir, google, app }
        }

        fn controller(dir: &tempfile::TempDir, google: &Arc<FakeGoogle>) -> Arc<Controller<Arc<FakeGoogle>, Online>> {
            let store = Arc::new(SharedStore::new(Store::open(&dir.path().join("backpack.sqlite")).unwrap()));
            Arc::new(Controller::new(google.clone(), Online, timing(), store, dir.path().join("Documents").join("Backpack data")))
        }

        /// Quit and start again on the same database.
        async fn relaunch(&mut self) {
            self.app.shutdown().await;
            self.app = Self::controller(&self.dir, &self.google);
            self.app.start().await.unwrap();
        }

        fn folder(&self) -> PathBuf {
            self.dir.path().join("Documents")
        }

        fn state(&self) -> BackupState {
            self.app.status().borrow().state
        }

        async fn wait_for(&self, wanted: BackupState) {
            let mut status = self.app.status();
            let waited = tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    if status.borrow_and_update().state == wanted {
                        return;
                    }
                    let _ = status.changed().await;
                }
            })
            .await;
            assert!(waited.is_ok(), "never reached {wanted:?}; now {:?}", self.state());
        }

        fn backpack_folder(&self) -> DriveId {
            self.google.drive.child(&DriveId::my_drive(), "Backpack").id
        }
    }

    const CHOOSE: BackupState = BackupState::Setup { step: SetupStep::ChooseFolder };
    const CONNECT: BackupState = BackupState::Setup { step: SetupStep::ConnectDrive };
    const ASK_LOGIN: BackupState = BackupState::Setup { step: SetupStep::StartAtLogin };

    #[tokio::test(flavor = "multi_thread")]
    async fn first_run_walks_through_setup_into_the_backup() {
        let fx = Fixture::new();
        std::fs::write(fx.folder().join("a.txt"), b"alpha").unwrap();
        fx.app.start().await.unwrap();
        assert_eq!(fx.state(), CHOOSE);

        fx.app.choose_folder(&fx.folder()).await.unwrap();
        assert_eq!(fx.state(), CONNECT);
        assert_eq!(fx.app.status().borrow().local_folder, Some(fx.folder().display().to_string()));

        fx.app.connect().await.unwrap();
        assert_eq!(fx.state(), ASK_LOGIN);
        assert_eq!(fx.app.status().borrow().destination.as_deref(), Some("Backpack › Documents"));

        fx.app.start_at_login_answered().await.unwrap();
        fx.wait_for(BackupState::UpToDate).await;
        let documents = fx.google.drive.child(&fx.backpack_folder(), "Documents");
        assert_eq!(fx.google.drive.children_of(&documents.id).len(), 1);
        let details = fx.app.details(false).unwrap();
        assert_eq!(details.recent[0].name, "a.txt");
        assert!(details.account.is_some(), "account shown in Settings");
        fx.app.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn backpacks_own_data_folder_is_never_backed_up() {
        let fx = Fixture::new();
        // The user backs up a folder that holds Backpack's own data (e.g. their whole profile).
        let data = fx.folder().join("Backpack data");
        std::fs::create_dir_all(data.join("logs")).unwrap();
        std::fs::write(data.join("logs").join("backpack.log"), b"started").unwrap();
        std::fs::write(fx.folder().join("a.txt"), b"alpha").unwrap();
        fx.google.signed_in.store(true, Ordering::SeqCst);
        fx.app.choose_folder(&fx.folder()).await.unwrap();
        fx.app.start_at_login_answered().await.unwrap();
        fx.wait_for(BackupState::UpToDate).await;

        // It keeps changing, as the log does with every upload.
        for n in 0..5 {
            std::fs::write(data.join("logs").join("backpack.log"), format!("line {n}")).unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        tokio::time::sleep(Duration::from_millis(600)).await;
        fx.wait_for(BackupState::UpToDate).await;
        let documents = fx.google.drive.child(&fx.backpack_folder(), "Documents");
        let names: Vec<String> = fx.google.drive.children_of(&documents.id).into_iter().map(|i| i.name).collect();
        assert_eq!(names, ["a.txt"]);
        fx.app.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_existing_backup_is_never_reused_without_asking() {
        let fx = Fixture::new();
        let backpack = fx.google.drive.insert(&DriveId::my_drive(), "Backpack", FOLDER_MIME_TYPE);
        let old = fx.google.drive.insert(&backpack, "Documents", FOLDER_MIME_TYPE);
        let kept = fx.google.drive.insert_file(&old, "a.txt", b"alpha");
        std::fs::write(fx.folder().join("a.txt"), b"alpha").unwrap();
        fx.google.signed_in.store(true, Ordering::SeqCst);
        fx.app.start().await.unwrap();
        fx.app.choose_folder(&fx.folder()).await.unwrap();
        assert_eq!(fx.state(), BackupState::ConfirmDestination);

        fx.app.continue_existing().await.unwrap();
        fx.app.start_at_login_answered().await.unwrap();
        fx.wait_for(BackupState::UpToDate).await;
        assert_eq!(fx.google.drive.children_of(&old).len(), 1, "identical file linked, not uploaded again");
        assert_eq!(fx.google.drive.revisions(&kept).len(), 1);
        fx.app.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn starting_a_new_backup_leaves_the_old_one_alone() {
        let fx = Fixture::new();
        let backpack = fx.google.drive.insert(&DriveId::my_drive(), "Backpack", FOLDER_MIME_TYPE);
        let old = fx.google.drive.insert(&backpack, "Documents", FOLDER_MIME_TYPE);
        fx.google.drive.insert_file(&old, "a.txt", b"older");
        std::fs::write(fx.folder().join("a.txt"), b"newer").unwrap();
        fx.google.signed_in.store(true, Ordering::SeqCst);
        fx.app.choose_folder(&fx.folder()).await.unwrap();
        fx.app.start_new(None).await.unwrap();
        assert_eq!(fx.app.status().borrow().destination.as_deref(), Some("Backpack › Documents (2)"));
        fx.app.start_at_login_answered().await.unwrap();
        fx.wait_for(BackupState::UpToDate).await;
        assert_eq!(fx.google.drive.content(&fx.google.drive.child(&old, "a.txt").id), b"older");
        fx.app.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_refused_or_cancelled_sign_in_returns_to_the_connect_step() {
        let fx = Fixture::new();
        fx.app.choose_folder(&fx.folder()).await.unwrap();
        fx.google.deny.store(true, Ordering::SeqCst);
        let error = fx.app.connect().await.unwrap_err();
        assert_eq!(error.code(), "signInDenied");
        assert_eq!(fx.state(), CONNECT);

        fx.google.deny.store(false, Ordering::SeqCst);
        fx.google.hang.store(true, Ordering::SeqCst);
        let app = fx.app.clone();
        let connecting = tokio::spawn(async move { app.connect().await });
        fx.wait_for(BackupState::Connecting).await;
        fx.app.cancel_connect();
        connecting.await.unwrap().unwrap();
        assert_eq!(fx.state(), CONNECT);
        assert_eq!(fx.google.drive.len(), 0, "nothing created in Drive");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pause_survives_a_restart_and_disconnect_keeps_drive() {
        let mut fx = Fixture::new();
        fx.google.signed_in.store(true, Ordering::SeqCst);
        fx.app.choose_folder(&fx.folder()).await.unwrap();
        fx.app.start_at_login_answered().await.unwrap();
        fx.wait_for(BackupState::UpToDate).await;
        fx.app.pause().await.unwrap();
        fx.wait_for(BackupState::Paused).await;

        fx.relaunch().await;
        fx.wait_for(BackupState::Paused).await;
        fx.app.resume().await.unwrap();
        fx.wait_for(BackupState::UpToDate).await;

        let items = fx.google.drive.len();
        fx.app.disconnect().await.unwrap();
        assert_eq!(fx.state(), CONNECT);
        assert!(!fx.google.signed_in.load(Ordering::SeqCst));
        assert_eq!(fx.google.drive.len(), items);

        // Signing in again goes straight back to the same backup.
        fx.app.connect().await.unwrap();
        fx.wait_for(BackupState::UpToDate).await;
        assert_eq!(fx.google.drive.children_of(&fx.backpack_folder()).len(), 1);
        fx.app.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn choosing_another_folder_starts_a_separate_backup() {
        let fx = Fixture::new();
        fx.google.signed_in.store(true, Ordering::SeqCst);
        fx.app.choose_folder(&fx.folder()).await.unwrap();
        fx.app.start_at_login_answered().await.unwrap();
        fx.wait_for(BackupState::UpToDate).await;

        let photos = fx.dir.path().join("Photos");
        std::fs::create_dir(&photos).unwrap();
        fx.app.choose_folder(&photos).await.unwrap();
        fx.wait_for(BackupState::UpToDate).await;
        let mut names: Vec<String> = fx.google.drive.children_of(&fx.backpack_folder()).into_iter().map(|i| i.name).collect();
        names.sort();
        assert_eq!(names, ["Documents", "Photos"]);
        assert!(matches!(fx.app.choose_folder(&photos.join("missing")).await, Err(AppError::NotAFolder)));
        fx.app.shutdown().await;
    }

    /// A second folder beside Documents, set up and backed up.
    async fn two_folders(fx: &Fixture) -> PathBuf {
        std::fs::write(fx.folder().join("a.txt"), b"alpha").unwrap();
        fx.google.signed_in.store(true, Ordering::SeqCst);
        fx.app.choose_folder(&fx.folder()).await.unwrap();
        fx.app.start_at_login_answered().await.unwrap();
        fx.wait_for(BackupState::UpToDate).await;
        let photos = fx.dir.path().join("Photos");
        std::fs::create_dir(&photos).unwrap();
        std::fs::write(photos.join("p.jpg"), b"picture").unwrap();
        fx.app.add_folder(&photos).await.unwrap();
        fx.wait_for(BackupState::UpToDate).await;
        photos
    }

    fn drive_folder(fx: &Fixture, name: &str) -> DriveId {
        fx.google.drive.child(&fx.backpack_folder(), name).id
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn several_folders_are_backed_up_side_by_side() {
        let fx = Fixture::new();
        let photos = two_folders(&fx).await;
        let status = fx.app.status().borrow().clone();
        let names: Vec<&str> = status.folders.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["Documents", "Photos"], "in the order they were added");
        assert_eq!(status.local_folder, None, "with several folders the rows say where");
        assert!(status.last_backup_at.is_some());
        assert_eq!(fx.google.drive.children_of(&drive_folder(&fx, "Photos")).len(), 1);

        // A change in either folder is backed up.
        std::fs::write(photos.join("q.jpg"), b"another").unwrap();
        std::fs::write(fx.folder().join("b.txt"), b"beta").unwrap();
        let mut status = fx.app.status();
        tokio::time::timeout(Duration::from_secs(10), async {
            while fx.google.drive.children_of(&drive_folder(&fx, "Photos")).len() < 2
                || fx.google.drive.children_of(&drive_folder(&fx, "Documents")).len() < 2
            {
                let _ = tokio::time::timeout(Duration::from_millis(50), status.changed()).await;
            }
        })
        .await
        .unwrap();
        fx.app.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_missing_folder_names_itself_and_the_others_keep_going() {
        let fx = Fixture::new();
        let photos = two_folders(&fx).await;
        let away = fx.dir.path().join("Photos unplugged");
        std::fs::rename(&photos, &away).unwrap();
        fx.app.rescan().await;
        fx.wait_for(BackupState::FolderNotFound).await;
        assert_eq!(fx.app.status().borrow().subject.as_deref(), Some("Photos"));

        std::fs::write(fx.folder().join("b.txt"), b"beta").unwrap();
        let documents = drive_folder(&fx, "Documents");
        tokio::time::timeout(Duration::from_secs(10), async {
            while fx.google.drive.children_of(&documents).len() < 2 {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("Documents kept backing up");
        assert_eq!(fx.google.drive.children_of(&drive_folder(&fx, "Photos")).len(), 1, "nothing in Drive changed");

        std::fs::rename(&away, &photos).unwrap();
        fx.app.rescan().await;
        fx.wait_for(BackupState::UpToDate).await;
        fx.app.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stopping_a_folder_changes_nothing_in_drive_and_adding_it_again_continues() {
        let fx = Fixture::new();
        let photos = two_folders(&fx).await;
        let items = fx.google.drive.len();
        let picture = fx.google.drive.child(&drive_folder(&fx, "Photos"), "p.jpg").id;
        let id = fx.app.status().borrow().folders[1].id;

        fx.app.stop_folder(id).await.unwrap();
        fx.wait_for(BackupState::UpToDate).await;
        assert_eq!(fx.app.status().borrow().folders.len(), 1);
        assert_eq!(fx.google.drive.len(), items, "the Drive copy stays");
        std::fs::write(photos.join("later.jpg"), b"not backed up").unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(fx.google.drive.len(), items, "a stopped folder is not backed up");

        fx.app.add_folder(&photos).await.unwrap();
        fx.wait_for(BackupState::UpToDate).await;
        assert_eq!(fx.app.status().borrow().folders[1].id, id, "the same backup continues, without asking");
        assert_eq!(fx.google.drive.revisions(&picture).len(), 1, "nothing uploaded again");
        assert_eq!(fx.google.drive.children_of(&drive_folder(&fx, "Photos")).len(), 2);
        fx.app.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn overlapping_folders_are_refused() {
        let fx = Fixture::new();
        two_folders(&fx).await;
        let inside = fx.folder().join("Work");
        std::fs::create_dir(&inside).unwrap();
        let error = fx.app.add_folder(&inside).await.unwrap_err();
        assert_eq!(error.code(), "overlaps");
        assert_eq!(fx.app.add_folder(fx.dir.path()).await.unwrap_err().code(), "overlaps", "a folder around them");
        assert_eq!(fx.app.status().borrow().folders.len(), 2);
        fx.app.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_folder_with_the_same_name_gets_its_own_drive_folder() {
        let fx = Fixture::new();
        two_folders(&fx).await;
        let other = fx.dir.path().join("Old").join("Photos");
        std::fs::create_dir_all(&other).unwrap();
        fx.app.add_folder(&other).await.unwrap();
        fx.wait_for(BackupState::UpToDate).await;
        let letter = destination::unique_name(&other, &["Photos".into()]);
        let status = fx.app.status().borrow().clone();
        assert_eq!(status.folders[2].name, letter);
        assert_eq!(status.folders[2].destination, Some(format!("Backpack › {letter}")));
        fx.app.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn one_pause_holds_every_folder_including_one_added_while_paused() {
        let fx = Fixture::new();
        two_folders(&fx).await;
        fx.app.pause().await.unwrap();
        fx.wait_for(BackupState::Paused).await;
        let music = fx.dir.path().join("Music");
        std::fs::create_dir(&music).unwrap();
        std::fs::write(music.join("song.mp3"), b"la la").unwrap();
        fx.app.add_folder(&music).await.unwrap();
        fx.wait_for(BackupState::Paused).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(fx.app.status().borrow().folders.iter().all(|f| f.state == BackupState::Paused));
        assert!(fx.google.drive.children_of(&drive_folder(&fx, "Music")).is_empty(), "nothing uploaded while paused");

        fx.app.resume().await.unwrap();
        fx.wait_for(BackupState::UpToDate).await;
        assert_eq!(fx.google.drive.children_of(&drive_folder(&fx, "Music")).len(), 1);
        fx.app.shutdown().await;
    }

    #[test]
    fn the_state_that_matters_most_is_shown() {
        let row = |id, state| FolderStatus { id, name: format!("F{id}"), local_folder: String::new(), destination: None, state, progress: None };
        let busy = Progress { files_done: 1, files_total: 3, bytes_done: 10, bytes_total: 30 };
        let shown = combine(
            vec![row(1, BackupState::UpToDate), FolderStatus { progress: Some(busy), ..row(2, BackupState::InitialBackup) }, row(3, BackupState::FolderNotFound)],
            Some(5),
        );
        assert_eq!(shown.state, BackupState::FolderNotFound);
        assert_eq!(shown.subject.as_deref(), Some("F3"));

        let shown = combine(vec![row(1, BackupState::UpToDate), FolderStatus { progress: Some(busy), ..row(2, BackupState::InitialBackup) }], None);
        assert_eq!(shown.state, BackupState::InitialBackup);
        assert_eq!(shown.progress, Some(busy));
        assert_eq!(shown.subject, None);

        let full = BackupState::NeedsAttention { reason: Attention::DriveFull };
        let shown = combine(vec![row(1, BackupState::FolderNotFound), row(2, full)], None);
        assert_eq!((shown.state, shown.subject), (full, None), "an account problem is shown once, for all");
    }
}

//! Test harness: the real engine on a temporary folder and database file,
//! with the fake Drive and a network whose state the test sets.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use crate::destination::Destination;
use crate::drive::fake::{FakeDrive, Revision};
use crate::drive::{DriveId, FOLDER_MIME_TYPE, RemoteItem, RetryPolicy};
use crate::engine::{self, Backup, EngineHandle, Timing};
use crate::network::{Connection, Network};
use crate::status::{BackupState, StatusSnapshot};
use crate::store::{SharedStore, Store};

#[derive(Clone)]
pub struct FakeNetwork(Arc<Mutex<Connection>>);

impl FakeNetwork {
    pub fn set(&self, connection: Connection) {
        *self.0.lock().unwrap() = connection;
    }
}

impl Network for FakeNetwork {
    fn current(&self) -> Connection {
        *self.0.lock().unwrap()
    }
}

pub fn timing() -> Timing {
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

pub struct Running {
    pub dir: tempfile::TempDir,
    pub root: PathBuf,
    pub drive: Arc<FakeDrive>,
    pub store: Arc<SharedStore>,
    pub backup: Backup,
    pub destination: DriveId,
    pub network: FakeNetwork,
    pub handle: EngineHandle,
}

/// The backed-up folder `Docs` with these files; its Drive folder `Backpack › Docs`.
pub fn prepare(files: &[(&str, &[u8])]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Docs");
    std::fs::create_dir_all(&root).unwrap();
    for (rel, content) in files {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    (dir, root)
}

pub fn start_with(files: &[(&str, &[u8])]) -> Running {
    let (dir, root) = prepare(files);
    let drive = Arc::new(FakeDrive::default());
    let backpack = drive.insert(&DriveId::my_drive(), "Backpack", FOLDER_MIME_TYPE);
    let destination = drive.insert(&backpack, "Docs", FOLDER_MIME_TYPE);
    start_on(dir, root, drive, destination, false)
}

/// Starts the engine for `root` into an existing Drive folder.
pub fn start_on(dir: tempfile::TempDir, root: PathBuf, drive: Arc<FakeDrive>, destination: DriveId, match_existing: bool) -> Running {
    let store = Store::open(&dir.path().join("backpack.sqlite")).unwrap();
    let set = store.create_backup_set(&root).unwrap().id;
    store.set_match_existing(set, match_existing).unwrap();
    let store = Arc::new(SharedStore::new(store));
    let network = FakeNetwork(Arc::new(Mutex::new(Connection::Unmetered)));
    let backup = Backup {
        set,
        root: root.clone(),
        destination: Destination { folder: destination.clone(), display_path: "Backpack › Docs".into() },
        skip: None,
    };
    let handle = engine::start(drive.clone(), store.clone(), backup.clone(), network.clone(), timing(), false, Default::default());
    Running { dir, root, drive, store, backup, destination, network, handle }
}

impl Running {
    pub async fn wait_for(&self, what: &str, done: impl Fn(&StatusSnapshot, &FakeDrive) -> bool) -> StatusSnapshot {
        self.wait_up_to(Duration::from_secs(20), what, done).await
    }

    /// For timing runs.
    pub async fn wait_for_long(&self, what: &str, done: impl Fn(&StatusSnapshot, &FakeDrive) -> bool) -> StatusSnapshot {
        self.wait_up_to(Duration::from_secs(1800), what, done).await
    }

    async fn wait_up_to(&self, limit: Duration, what: &str, done: impl Fn(&StatusSnapshot, &FakeDrive) -> bool) -> StatusSnapshot {
        let mut status = self.handle.status();
        let deadline = Instant::now() + limit;
        loop {
            let snapshot = status.borrow_and_update().clone();
            if done(&snapshot, &self.drive) {
                return snapshot;
            }
            let _ = tokio::time::timeout(Duration::from_millis(50), status.changed()).await;
            assert!(Instant::now() < deadline, "timed out waiting for {what}; last status {:?}", snapshot.state);
        }
    }

    pub async fn up_to_date(&self) -> StatusSnapshot {
        self.wait_for("up to date", |s, _| s.state == BackupState::UpToDate).await
    }

    /// Waits until Drive holds exactly the local tree, then for the engine to settle.
    pub async fn mirrored(&self) {
        let local = self.local_tree();
        self.wait_for("Drive matches the folder", |s, _| s.state == BackupState::UpToDate && self.drive_tree() == local).await;
    }

    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.drive.children_of(&self.destination).into_iter().map(|i| i.name).collect();
        names.sort();
        names
    }

    pub fn write(&self, rel: &str, content: &[u8]) {
        let path = self.root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    /// The Drive item at a path below the destination.
    pub fn remote(&self, rel: &str) -> RemoteItem {
        let mut item: Option<RemoteItem> = None;
        for name in rel.split('/') {
            let parent = item.map_or(self.destination.clone(), |i| i.id);
            item = Some(self.drive.child(&parent, name));
        }
        item.unwrap()
    }

    /// Quits the app and starts it again on the same database file.
    pub async fn restart(self) -> Self {
        self.restart_after(|_, _| {}).await
    }

    /// Quits the app, runs `meanwhile` (on the folder and Drive) while it is not running, then starts it again.
    pub async fn restart_after(mut self, meanwhile: impl FnOnce(&Path, &FakeDrive)) -> Self {
        self.handle.shutdown().await;
        meanwhile(&self.root, &self.drive);
        drop(self.store);
        let store = Arc::new(SharedStore::new(Store::open(&self.dir.path().join("backpack.sqlite")).unwrap()));
        self.handle = engine::start(self.drive.clone(), store.clone(), self.backup.clone(), self.network.clone(), timing(), false, Default::default());
        self.store = store;
        self
    }

    /// Content uploads (new files and new versions).
    pub fn uploads(&self) -> usize {
        self.drive.log().iter().filter(|op| op.starts_with("create") || op.starts_with("update")).count()
    }

    /// Every file and folder below the root: `Some(content)` for files.
    pub fn local_tree(&self) -> BTreeMap<String, Option<Vec<u8>>> {
        let mut tree = BTreeMap::new();
        walk_local(&self.root, &self.root, &mut tree);
        tree
    }

    /// The same for the Drive copy (files: their current content).
    pub fn drive_tree(&self) -> BTreeMap<String, Option<Vec<u8>>> {
        let mut tree = BTreeMap::new();
        self.walk_drive(&self.destination, "", &mut tree);
        tree
    }

    fn walk_drive(&self, folder: &DriveId, prefix: &str, tree: &mut BTreeMap<String, Option<Vec<u8>>>) {
        for item in self.drive.children_of(folder) {
            let path = format!("{prefix}{}", item.name);
            if item.is_folder() {
                tree.insert(path.clone(), None);
                self.walk_drive(&item.id, &format!("{path}/"), tree);
            } else {
                tree.insert(path, Some(self.drive.content(&item.id)));
            }
        }
    }
}

fn walk_local(root: &Path, dir: &Path, tree: &mut BTreeMap<String, Option<Vec<u8>>>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
        if path.is_dir() {
            tree.insert(rel, None);
            walk_local(root, &path, tree);
        } else {
            tree.insert(rel, Some(std::fs::read(&path).unwrap()));
        }
    }
}

/// Deterministic content of a given length; `seed` makes versions differ.
pub fn pattern(length: usize, seed: u8) -> Vec<u8> {
    (0..length).map(|n| (n % 251) as u8 ^ seed).collect()
}

/// Every local file with its content and modification time, to prove nothing changed.
pub fn local_state(root: &Path) -> BTreeMap<PathBuf, (Option<Vec<u8>>, SystemTime)> {
    fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, (Option<Vec<u8>>, SystemTime)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = std::fs::metadata(&path).unwrap();
            if meta.is_dir() {
                out.insert(path.clone(), (None, meta.modified().unwrap()));
                walk(&path, out);
            } else {
                out.insert(path.clone(), (Some(std::fs::read(&path).unwrap()), meta.modified().unwrap()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, &mut out);
    out
}

/// Nothing that existed in Drive before is gone, trashed, renamed away or
/// rewritten: every earlier item is still there, with all its earlier revisions.
pub fn assert_nothing_lost(before: &[(RemoteItem, Vec<Revision>)], drive: &FakeDrive) {
    let now = drive.everything();
    for (item, revisions) in before {
        let (current, current_revisions) =
            now.iter().find(|(i, _)| i.id == item.id).unwrap_or_else(|| panic!("{} was removed from Drive", item.name));
        assert!(!current.trashed || item.trashed, "{} was trashed", item.name);
        assert_eq!(current.name, item.name, "{} was renamed", item.name);
        assert_eq!(current.parents, item.parents, "{} was moved", item.name);
        assert!(
            current_revisions.len() >= revisions.len() && current_revisions[..revisions.len()] == revisions[..],
            "an earlier version of {} was lost",
            item.name
        );
    }
}

/// Backpack's only operations on Drive: create, add a version, move/rename,
/// keep a revision. No deletes, trashing or downloads exist to log.
pub fn assert_only_additive_operations(drive: &FakeDrive) {
    for op in drive.log() {
        assert!(
            ["create ", "update ", "mkdir ", "move ", "keep "].iter().any(|allowed| op.starts_with(allowed)),
            "unexpected Drive operation: {op}"
        );
    }
}

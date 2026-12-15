//! The application around the engine: the setup steps, Google sign-in, the
//! destination question, settings, and which status the window shows.
//!
//! The desktop shell calls these methods for the user's actions and shows
//! [`Controller::status`]. Nothing here depends on Tauri, so the whole flow
//! is tested against the fake Drive.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

use crate::auth::{AccessTokens, AuthEndpoints, AuthError, CredentialManager, GoogleSession, OAuthClient};
use crate::destination::{self, Destination, Resolution};
use crate::drive::{DriveApi, DriveError, HttpDrive};
use crate::engine::{self, Backup, Command, EngineHandle, Timing};
use crate::network::Network;
use crate::now_ms;
use crate::status::{BackupState, SetupStep, StatusSnapshot};
use crate::store::{BackupSet, SharedStore, StoreError, with_store};

const PAUSED: &str = "paused";
const START_AT_LOGIN_ASKED: &str = "start_at_login_asked";
const ACCOUNT: &str = "account";

/// What went wrong with an action, as a code the interface turns into words.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("the chosen path is not a folder")]
    NotAFolder,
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Recent {
    pub name: String,
    pub folder: String,
    pub at: i64,
}

struct Running {
    engine: EngineHandle,
    forward: JoinHandle<()>,
}

pub struct Controller<G: Google, N: Network + Clone> {
    google: G,
    network: N,
    timing: Timing,
    store: Arc<SharedStore>,
    /// Backpack's data folder, never backed up even if inside the chosen folder.
    own_data: PathBuf,
    status: Arc<watch::Sender<StatusSnapshot>>,
    /// Serialises the flow; holds the running engine, if any.
    flow: tokio::sync::Mutex<Option<Running>>,
    /// A destination found with files in it, waiting for the user's choice.
    pending: Mutex<Option<Destination>>,
    cancel: Mutex<Option<oneshot::Sender<()>>>,
}

impl<G: Google, N: Network + Clone> Controller<G, N> {
    pub fn new(google: G, network: N, timing: Timing, store: Arc<SharedStore>, own_data: PathBuf) -> Self {
        let (status, _) = watch::channel(snapshot(BackupState::Setup { step: SetupStep::ChooseFolder }, None, None));
        Self {
            google,
            network,
            timing,
            store,
            own_data,
            status: Arc::new(status),
            flow: tokio::sync::Mutex::new(None),
            pending: Mutex::new(None),
            cancel: Mutex::new(None),
        }
    }

    pub fn status(&self) -> watch::Receiver<StatusSnapshot> {
        self.status.subscribe()
    }

    /// Shows the right first screen, or starts backing up.
    pub async fn start(&self) -> Result<(), AppError> {
        let mut flow = self.flow.lock().await;
        self.route(&mut flow).await
    }

    pub async fn choose_folder(&self, path: &Path) -> Result<(), AppError> {
        if !path.is_dir() {
            return Err(AppError::NotAFolder);
        }
        let mut flow = self.flow.lock().await;
        let same = self.set()?.is_some_and(|set| set.local_root == path);
        if !same {
            stop(&mut flow).await;
            self.pending_take();
            // A new backup set: the old backup stays in Drive, untouched.
            self.db(|s| s.create_backup_set(path))?;
            log::info!("folder chosen: {}", path.display());
        }
        self.route(&mut flow).await
    }

    pub async fn connect(&self) -> Result<(), AppError> {
        let mut flow = self.flow.lock().await;
        stop(&mut flow).await;
        let (cancel, cancelled) = oneshot::channel();
        *self.cancel.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cancel);
        self.show(BackupState::Connecting)?;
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
        if let (Some(set), Some(found)) = (self.set()?, self.pending_take()) {
            self.db(|s| {
                s.set_destination(set.id, &found)?;
                s.set_match_existing(set.id, true)
            })?;
        }
        self.route(&mut flow).await
    }

    /// A new destination beside any existing one: after "Start a new one", or
    /// when the old one is in the trash or gone.
    pub async fn start_new(&self) -> Result<(), AppError> {
        let mut flow = self.flow.lock().await;
        stop(&mut flow).await;
        self.pending_take();
        let Some(set) = self.set()? else { return self.route(&mut flow).await };
        let drive = self.google.drive()?;
        let fresh = destination::create_fresh(&*drive, &destination::name_for(&set.local_root)).await?;
        // Records of the old destination must not lead uploads there: start
        // a fresh set for the same folder.
        let target = if set.destination.is_some() { self.db(|s| s.create_backup_set(&set.local_root))?.id } else { set.id };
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
        if let Some(running) = self.flow.lock().await.as_ref() {
            running.engine.send(Command::Rescan);
        }
    }

    /// Stops backing up and forgets the sign-in. Drive is untouched.
    pub async fn disconnect(&self) -> Result<(), AppError> {
        let mut flow = self.flow.lock().await;
        stop(&mut flow).await;
        self.google.sign_out().await?;
        self.db(|s| s.set_setting(ACCOUNT, None))?;
        log::info!("disconnected from Google");
        self.route(&mut flow).await
    }

    /// Stops the engine before the app quits.
    pub async fn shutdown(&self) {
        stop(&mut *self.flow.lock().await).await;
    }

    pub fn details(&self, start_at_login: bool) -> Result<Details, AppError> {
        let account = self.db(|s| s.setting(ACCOUNT))?;
        let Some(set) = self.set()? else {
            return Ok(Details { account, start_at_login, version: version(), issues: Vec::new(), recent: Vec::new() });
        };
        let stuck_before = now_ms() - i64::try_from(self.timing.stuck_after.as_millis()).unwrap_or(i64::MAX);
        let (skipped, stuck, recent) = self.db(|s| Ok::<_, StoreError>((s.skipped(set.id)?, s.failing_since_before(set.id, stuck_before)?, s.recent_activity(set.id)?)))?;
        let windows = |path: &str| path.replace('/', "\\");
        let mut issues: Vec<Issue> =
            skipped.into_iter().map(|(path, reason)| Issue { path: windows(path.as_str()), reason }).collect();
        issues.extend(stuck.into_iter().map(|entry| Issue {
            path: windows(entry.rel_path.as_str()),
            reason: match entry.failure.as_deref() {
                Some(code @ ("changing" | "unreadable" | "verification")) => code.into(),
                _ => "drive".into(),
            },
        }));
        let recent = recent
            .into_iter()
            .map(|(path, at)| Recent {
                name: path.name().into(),
                folder: path.parent().map(|p| windows(p.as_str())).unwrap_or_default(),
                at,
            })
            .collect();
        Ok(Details { account, start_at_login, version: version(), issues, recent })
    }

    /// The backup folder in Google Drive's web interface.
    pub fn drive_folder_url(&self) -> Result<Option<String>, AppError> {
        Ok(self
            .set()?
            .and_then(|set| set.destination)
            .map(|d| format!("https://drive.google.com/drive/folders/{}", d.folder)))
    }

    pub fn is_paused(&self) -> Result<bool, AppError> {
        Ok(self.db(|s| s.setting(PAUSED))?.is_some())
    }

    // ---- The flow -----------------------------------------------------------------

    /// Decides what comes next from what is stored, and shows it.
    async fn route(&self, flow: &mut Option<Running>) -> Result<(), AppError> {
        stop(flow).await;
        let Some(set) = self.set()? else { return self.show(BackupState::Setup { step: SetupStep::ChooseFolder }) };
        if !self.google.is_signed_in()? {
            return self.show(BackupState::Setup { step: SetupStep::ConnectDrive });
        }
        self.remember_account().await?;
        let Some(destination) = set.destination.clone() else {
            if let Some(found) = self.pending_peek() {
                return self.show_with(BackupState::ConfirmDestination, Some(&found.display_path));
            }
            return self.find_destination(flow, &set).await;
        };
        if self.db(|s| s.setting(START_AT_LOGIN_ASKED))?.is_none() {
            return self.show(BackupState::Setup { step: SetupStep::StartAtLogin });
        }
        let paused = self.is_paused()?;
        let engine = engine::start(
            self.google.drive()?,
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
        );
        let mut engine_status = engine.status();
        let status = self.status.clone();
        let forward = tokio::spawn(async move {
            loop {
                let snapshot = engine_status.borrow_and_update().clone();
                status.send_replace(snapshot);
                if engine_status.changed().await.is_err() {
                    return;
                }
            }
        });
        *flow = Some(Running { engine, forward });
        Ok(())
    }

    async fn find_destination(&self, flow: &mut Option<Running>, set: &BackupSet) -> Result<(), AppError> {
        self.show(BackupState::Connecting)?;
        let drive = self.google.drive()?;
        let resolved = destination::resolve_by_name(&*drive, &destination::name_for(&set.local_root)).await;
        match resolved {
            Ok(Resolution::Ready(found)) => {
                self.db(|s| s.set_destination(set.id, &found))?;
                Box::pin(self.route(flow)).await
            }
            Ok(Resolution::HasFiles(found)) => {
                let shown = found.display_path.clone();
                *self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(found);
                self.show_with(BackupState::ConfirmDestination, Some(&shown))
            }
            Ok(Resolution::Trashed | Resolution::Missing) => {
                self.show(BackupState::Setup { step: SetupStep::ConnectDrive })?;
                Err(AppError::Drive(DriveError::NotFound))
            }
            Err(error) => {
                self.show(BackupState::Setup { step: SetupStep::ConnectDrive })?;
                Err(error.into())
            }
        }
    }

    /// The account shown in Settings. Best effort: offline it is fetched next time.
    async fn remember_account(&self) -> Result<(), AppError> {
        if self.db(|s| s.setting(ACCOUNT))?.is_some() {
            return Ok(());
        }
        match self.google.drive()?.account_email().await {
            Ok(email) => self.db(|s| s.set_setting(ACCOUNT, Some(&email)))?,
            Err(error) => log::warn!("account email: {error}"),
        }
        Ok(())
    }

    async fn set_paused(&self, paused: bool) -> Result<(), AppError> {
        let flow = self.flow.lock().await;
        self.db(|s| s.set_setting(PAUSED, paused.then_some("1")))?;
        if let Some(running) = flow.as_ref() {
            running.engine.send(if paused { Command::Pause } else { Command::Resume });
        }
        Ok(())
    }

    fn show(&self, state: BackupState) -> Result<(), AppError> {
        let destination = self.set()?.and_then(|set| set.destination).map(|d| d.display_path);
        self.show_with(state, destination.as_deref())
    }

    fn show_with(&self, state: BackupState, destination: Option<&str>) -> Result<(), AppError> {
        let folder = self.set()?.map(|set| set.local_root.display().to_string());
        self.status.send_replace(snapshot(state, folder, destination.map(str::to_owned)));
        Ok(())
    }

    fn set(&self) -> Result<Option<BackupSet>, StoreError> {
        self.db(|s| s.backup_set())
    }

    fn pending_take(&self) -> Option<Destination> {
        self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
    }

    fn pending_peek(&self) -> Option<Destination> {
        self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    fn db<T, E>(&self, work: impl FnOnce(&crate::store::Store) -> Result<T, E>) -> Result<T, E> {
        with_store(&self.store, work)
    }
}

async fn stop(flow: &mut Option<Running>) {
    if let Some(running) = flow.take() {
        running.forward.abort();
        running.engine.shutdown().await;
    }
}

fn snapshot(state: BackupState, local_folder: Option<String>, destination: Option<String>) -> StatusSnapshot {
    StatusSnapshot { state, progress: None, last_backup_at: None, local_folder, destination }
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
        fx.app.start_new().await.unwrap();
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
}

//! The desktop shell: window, tray, notifications and the bridge to the
//! interface. All backup logic lives in `backpack-core`; this crate only
//! wires it to Windows and the window.

mod commands;
mod tray;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use backpack_core::app::{Controller, GoogleAccount};
use backpack_core::engine::Timing;
use backpack_core::network::WindowsNetwork;
use backpack_core::status::{Attention, BackupState, StatusSnapshot};
use backpack_core::store::{SharedStore, Store};
use tauri::{AppHandle, Emitter, Manager, WindowEvent};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;

pub(crate) type Backpack = Controller<GoogleAccount, WindowsNetwork>;

/// What every command and tray action shares.
pub(crate) struct Shared {
    pub app: Arc<Backpack>,
    pub data_dir: PathBuf,
}

/// Passed by the start-at-sign-in entry: start in the tray, window hidden.
const HIDDEN_ARG: &str = "--hidden";

/// Starts the application and blocks until it exits.
pub fn run() {
    let Some(data_dir) = backpack_core::data_dir() else {
        eprintln!("Backpack could not start: %APPDATA% is not set");
        std::process::exit(1);
    };
    // Without logs Backpack still works; it only has less to show afterwards.
    if let Err(error) = backpack_core::logs::init(&data_dir.join("logs")) {
        eprintln!("Backpack cannot write logs: {error}");
    }
    log::info!("Backpack {} starting", env!("CARGO_PKG_VERSION"));
    let hidden = std::env::args().any(|arg| arg == HIDDEN_ARG);

    tauri::Builder::default()
        // First, so a second launch only brings this one forward.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| show_main(app)))
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec![HIDDEN_ARG])))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| setup(app.handle(), data_dir.clone(), hidden))
        .on_window_event(|window, event| {
            // Closing the window keeps Backpack running in the tray.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::status,
            commands::details,
            commands::act,
            commands::set_start_at_login
        ])
        .run(tauri::generate_context!())
        .unwrap_or_else(|error| {
            log::error!("could not start: {error}");
            eprintln!("Backpack could not start: {error}");
            std::process::exit(1);
        });
}

fn setup(app: &AppHandle, data_dir: PathBuf, hidden: bool) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(&data_dir)?;
    let store = Store::open(&data_dir.join("backpack.sqlite"))?;
    // Start in the tray only when there is a backup to run; setup needs the window.
    let configured = store.backup_set()?.is_some_and(|set| set.destination.is_some());

    let opener = app.clone();
    let google = GoogleAccount {
        http: backpack_core::http_client()?,
        client_file: data_dir.join("google-client.json"),
        // Set only by the release script (scripts/release.ps1), never stored in Git.
        built_in: option_env!("BACKPACK_GOOGLE_CLIENT"),
        open_browser: Arc::new(move |url| opener.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())),
    };
    let store = Arc::new(SharedStore::new(store));
    let controller = Arc::new(Controller::new(google, WindowsNetwork, Timing::default(), store, data_dir.clone()));
    app.manage(Shared { app: controller.clone(), data_dir });
    tray::create(app)?;

    // Every status change goes to the window, the tray and, for problems,
    // a notification.
    let handle = app.clone();
    let mut status = controller.status();
    tauri::async_runtime::spawn(async move {
        let mut previous: Option<BackupState> = None;
        loop {
            let snapshot = status.borrow_and_update().clone();
            let _ = handle.emit("status", &snapshot);
            tray::update(&handle, &snapshot);
            notify_problem(&handle, previous, &snapshot);
            previous = Some(snapshot.state);
            if status.changed().await.is_err() {
                return;
            }
        }
    });

    let starting = controller.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(error) = starting.start().await {
            log::warn!("start: {error}");
        }
    });

    // After sleep, timers run late: a long gap in wall-clock time means the
    // computer was asleep, so look at everything again.
    let waking = controller;
    tauri::async_runtime::spawn(async move {
        let tick = Duration::from_secs(30);
        let mut last = SystemTime::now();
        loop {
            tokio::time::sleep(tick).await;
            let now = SystemTime::now();
            if now.duration_since(last).is_ok_and(|gap| gap > tick * 3) {
                log::info!("woke from sleep");
                waking.rescan().await;
            }
            last = now;
        }
    });

    if !(hidden && configured) {
        show_main(app);
    }
    Ok(())
}

pub(crate) fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Stops the engine cleanly, then exits.
pub(crate) fn quit(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        app.state::<Shared>().app.shutdown().await;
        log::info!("quit");
        app.exit(0);
    });
}

/// Only problems the user must act on are notified (spec: sign-in, Drive
/// full, files that stay unreadable), once each time they appear.
fn notify_problem(app: &AppHandle, previous: Option<BackupState>, snapshot: &StatusSnapshot) {
    let BackupState::NeedsAttention { reason } = snapshot.state else { return };
    let already = matches!(previous, Some(BackupState::NeedsAttention { reason: before })
        if std::mem::discriminant(&before) == std::mem::discriminant(&reason));
    if already {
        return;
    }
    let (title, body) = match reason {
        Attention::SignInAgain => ("Sign in to Google again".to_owned(), "Backpack can't back up until you sign in.".to_owned()),
        Attention::DriveFull => ("Google Drive is full".to_owned(), "Backups wait until there is free space.".to_owned()),
        Attention::UnreadableFiles { count } => (
            if count == 1 { "1 file couldn't be backed up".to_owned() } else { format!("{count} files couldn't be backed up") },
            "Another app may be using them. Open Backpack for details.".to_owned(),
        ),
        Attention::DestinationTrashed | Attention::DestinationMissing => return,
    };
    if let Err(error) = app.notification().builder().title(title).body(body).show() {
        log::warn!("notification: {error}");
    }
}

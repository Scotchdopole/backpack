//! Commands the interface may call. Each maps to one user intent; URLs and
//! paths that get opened are fixed here, never taken from the interface.

use backpack_core::app::{AppError, Details};
use backpack_core::status::StatusSnapshot;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use crate::Shared;

const DRIVE_STORAGE: &str = "https://drive.google.com/settings/storage";
const DRIVE_TRASH: &str = "https://drive.google.com/drive/trash";
const PRIVACY: &str = "https://scotchdopole.github.io/backpack/privacy.html";
const SOURCE: &str = "https://github.com/Scotchdopole/backpack";

/// Errors reach the interface as codes it turns into words (`copy.ts`).
type Outcome = Result<(), String>;

fn code(error: &AppError) -> String {
    error.code().to_owned()
}

fn failed(error: impl std::fmt::Display) -> String {
    log::warn!("{error}");
    "failed".to_owned()
}

#[tauri::command]
pub fn status(shared: State<'_, Shared>) -> StatusSnapshot {
    shared.app.status().borrow().clone()
}

#[tauri::command]
pub fn details(app: AppHandle, shared: State<'_, Shared>) -> Result<Details, String> {
    let start_at_login = app.autolaunch().is_enabled().unwrap_or(false);
    shared.app.details(start_at_login).map_err(|error| code(&error))
}

#[tauri::command]
pub fn set_start_at_login(app: AppHandle, enabled: bool) -> Outcome {
    let autolaunch = app.autolaunch();
    if enabled { autolaunch.enable() } else { autolaunch.disable() }.map_err(failed)
}

#[tauri::command]
pub async fn act(app: AppHandle, shared: State<'_, Shared>, action: String) -> Outcome {
    let backpack = &shared.app;
    let result = match action.as_str() {
        "chooseFolder" => match pick_folder(&app).await {
            Some(path) => backpack.choose_folder(&path).await,
            None => Ok(()),
        },
        "addFolder" => match pick_folder(&app).await {
            Some(path) => backpack.add_folder(&path).await,
            None => Ok(()),
        },
        "connectGoogle" => backpack.connect().await,
        "cancelConnect" => {
            backpack.cancel_connect();
            Ok(())
        }
        "enableStartAtLogin" => {
            set_start_at_login(app.clone(), true)?;
            backpack.start_at_login_answered().await
        }
        "skipStartAtLogin" => backpack.start_at_login_answered().await,
        "continueExistingBackup" => backpack.continue_existing().await,
        "startNewBackup" => backpack.start_new(None).await,
        "pause" => backpack.pause().await,
        "resume" => backpack.resume().await,
        "disconnect" => backpack.disconnect().await,
        "openDriveStorage" => return open_url(&app, DRIVE_STORAGE),
        "openDriveTrash" => return open_url(&app, DRIVE_TRASH),
        "openPrivacy" => return open_url(&app, PRIVACY),
        "openSource" => return open_url(&app, SOURCE),
        "openLogs" => {
            let logs = shared.data_dir.join("logs");
            return app.opener().open_path(logs.to_string_lossy(), None::<&str>).map_err(failed);
        }
        unknown => return Err(failed(format!("unknown action {unknown}"))),
    };
    result.map_err(|error| {
        log::warn!("{action}: {error}");
        code(&error)
    })
}

/// Something the user asked for one folder (`id` from the status's folder rows).
#[tauri::command]
pub async fn folder_act(app: AppHandle, shared: State<'_, Shared>, id: i64, action: String) -> Outcome {
    let backpack = &shared.app;
    let result = match action.as_str() {
        "openInDrive" => {
            return match backpack.drive_folder_url(id) {
                Ok(Some(url)) => open_url(&app, &url),
                Ok(None) => Ok(()),
                Err(error) => Err(code(&error)),
            };
        }
        "openFolder" => {
            return match backpack.local_folder(id) {
                Ok(Some(path)) => app.opener().open_path(path.to_string_lossy(), None::<&str>).map_err(failed),
                Ok(None) => Ok(()),
                Err(error) => Err(code(&error)),
            };
        }
        "stop" => backpack.stop_folder(id).await,
        "startNew" => backpack.start_new(Some(id)).await,
        unknown => return Err(failed(format!("unknown folder action {unknown}"))),
    };
    result.map_err(|error| {
        log::warn!("{action}: {error}");
        code(&error)
    })
}

fn open_url(app: &AppHandle, url: &str) -> Outcome {
    app.opener().open_url(url, None::<&str>).map_err(failed)
}

/// The Windows folder picker, over the main window.
async fn pick_folder(app: &AppHandle) -> Option<std::path::PathBuf> {
    let (send, receive) = tokio::sync::oneshot::channel();
    let mut dialog = app.dialog().file().set_title("Choose the folder to back up");
    if let Some(window) = app.get_webview_window("main") {
        dialog = dialog.set_parent(&window);
    }
    dialog.pick_folder(move |picked| {
        let _ = send.send(picked.and_then(|path| path.into_path().ok()));
    });
    receive.await.ok().flatten()
}

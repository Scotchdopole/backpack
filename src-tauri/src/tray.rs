//! The notification-area icon: the Backpack glyph with a small state badge,
//! and a menu with Open, Pause/Resume and Quit.

use backpack_core::status::{BackupState, StatusSnapshot};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

use crate::Shared;

const TRAY_ID: &str = "main";

#[derive(Clone, Copy)]
enum Badge {
    None,
    Busy,
    Paused,
    Problem,
}

/// The Pause/Resume menu entry, kept to relabel it.
struct PauseItem(MenuItem<Wry>);

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Open Backpack", true, None::<&str>)?;
    let pause = MenuItem::with_id(app, "pause", "Pause backup", false, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit Backpack", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &pause, &PredefinedMenuItem::separator(app)?, &quit])?;
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon(Badge::None)?)
        .tooltip("Backpack")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => crate::show_main(app),
            "pause" => toggle_pause(app),
            "quit" => crate::quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                crate::show_main(tray.app_handle());
            }
        })
        .build(app)?;
    app.manage(PauseItem(pause));
    Ok(())
}

pub fn update(app: &AppHandle, snapshot: &StatusSnapshot) {
    let (badge, label) = match snapshot.state {
        BackupState::Setup { .. } | BackupState::ConfirmDestination => (Badge::None, "Setting up"),
        BackupState::Connecting => (Badge::Busy, "Connecting to Google"),
        BackupState::InitialBackup | BackupState::BackingUp => (Badge::Busy, "Backing up"),
        BackupState::UpToDate => (Badge::None, "Up to date"),
        BackupState::Paused => (Badge::Paused, "Paused"),
        BackupState::WaitingForConnection => (Badge::Paused, "Waiting for a connection"),
        BackupState::WaitingForUnmetered => (Badge::Paused, "Waiting for an unmetered connection"),
        BackupState::FolderNotFound => (Badge::Problem, "Folder not found"),
        BackupState::NeedsAttention { .. } => (Badge::Problem, "Needs attention"),
    };
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        if let Ok(image) = icon(badge) {
            let _ = tray.set_icon(Some(image));
        }
        let _ = tray.set_tooltip(Some(format!("Backpack · {label}")));
    }
    if let Some(PauseItem(item)) = app.try_state::<PauseItem>().as_deref() {
        let (text, enabled) = match snapshot.state {
            BackupState::Paused => ("Resume backup", true),
            BackupState::Setup { .. } | BackupState::Connecting | BackupState::ConfirmDestination => ("Pause backup", false),
            _ => ("Pause backup", true),
        };
        let _ = item.set_text(text);
        let _ = item.set_enabled(enabled);
    }
}

fn toggle_pause(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let backpack = app.state::<Shared>().app.clone();
        let paused = backpack.status().borrow().state == BackupState::Paused;
        let result = if paused { backpack.resume().await } else { backpack.pause().await };
        if let Err(error) = result {
            log::warn!("tray pause: {error}");
        }
    });
}

/// The glyph drawn for the taskbar's current light or dark theme.
fn icon(badge: Badge) -> tauri::Result<Image<'static>> {
    let bytes: &'static [u8] = match (light_taskbar(), badge) {
        (false, Badge::None) => include_bytes!("../icons/tray/dark-plain.png"),
        (false, Badge::Busy) => include_bytes!("../icons/tray/dark-busy.png"),
        (false, Badge::Paused) => include_bytes!("../icons/tray/dark-paused.png"),
        (false, Badge::Problem) => include_bytes!("../icons/tray/dark-error.png"),
        (true, Badge::None) => include_bytes!("../icons/tray/light-plain.png"),
        (true, Badge::Busy) => include_bytes!("../icons/tray/light-busy.png"),
        (true, Badge::Paused) => include_bytes!("../icons/tray/light-paused.png"),
        (true, Badge::Problem) => include_bytes!("../icons/tray/light-error.png"),
    };
    Image::from_bytes(bytes)
}

/// Windows' "Choose your mode → Windows mode: Light".
fn light_taskbar() -> bool {
    windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|key| key.get_u32("SystemUsesLightTheme"))
        .is_ok_and(|value| value == 1)
}

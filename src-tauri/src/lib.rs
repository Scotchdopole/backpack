//! The desktop shell: window, and (from Phase 5) tray and notifications.
//! All backup logic lives in `backpack-core`; this crate only wires it to
//! the operating system and the interface.

/// Starts the application and blocks until it exits.
pub fn run() {
    tauri::Builder::default()
        .run(tauri::generate_context!())
        .unwrap_or_else(|error| {
            // Nothing can be shown without the runtime; report and exit.
            eprintln!("Backpack could not start: {error}");
            std::process::exit(1);
        });
}

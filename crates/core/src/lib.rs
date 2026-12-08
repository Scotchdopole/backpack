//! Backpack's backup engine.
//!
//! This crate holds everything that is not the desktop shell, so it can be
//! tested without a window, a tray or a real Google account
//! (see `docs/ARCHITECTURE.md`).

pub mod auth;
pub mod destination;
pub mod drive;
pub mod status;
pub mod store;

use std::time::Duration;

/// The HTTP client for all Google traffic: HTTPS only, sensible timeouts.
/// Long uploads (Phase 4) set their own per-request timeouts.
pub fn http_client() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(60))
        .user_agent(concat!("Backpack/", env!("CARGO_PKG_VERSION")))
        .build()
}

/// Backpack's own folder for its database, logs and the OAuth client file:
/// `%APPDATA%\Backpack`.
pub fn data_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("APPDATA").map(|appdata| std::path::PathBuf::from(appdata).join("Backpack"))
}

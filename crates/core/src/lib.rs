//! Backpack's backup engine.
//!
//! This crate holds everything that is not the desktop shell, so it can be
//! tested without a window, a tray or a real Google account
//! (see `docs/ARCHITECTURE.md`).

pub mod app;
pub mod auth;
pub mod destination;
pub mod drive;
pub mod engine;
pub mod folders;
pub mod logs;
pub mod network;
pub mod relpath;
pub mod scan;
pub mod status;
pub mod store;
pub mod upload;

#[cfg(test)]
mod testing;
#[cfg(test)]
mod one_way_tests;
#[cfg(test)]
mod hardening_tests;

use std::time::Duration;

/// The HTTP client for all Google traffic: HTTPS only, sensible timeouts.
/// Uploads set their own, longer per-request timeouts.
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

/// Milliseconds since the Unix epoch: the clock for Backpack's records.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| i64::try_from(since.as_millis()).unwrap_or(i64::MAX))
}

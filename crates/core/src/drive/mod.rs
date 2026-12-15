//! Google Drive, as Backpack is allowed to see it.
//!
//! # One-way by construction
//! [`DriveApi`] deliberately has **no** method to delete, trash, empty the
//! trash or download. Backpack cannot do those things because the code to do
//! them does not exist. Do not add such methods (see `CLAUDE.md`).
//!
//! With the `drive.file` scope, every call only sees files Backpack created.

mod http;
mod retry;

#[cfg(test)]
pub(crate) mod fake;

use std::future::Future;

use bytes::Bytes;
use serde::Deserialize;

pub use http::HttpDrive;
pub use retry::RetryPolicy;

use crate::auth::AuthError;

pub const FOLDER_MIME_TYPE: &str = "application/vnd.google-apps.folder";

/// A Google Drive file or folder ID. Backpack identifies remote items by ID,
/// never by name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
#[serde(transparent)]
pub struct DriveId(String);

impl DriveId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// Drive's alias for the root of My Drive.
    pub fn my_drive() -> Self {
        Self("root".into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for DriveId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The metadata Backpack reads about a remote item.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteItem {
    pub id: DriveId,
    pub name: String,
    pub mime_type: String,
    #[serde(default)]
    pub trashed: bool,
    #[serde(default)]
    pub parents: Vec<DriveId>,
    /// Present for binary files only.
    pub md5_checksum: Option<String>,
}

impl RemoteItem {
    pub fn is_folder(&self) -> bool {
        self.mime_type == FOLDER_MIME_TYPE
    }
}

/// Where uploaded content goes.
#[derive(Debug, Clone, Copy)]
pub enum UploadTarget<'a> {
    /// A new file called `name` inside `parent`.
    New { parent: &'a DriveId, name: &'a str },
    /// A new revision of a file Backpack created earlier.
    Existing(&'a DriveId),
}

/// The state of a resumable upload after a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChunkOutcome {
    /// Drive holds the first `committed` bytes.
    Incomplete { committed: u64 },
    Complete(RemoteItem),
}

/// One page of a folder listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub items: Vec<RemoteItem>,
    pub next: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum DriveError {
    #[error(transparent)]
    Auth(#[from] AuthError),
    #[error("not found in Google Drive (or no longer visible to Backpack)")]
    NotFound,
    #[error("Google Drive storage is full")]
    StorageFull,
    /// Rate limits or server errors that outlasted every retry.
    #[error("Google Drive is busy or unavailable, and retries ran out")]
    Unavailable,
    #[error("network error while talking to Google Drive: {0}")]
    Network(#[source] reqwest::Error),
    #[error("Google Drive returned HTTP {status} ({reason})")]
    Api { status: u16, reason: String },
}

impl DriveError {
    /// Without the request URL: an upload session's URL lets anyone holding it
    /// upload to that file, so it must never reach a log.
    pub(crate) fn network(error: reqwest::Error) -> Self {
        DriveError::Network(error.without_url())
    }
}

/// Everything Backpack may do in Google Drive. Only additive operations.
pub trait DriveApi: Send + Sync {
    /// The signed-in account's email address.
    fn account_email(&self) -> impl Future<Output = Result<String, DriveError>> + Send;

    fn get(&self, id: &DriveId) -> impl Future<Output = Result<RemoteItem, DriveError>> + Send;

    /// Non-trashed children of `parent`, oldest first.
    fn list_children(
        &self,
        parent: &DriveId,
        page_token: Option<&str>,
        page_size: u32,
    ) -> impl Future<Output = Result<Page, DriveError>> + Send;

    /// Non-trashed folders called exactly `name` directly inside `parent`, oldest first.
    fn find_folders(&self, parent: &DriveId, name: &str) -> impl Future<Output = Result<Vec<RemoteItem>, DriveError>> + Send;

    fn create_folder(&self, parent: &DriveId, name: &str) -> impl Future<Output = Result<RemoteItem, DriveError>> + Send;

    /// Non-trashed files (not folders) called exactly `name` directly inside
    /// `parent`, oldest first. Used only to find Backpack's own upload whose
    /// answer was lost, so it is adopted rather than duplicated.
    fn find_files(&self, parent: &DriveId, name: &str) -> impl Future<Output = Result<Vec<RemoteItem>, DriveError>> + Send;

    /// Uploads `content` in one request (small files).
    fn upload_small(&self, target: UploadTarget<'_>, content: Bytes) -> impl Future<Output = Result<RemoteItem, DriveError>> + Send;

    /// Opens a resumable upload session for `size` bytes; returns its URI.
    fn start_resumable(&self, target: UploadTarget<'_>, size: u64) -> impl Future<Output = Result<String, DriveError>> + Send;

    /// Sends bytes `offset..offset + chunk.len()` of `total`.
    fn upload_chunk(
        &self,
        session: &str,
        offset: u64,
        chunk: Bytes,
        total: u64,
    ) -> impl Future<Output = Result<ChunkOutcome, DriveError>> + Send;

    /// Asks how much of a resumable upload Drive already holds.
    fn upload_status(&self, session: &str, total: u64) -> impl Future<Output = Result<ChunkOutcome, DriveError>> + Send;

    /// Renames and/or moves an item from folder `from` to folder `to`.
    fn move_item(&self, id: &DriveId, from: &DriveId, to: &DriveId, name: &str) -> impl Future<Output = Result<RemoteItem, DriveError>> + Send;

    /// Marks the file's current revision "keep forever", so Drive never
    /// prunes it from the version history.
    fn keep_head_revision(&self, id: &DriveId) -> impl Future<Output = Result<(), DriveError>> + Send;
}

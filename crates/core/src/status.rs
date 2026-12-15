//! The status contract between the engine and the interface.
//!
//! The engine publishes a [`StatusSnapshot`] whenever something the user can
//! see changes; the interface renders it and nothing else. The JSON shape is
//! mirrored by `ui/src/lib/status.ts` — change both together.

use serde::Serialize;

/// Everything the main window needs to draw itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusSnapshot {
    pub state: BackupState,
    /// Present only while files are being uploaded.
    pub progress: Option<Progress>,
    /// Unix time in milliseconds of the last moment everything was backed up.
    pub last_backup_at: Option<i64>,
    /// The local folder being backed up, as the user would recognise it.
    pub local_folder: Option<String>,
    /// The destination path inside Google Drive, e.g. `Backpack › Documents`.
    pub destination: Option<String>,
    /// Every folder being backed up, in the order they were added. With one
    /// folder the fields above describe it; with several, the state above is
    /// the one that matters most and the rows below say the rest.
    pub folders: Vec<FolderStatus>,
    /// With several folders: the folder the state is about, when it is about one.
    pub subject: Option<String>,
}

/// One folder's row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderStatus {
    pub id: i64,
    /// Its name in Drive, e.g. `Photos (D)`.
    pub name: String,
    pub local_folder: String,
    pub destination: Option<String>,
    pub state: BackupState,
    pub progress: Option<Progress>,
}

/// The one state the backup is in. Exactly one is shown at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum BackupState {
    /// First run: the user walks through setup one step at a time.
    Setup { step: SetupStep },
    /// The browser is open on Google's sign-in page.
    Connecting,
    /// A destination with files already exists and the user must choose
    /// whether to adopt it or start a new one. Never decided silently.
    ConfirmDestination,
    /// The first full backup of the folder is running.
    InitialBackup,
    /// Changes are being uploaded.
    BackingUp,
    /// Everything known locally is in Drive.
    UpToDate,
    /// The user paused uploads. Changes are still noticed.
    Paused,
    /// No network. Retries happen on their own.
    WaitingForConnection,
    /// Only a metered connection is available; uploads wait.
    WaitingForUnmetered,
    /// The local folder is missing (e.g. an unplugged drive). This is never
    /// treated as the files having been deleted.
    FolderNotFound,
    /// Something only the user can fix.
    NeedsAttention { reason: Attention },
}

/// The steps of first-run setup, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SetupStep {
    ChooseFolder,
    ConnectDrive,
    StartAtLogin,
}

/// Why the user's attention is needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Attention {
    /// Google rejected the stored sign-in (expired or revoked).
    SignInAgain,
    /// Google Drive storage is full.
    DriveFull,
    /// The backup folder was moved to Drive's trash.
    DestinationTrashed,
    /// The backup folder is gone from Drive (deleted forever, or no longer
    /// visible to Backpack).
    DestinationMissing,
    /// Some files could not be read for a long time (locked, never stable).
    UnreadableFiles { count: u32 },
}

/// Upload progress for the current batch of work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub files_done: u64,
    pub files_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // These tests pin the JSON shape the interface depends on.

    #[test]
    fn up_to_date_snapshot_serialises_for_the_interface() {
        let snapshot = StatusSnapshot {
            state: BackupState::UpToDate,
            progress: None,
            last_backup_at: Some(1_765_000_000_000),
            local_folder: Some(r"D:\Documents".into()),
            destination: Some("Backpack › Documents".into()),
            folders: vec![FolderStatus {
                id: 1,
                name: "Documents".into(),
                local_folder: r"D:\Documents".into(),
                destination: Some("Backpack › Documents".into()),
                state: BackupState::UpToDate,
                progress: None,
            }],
            subject: None,
        };
        assert_eq!(
            serde_json::to_value(&snapshot).unwrap(),
            json!({
                "state": { "kind": "upToDate" },
                "progress": null,
                "lastBackupAt": 1_765_000_000_000_i64,
                "localFolder": "D:\\Documents",
                "destination": "Backpack › Documents",
                "folders": [{
                    "id": 1,
                    "name": "Documents",
                    "localFolder": "D:\\Documents",
                    "destination": "Backpack › Documents",
                    "state": { "kind": "upToDate" },
                    "progress": null
                }],
                "subject": null
            })
        );
    }

    #[test]
    fn states_with_data_carry_it_inline() {
        assert_eq!(
            serde_json::to_value(BackupState::Setup { step: SetupStep::ConnectDrive }).unwrap(),
            json!({ "kind": "setup", "step": "connectDrive" })
        );
        assert_eq!(
            serde_json::to_value(BackupState::NeedsAttention {
                reason: Attention::UnreadableFiles { count: 2 }
            })
            .unwrap(),
            json!({ "kind": "needsAttention", "reason": { "kind": "unreadableFiles", "count": 2 } })
        );
    }

    #[test]
    fn progress_uses_camel_case() {
        let progress = Progress { files_done: 1, files_total: 2, bytes_done: 3, bytes_total: 4 };
        assert_eq!(
            serde_json::to_value(progress).unwrap(),
            json!({ "filesDone": 1, "filesTotal": 2, "bytesDone": 3, "bytesTotal": 4 })
        );
    }
}

//! Backpack's persistent state, in SQLite.
//!
//! The backup set (local folder ↔ Drive destination), per-item records,
//! resumable upload sessions, skipped items and recent activity.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

use crate::destination::Destination;
use crate::drive::DriveId;

mod entries;
pub use entries::{Entry, Kind, Pending, Stamp};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("the folder path cannot be stored because it is not valid Unicode")]
    NonUnicodePath,
}

/// The local folder being backed up and where it goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSet {
    pub id: i64,
    pub local_root: PathBuf,
    pub destination: Option<Destination>,
}

pub struct Store {
    conn: Connection,
}

/// The store shared between the engine's tasks. Locked only for short,
/// synchronous database work, never across an `.await`.
pub type SharedStore = std::sync::Mutex<Store>;

/// Runs `work` with the shared store. A panic elsewhere cannot leave SQLite
/// half-written (transactions roll back), so a poisoned lock is still usable.
pub fn with_store<T, E>(store: &SharedStore, work: impl FnOnce(&Store) -> Result<T, E>) -> Result<T, E> {
    let guard = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    work(&guard)
}

/// Each entry upgrades the schema by one version. Never edit a shipped entry;
/// append a new one.
const MIGRATIONS: &[&str] = &[
    // 1: the backup set.
    "CREATE TABLE backup_sets (
        id                 INTEGER PRIMARY KEY,
        local_root         TEXT NOT NULL,
        drive_folder_id    TEXT,
        drive_display_path TEXT,
        created_at         INTEGER NOT NULL DEFAULT (unixepoch())
    ) STRICT;",
    // 2: what Backpack knows about each local item and its Drive copy.
    "CREATE TABLE entries (
        id               INTEGER PRIMARY KEY,
        set_id           INTEGER NOT NULL REFERENCES backup_sets(id),
        rel_path         TEXT NOT NULL,
        path_key         TEXT NOT NULL,
        parent_key       TEXT NOT NULL,
        kind             TEXT NOT NULL CHECK (kind IN ('file', 'dir')),
        present          INTEGER NOT NULL DEFAULT 1,
        file_id          TEXT,
        local_size       INTEGER,
        local_mtime      INTEGER,
        observed_at      INTEGER NOT NULL,
        drive_id         TEXT,
        remote_parent    TEXT,
        remote_name      TEXT,
        synced_size      INTEGER,
        synced_mtime     INTEGER,
        synced_md5       TEXT,
        create_attempted INTEGER NOT NULL DEFAULT 0,
        failing_since    INTEGER,
        failure          TEXT
    ) STRICT;
    CREATE UNIQUE INDEX entries_present_path ON entries (set_id, path_key) WHERE present = 1;
    CREATE INDEX entries_file_id ON entries (set_id, file_id);
    CREATE INDEX entries_parent ON entries (set_id, parent_key);
    CREATE TABLE upload_sessions (
        entry_id   INTEGER PRIMARY KEY REFERENCES entries(id),
        uri        TEXT NOT NULL,
        size       INTEGER NOT NULL,
        mtime      INTEGER NOT NULL,
        created_at INTEGER NOT NULL
    ) STRICT;
    CREATE TABLE skipped (
        set_id   INTEGER NOT NULL REFERENCES backup_sets(id),
        rel_path TEXT NOT NULL,
        reason   TEXT NOT NULL,
        PRIMARY KEY (set_id, rel_path)
    ) STRICT;
    CREATE TABLE activity (
        id       INTEGER PRIMARY KEY,
        set_id   INTEGER NOT NULL REFERENCES backup_sets(id),
        rel_path TEXT NOT NULL,
        at       INTEGER NOT NULL
    ) STRICT;",
    // 3: when everything was last backed up; whether to link local items to
    // identical copies already in an existing destination ("continue it").
    "ALTER TABLE backup_sets ADD COLUMN last_backup_at INTEGER;
     ALTER TABLE backup_sets ADD COLUMN match_existing INTEGER NOT NULL DEFAULT 0;",
    // 4: small app settings (paused, start-at-sign-in asked, account shown).
    "CREATE TABLE settings (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    ) STRICT;",
    // 5: status counts read only what still needs uploading or keeps failing,
    // so they stay fast in large folders. The first condition must read
    // exactly as `entries::NEEDS_UPLOAD`.
    "CREATE INDEX entries_pending ON entries (set_id)
     WHERE present = 1 AND (drive_id IS NULL OR synced_size IS NOT local_size OR synced_mtime IS NOT local_mtime);
     CREATE INDEX entries_failing ON entries (set_id, failing_since)
     WHERE present = 1 AND failing_since IS NOT NULL;",
];

impl Store {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self, StoreError> {
        // WAL survives crashes; FULL sync favours durability over speed.
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let mut store = Self { conn };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&mut self) -> Result<(), StoreError> {
        let current: i64 = self.conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        for (version, sql) in (1_i64..).zip(MIGRATIONS).skip_while(|(version, _)| *version <= current) {
            let tx = self.conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", version)?;
            tx.commit()?;
        }
        Ok(())
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>, StoreError> {
        Ok(self.conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| row.get(0)).optional()?)
    }

    /// Stores a setting; `None` removes it.
    pub fn set_setting(&self, key: &str, value: Option<&str>) -> Result<(), StoreError> {
        match value {
            Some(value) => self.conn.execute("INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)", params![key, value])?,
            None => self.conn.execute("DELETE FROM settings WHERE key = ?1", [key])?,
        };
        Ok(())
    }

    /// The current backup set (v1 has at most one in use: the newest).
    pub fn backup_set(&self) -> Result<Option<BackupSet>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, local_root, drive_folder_id, drive_display_path
                 FROM backup_sets ORDER BY id DESC LIMIT 1",
                [],
                |row| {
                    let folder: Option<String> = row.get(2)?;
                    let display_path: Option<String> = row.get(3)?;
                    Ok(BackupSet {
                        id: row.get(0)?,
                        local_root: PathBuf::from(row.get::<_, String>(1)?),
                        destination: folder
                            .zip(display_path)
                            .map(|(folder, display_path)| Destination { folder: DriveId::new(folder), display_path }),
                    })
                },
            )
            .optional()?)
    }

    /// Starts a new backup set. An earlier set's rows stay (its Drive backup is untouched).
    pub fn create_backup_set(&self, local_root: &Path) -> Result<BackupSet, StoreError> {
        let root = local_root.to_str().ok_or(StoreError::NonUnicodePath)?;
        self.conn.execute("INSERT INTO backup_sets (local_root) VALUES (?1)", params![root])?;
        Ok(BackupSet { id: self.conn.last_insert_rowid(), local_root: local_root.to_owned(), destination: None })
    }

    pub fn set_destination(&self, set_id: i64, destination: &Destination) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE backup_sets SET drive_folder_id = ?1, drive_display_path = ?2 WHERE id = ?3",
            params![destination.folder.as_str(), destination.display_path, set_id],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_database_has_no_backup_set() {
        assert_eq!(Store::open_in_memory().unwrap().backup_set().unwrap(), None);
    }

    #[test]
    fn remembers_the_folder_and_destination_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("backpack.sqlite");
        let destination = Destination { folder: DriveId::new("f1"), display_path: "Backpack › Documents".into() };
        {
            let store = Store::open(&path).unwrap();
            let set = store.create_backup_set(Path::new(r"D:\Documents")).unwrap();
            store.set_destination(set.id, &destination).unwrap();
        }
        let set = Store::open(&path).unwrap().backup_set().unwrap().unwrap();
        assert_eq!(set.local_root, PathBuf::from(r"D:\Documents"));
        assert_eq!(set.destination, Some(destination));
    }

    #[test]
    fn the_newest_set_is_current_and_old_ones_are_kept() {
        let store = Store::open_in_memory().unwrap();
        store.create_backup_set(Path::new(r"D:\Old")).unwrap();
        store.create_backup_set(Path::new(r"D:\New")).unwrap();
        assert_eq!(store.backup_set().unwrap().unwrap().local_root, PathBuf::from(r"D:\New"));
        let count: i64 = store.conn.query_row("SELECT count(*) FROM backup_sets", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn migrating_twice_is_harmless() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("backpack.sqlite");
        Store::open(&path).unwrap();
        Store::open(&path).unwrap();
    }
}

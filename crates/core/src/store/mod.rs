//! Backpack's persistent state, in SQLite.
//!
//! The backup sets (local folder ↔ Drive destination), per-item records,
//! resumable upload sessions, skipped items and recent activity.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

use crate::destination::{self, Destination};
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

/// A local folder being backed up and where it goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSet {
    pub id: i64,
    pub local_root: PathBuf,
    pub destination: Option<Destination>,
    /// The folder's name in `My Drive / Backpack`, unique among Backpack's folders.
    pub name: String,
}

const SET_COLUMNS: &str = "id, local_root, drive_folder_id, drive_display_path, drive_name";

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
    // 6: several folders. Each keeps the Drive name it was given; a folder the
    // user stopped backing up keeps its records. Before this, only the newest
    // set was in use: the older ones are stopped.
    "ALTER TABLE backup_sets ADD COLUMN drive_name TEXT;
     ALTER TABLE backup_sets ADD COLUMN stopped_at INTEGER;
     UPDATE backup_sets SET stopped_at = unixepoch() * 1000 WHERE id < (SELECT max(id) FROM backup_sets);",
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

    /// The folders being backed up, in the order they were added.
    pub fn backup_sets(&self) -> Result<Vec<BackupSet>, StoreError> {
        self.sets(&format!("SELECT {SET_COLUMNS} FROM backup_sets WHERE stopped_at IS NULL ORDER BY id"), [])
    }

    pub fn backup_set(&self, id: i64) -> Result<Option<BackupSet>, StoreError> {
        Ok(self.sets(&format!("SELECT {SET_COLUMNS} FROM backup_sets WHERE id = ?1"), [id])?.into_iter().next())
    }

    /// The newest stopped set for this folder, if it was backed up before.
    pub fn stopped_set_for(&self, local_root: &Path) -> Result<Option<BackupSet>, StoreError> {
        let stopped = self.sets(&format!("SELECT {SET_COLUMNS} FROM backup_sets WHERE stopped_at IS NOT NULL ORDER BY id DESC"), [])?;
        Ok(stopped.into_iter().find(|set| same_path(&set.local_root, local_root)))
    }

    /// The Drive names of every folder Backpack ever backed up, stopped ones too.
    pub fn taken_names(&self) -> Result<Vec<String>, StoreError> {
        Ok(self.sets(&format!("SELECT {SET_COLUMNS} FROM backup_sets"), [])?.into_iter().map(|set| set.name).collect())
    }

    fn sets(&self, sql: &str, params: impl rusqlite::Params) -> Result<Vec<BackupSet>, StoreError> {
        let mut statement = self.conn.prepare_cached(sql)?;
        let rows = statement.query_map(params, |row| {
            let local_root = PathBuf::from(row.get::<_, String>(1)?);
            let folder: Option<String> = row.get(2)?;
            let display_path: Option<String> = row.get(3)?;
            // Sets from before names were stored: the name their Drive folder shows.
            let name = row.get::<_, Option<String>>(4)?.unwrap_or_else(|| {
                display_path
                    .as_deref()
                    .and_then(|path| path.rsplit(" › ").next())
                    .map_or_else(|| destination::name_for(&local_root), str::to_owned)
            });
            Ok(BackupSet {
                id: row.get(0)?,
                destination: folder
                    .zip(display_path)
                    .map(|(folder, display_path)| Destination { folder: DriveId::new(folder), display_path }),
                local_root,
                name,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Starts a new backup set named after its folder. An earlier set's rows
    /// stay (its Drive backup is untouched).
    pub fn create_backup_set(&self, local_root: &Path) -> Result<BackupSet, StoreError> {
        self.create_named_backup_set(local_root, &destination::name_for(local_root))
    }

    pub fn create_named_backup_set(&self, local_root: &Path, name: &str) -> Result<BackupSet, StoreError> {
        let root = local_root.to_str().ok_or(StoreError::NonUnicodePath)?;
        self.conn.execute("INSERT INTO backup_sets (local_root, drive_name) VALUES (?1, ?2)", params![root, name])?;
        Ok(BackupSet { id: self.conn.last_insert_rowid(), local_root: local_root.to_owned(), destination: None, name: name.to_owned() })
    }

    /// The user stopped backing up this folder. Its records and its Drive copy stay.
    pub fn stop_backup_set(&self, id: i64) -> Result<(), StoreError> {
        self.conn.execute("UPDATE backup_sets SET stopped_at = ?1 WHERE id = ?2", params![crate::now_ms(), id])?;
        Ok(())
    }

    /// A stopped folder is backed up again, continuing where it left off.
    pub fn restart_backup_set(&self, id: i64) -> Result<(), StoreError> {
        self.conn.execute("UPDATE backup_sets SET stopped_at = NULL WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn set_destination(&self, set_id: i64, destination: &Destination) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE backup_sets SET drive_folder_id = ?1, drive_display_path = ?2 WHERE id = ?3",
            params![destination.folder.as_str(), destination.display_path, set_id],
        )?;
        Ok(())
    }
}

/// Windows paths compare without regard to case.
pub fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_database_has_no_backup_set() {
        assert_eq!(Store::open_in_memory().unwrap().backup_sets().unwrap(), Vec::new());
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
        let set = Store::open(&path).unwrap().backup_sets().unwrap().remove(0);
        assert_eq!(set.local_root, PathBuf::from(r"D:\Documents"));
        assert_eq!(set.destination, Some(destination));
    }

    #[test]
    fn several_folders_are_backed_up_and_a_stopped_one_is_kept() {
        let store = Store::open_in_memory().unwrap();
        let documents = store.create_backup_set(Path::new(r"D:\Documents")).unwrap();
        let photos = store.create_named_backup_set(Path::new(r"E:\Photos"), "Photos (E)").unwrap();
        assert_eq!(store.backup_sets().unwrap(), [documents.clone(), photos.clone()]);

        store.stop_backup_set(documents.id).unwrap();
        assert_eq!(store.backup_sets().unwrap(), [photos]);
        assert_eq!(store.stopped_set_for(Path::new(r"d:\documents")).unwrap(), Some(documents.clone()));
        assert_eq!(store.taken_names().unwrap(), ["Documents", "Photos (E)"]);

        store.restart_backup_set(documents.id).unwrap();
        assert_eq!(store.backup_sets().unwrap().len(), 2);
        assert_eq!(store.stopped_set_for(Path::new(r"D:\Documents")).unwrap(), None);
    }

    #[test]
    fn upgrading_from_one_folder_keeps_only_the_newest_set_in_use() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("backpack.sqlite");
        {
            // A 0.1.0 database: schema 5, the newest set in use.
            let conn = Connection::open(&path).unwrap();
            let store = Store { conn };
            for (version, sql) in (1_i64..).zip(&MIGRATIONS[..5]) {
                store.conn.execute_batch(sql).unwrap();
                store.conn.pragma_update(None, "user_version", version).unwrap();
            }
            store.conn
                .execute_batch(
                    r"INSERT INTO backup_sets (local_root) VALUES ('D:\Old');
                      INSERT INTO backup_sets (local_root, drive_folder_id, drive_display_path)
                      VALUES ('D:\Documents', 'f1', 'Backpack › Documents (2)');",
                )
                .unwrap();
        }
        let sets = Store::open(&path).unwrap().backup_sets().unwrap();
        assert_eq!(sets.len(), 1);
        assert_eq!(sets[0].local_root, PathBuf::from(r"D:\Documents"));
        assert_eq!(sets[0].name, "Documents (2)", "the name its Drive folder already has");
    }

    #[test]
    fn migrating_twice_is_harmless() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("backpack.sqlite");
        Store::open(&path).unwrap();
        Store::open(&path).unwrap();
    }
}

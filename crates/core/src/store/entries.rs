//! Per-item records: what Backpack saw locally and what it put in Drive.
//!
//! An entry is never deleted. A local item that disappears is marked not
//! `present`; its Drive copy is left alone (one-way rule) and the record is
//! kept so the same Drive file is reused if the path comes back.

use std::collections::HashSet;

use rusqlite::{OptionalExtension, Row, params};

use super::{Store, StoreError};
use crate::drive::DriveId;
use crate::relpath::RelPath;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::File => "file",
            Kind::Dir => "dir",
        }
    }
}

/// Size and modification time (ns since the Unix epoch) of a local file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub size: i64,
    pub mtime: i64,
}

/// Work left, for progress and status.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pending {
    pub files: i64,
    pub bytes: i64,
    pub folders: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: i64,
    pub rel_path: RelPath,
    pub kind: Kind,
    pub present: bool,
    pub file_id: Option<String>,
    /// Last seen locally (files only).
    pub local: Option<Stamp>,
    /// When `local` last changed (ms since the Unix epoch).
    pub observed_at: i64,
    pub drive_id: Option<DriveId>,
    pub remote_parent: Option<DriveId>,
    pub remote_name: Option<String>,
    /// What was last uploaded successfully (files only).
    pub synced: Option<Stamp>,
    /// Drive's MD5 of the last uploaded content.
    pub synced_md5: Option<String>,
    /// A create request may have reached Drive without its answer reaching us.
    pub create_attempted: bool,
    pub failing_since: Option<i64>,
    pub failure: Option<String>,
}

impl Entry {
    /// Whether the local file differs from what Drive holds.
    pub fn needs_upload(&self) -> bool {
        self.present && self.kind == Kind::File && (self.drive_id.is_none() || self.local != self.synced)
    }
}

const COLUMNS: &str = "id, rel_path, kind, present, file_id, local_size, local_mtime, observed_at, drive_id,
    remote_parent, remote_name, synced_size, synced_mtime, synced_md5, create_attempted, failing_since, failure";

fn stamp(size: Option<i64>, mtime: Option<i64>) -> Option<Stamp> {
    size.zip(mtime).map(|(size, mtime)| Stamp { size, mtime })
}

fn entry(row: &Row<'_>) -> rusqlite::Result<Entry> {
    let rel: String = row.get(1)?;
    let kind: String = row.get(2)?;
    Ok(Entry {
        id: row.get(0)?,
        rel_path: RelPath::parse(&rel).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, "invalid stored path".into())
        })?,
        kind: if kind == "dir" { Kind::Dir } else { Kind::File },
        present: row.get(3)?,
        file_id: row.get(4)?,
        local: stamp(row.get(5)?, row.get(6)?),
        observed_at: row.get(7)?,
        drive_id: row.get::<_, Option<String>>(8)?.map(DriveId::new),
        remote_parent: row.get::<_, Option<String>>(9)?.map(DriveId::new),
        remote_name: row.get(10)?,
        synced: stamp(row.get(11)?, row.get(12)?),
        synced_md5: row.get(13)?,
        create_attempted: row.get(14)?,
        failing_since: row.get(15)?,
        failure: row.get(16)?,
    })
}

fn parent_key(path: &RelPath) -> String {
    path.parent().map(|p| p.key()).unwrap_or_default()
}

/// SQL condition: `path_key` is `?2` or inside it (`?2` = '' means everything).
/// Present and not (fully) in Drive. Matches the `entries_pending` index exactly.
const NEEDS_UPLOAD: &str =
    "present = 1 AND (drive_id IS NULL OR synced_size IS NOT local_size OR synced_mtime IS NOT local_mtime)";

const IN_SCOPE: &str = "(?2 = '' OR path_key = ?2 OR substr(path_key, 1, length(?2) + 1) = ?2 || '/')";

impl Store {
    /// Runs `work` in one transaction: all of it lands, or none of it.
    pub fn in_transaction<T>(&self, work: impl FnOnce(&Store) -> Result<T, StoreError>) -> Result<T, StoreError> {
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        match work(self) {
            Ok(value) => {
                self.conn.execute_batch("COMMIT")?;
                Ok(value)
            }
            Err(error) => {
                // The original error matters more than a failed rollback.
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(error)
            }
        }
    }

    pub fn entry(&self, id: i64) -> Result<Entry, StoreError> {
        Ok(self.conn.query_row(&format!("SELECT {COLUMNS} FROM entries WHERE id = ?1"), [id], entry)?)
    }

    pub fn present_entry(&self, set: i64, path: &RelPath) -> Result<Option<Entry>, StoreError> {
        let mut statement = self
            .conn
            .prepare_cached(&format!("SELECT {COLUMNS} FROM entries WHERE set_id = ?1 AND path_key = ?2 AND present = 1"))?;
        Ok(statement.query_row(params![set, path.key()], entry).optional()?)
    }

    /// The newest gone record at `path` of this kind that has a Drive copy.
    pub fn gone_entry(&self, set: i64, path: &RelPath, kind: Kind) -> Result<Option<Entry>, StoreError> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT {COLUMNS} FROM entries WHERE set_id = ?1 AND path_key = ?2 AND present = 0
                     AND kind = ?3 AND drive_id IS NOT NULL ORDER BY id DESC LIMIT 1"
                ),
                params![set, path.key(), kind.as_str()],
                entry,
            )
            .optional()?)
    }

    /// Records carrying this Windows file ID, newest first.
    pub fn entries_with_file_id(&self, set: i64, file_id: &str, kind: Kind) -> Result<Vec<Entry>, StoreError> {
        let mut statement = self.conn.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM entries WHERE set_id = ?1 AND file_id = ?2 AND kind = ?3 ORDER BY id DESC"
        ))?;
        let rows = statement.query_map(params![set, file_id, kind.as_str()], entry)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Present records inside `scope` (`None` = the whole set).
    pub fn present_ids_in(&self, set: i64, scope: Option<&RelPath>) -> Result<Vec<i64>, StoreError> {
        let mut statement =
            self.conn.prepare_cached(&format!("SELECT id FROM entries WHERE set_id = ?1 AND present = 1 AND {IN_SCOPE}"))?;
        let rows = statement.query_map(params![set, scope.map(RelPath::key).unwrap_or_default()], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Every record (any state) at or under `path`.
    pub fn entries_within(&self, set: i64, path: &RelPath) -> Result<Vec<Entry>, StoreError> {
        let mut statement =
            self.conn.prepare_cached(&format!("SELECT {COLUMNS} FROM entries WHERE set_id = ?1 AND {IN_SCOPE}"))?;
        let rows = statement.query_map(params![set, path.key()], entry)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn insert_entry(
        &self,
        set: i64,
        path: &RelPath,
        kind: Kind,
        file_id: Option<&str>,
        local: Option<Stamp>,
        now: i64,
    ) -> Result<i64, StoreError> {
        self.conn.execute(
            "INSERT INTO entries (set_id, rel_path, path_key, parent_key, kind, file_id, local_size, local_mtime, observed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                set,
                path.as_str(),
                path.key(),
                parent_key(path),
                kind.as_str(),
                file_id,
                local.map(|s| s.size),
                local.map(|s| s.mtime),
                now
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Updates what was seen locally; `observed_at` moves only when it changed.
    pub fn observe(&self, id: i64, local: Option<Stamp>, now: i64) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE entries SET local_size = ?2, local_mtime = ?3,
                observed_at = CASE WHEN local_size IS ?2 AND local_mtime IS ?3 THEN observed_at ELSE ?4 END
             WHERE id = ?1",
            params![id, local.map(|s| s.size), local.map(|s| s.mtime), now],
        )?;
        Ok(())
    }

    /// Gives a record a new local path (rename, move, case change) and makes it present.
    pub fn relocate(&self, id: i64, path: &RelPath) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE entries SET rel_path = ?2, path_key = ?3, parent_key = ?4, present = 1 WHERE id = ?1",
            params![id, path.as_str(), path.key(), parent_key(path)],
        )?;
        Ok(())
    }

    pub fn set_file_id(&self, id: i64, file_id: Option<&str>) -> Result<(), StoreError> {
        self.conn.execute("UPDATE entries SET file_id = ?2 WHERE id = ?1", params![id, file_id])?;
        Ok(())
    }

    pub fn mark_gone(&self, ids: &[i64]) -> Result<(), StoreError> {
        let mut statement = self.conn.prepare_cached("UPDATE entries SET present = 0 WHERE id = ?1")?;
        for id in ids {
            statement.execute([id])?;
        }
        Ok(())
    }

    /// Marks gone any present records in `scope` that were not seen in a scan.
    pub fn mark_unseen_gone(&self, set: i64, scope: Option<&RelPath>, seen: &HashSet<i64>) -> Result<usize, StoreError> {
        let gone: Vec<i64> = self.present_ids_in(set, scope)?.into_iter().filter(|id| !seen.contains(id)).collect();
        self.mark_gone(&gone)?;
        Ok(gone.len())
    }

    // ---- Remote side -----------------------------------------------------

    /// Folders that exist locally but not yet in Drive, parents first.
    pub fn dirs_to_create(&self, set: i64) -> Result<Vec<Entry>, StoreError> {
        self.query_entries(
            "WHERE set_id = ?1 AND present = 1 AND kind = 'dir' AND drive_id IS NULL
             ORDER BY length(rel_path) - length(replace(rel_path, '/', '')), id",
            set,
        )
    }

    /// Files whose local content differs from Drive, smallest first.
    pub fn files_to_upload(&self, set: i64) -> Result<Vec<Entry>, StoreError> {
        self.query_entries(&format!("WHERE set_id = ?1 AND {NEEDS_UPLOAD} AND kind = 'file' ORDER BY local_size, id"), set)
    }

    /// Items already in Drive whose Drive name or folder no longer matches
    /// the local path, with the Drive folder they belong in now.
    pub fn items_to_move(&self, set: i64, root: &DriveId) -> Result<Vec<(Entry, DriveId)>, StoreError> {
        let mut statement = self.conn.prepare_cached(&format!(
            "SELECT {}, CASE WHEN e.parent_key = '' THEN ?2 ELSE p.drive_id END AS target
             FROM entries e
             LEFT JOIN entries p ON p.set_id = e.set_id AND p.present = 1 AND p.path_key = e.parent_key
             WHERE e.set_id = ?1 AND e.present = 1 AND e.drive_id IS NOT NULL
               AND (e.parent_key = '' OR p.drive_id IS NOT NULL)
             ORDER BY length(e.rel_path) - length(replace(e.rel_path, '/', '')), e.id",
            COLUMNS.split(',').map(|c| format!("e.{}", c.trim())).collect::<Vec<_>>().join(", ")
        ))?;
        let rows = statement.query_map(params![set, root.as_str()], |row| {
            Ok((entry(row)?, DriveId::new(row.get::<_, String>(17)?)))
        })?;
        let all: Vec<(Entry, DriveId)> = rows.collect::<Result<_, _>>()?;
        Ok(all
            .into_iter()
            .filter(|(e, target)| {
                e.remote_name.as_deref() != Some(e.rel_path.name()) || e.remote_parent.as_ref() != Some(target)
            })
            .collect())
    }

    /// The Drive folder that holds `path` (the destination root at the top level).
    pub fn remote_parent_of(&self, set: i64, path: &RelPath, root: &DriveId) -> Result<Option<DriveId>, StoreError> {
        let Some(parent) = path.parent() else { return Ok(Some(root.clone())) };
        Ok(self.present_entry(set, &parent)?.and_then(|p| p.drive_id))
    }

    /// Whether any record (present or gone) already owns this Drive item.
    pub fn drive_id_known(&self, set: i64, id: &DriveId) -> Result<bool, StoreError> {
        let mut statement = self.conn.prepare_cached("SELECT 1 FROM entries WHERE set_id = ?1 AND drive_id = ?2 LIMIT 1")?;
        Ok(statement.exists(params![set, id.as_str()])?)
    }

    pub fn set_create_attempted(&self, id: i64, attempted: bool) -> Result<(), StoreError> {
        self.conn.execute("UPDATE entries SET create_attempted = ?2 WHERE id = ?1", params![id, attempted])?;
        Ok(())
    }

    /// The item now exists in Drive as `drive_id` inside `parent` with `name`.
    pub fn record_placed(&self, id: i64, drive_id: &DriveId, parent: &DriveId, name: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE entries SET drive_id = ?2, remote_parent = ?3, remote_name = ?4, create_attempted = 0 WHERE id = ?1",
            params![id, drive_id.as_str(), parent.as_str(), name],
        )?;
        Ok(())
    }

    /// The content described by `synced` is safely in Drive with this MD5.
    pub fn record_synced(&self, id: i64, synced: Stamp, md5: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE entries SET synced_size = ?2, synced_mtime = ?3, synced_md5 = ?4,
                failing_since = NULL, failure = NULL WHERE id = ?1",
            params![id, synced.size, synced.mtime, md5],
        )?;
        Ok(())
    }

    /// The Drive copy is gone (deleted by the user in Drive): forget it so the
    /// item is uploaded again. Nothing remote is touched.
    pub fn forget_remote(&self, id: i64) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE entries SET drive_id = NULL, remote_parent = NULL, remote_name = NULL,
                synced_size = NULL, synced_mtime = NULL, synced_md5 = NULL, create_attempted = 0 WHERE id = ?1",
            [id],
        )?;
        self.delete_upload_session(id)
    }

    /// Present records whose Drive copy should be directly inside `folder`.
    pub fn placed_children(&self, set: i64, folder: &DriveId) -> Result<Vec<Entry>, StoreError> {
        let mut statement = self.conn.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM entries WHERE set_id = ?1 AND present = 1 AND remote_parent = ?2 AND drive_id IS NOT NULL"
        ))?;
        let rows = statement.query_map(params![set, folder.as_str()], entry)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Present folders that exist in Drive.
    pub fn placed_dirs(&self, set: i64) -> Result<Vec<Entry>, StoreError> {
        self.query_entries("WHERE set_id = ?1 AND present = 1 AND kind = 'dir' AND drive_id IS NOT NULL", set)
    }

    pub fn record_failure(&self, id: i64, failure: &str, now: i64) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE entries SET failure = ?2, failing_since = coalesce(failing_since, ?3) WHERE id = ?1",
            params![id, failure, now],
        )?;
        Ok(())
    }

    pub fn clear_failure(&self, id: i64) -> Result<(), StoreError> {
        self.conn.execute("UPDATE entries SET failure = NULL, failing_since = NULL WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Present files that have failed since before `since` (ms).
    pub fn failing_since_before(&self, set: i64, since: i64) -> Result<Vec<Entry>, StoreError> {
        let mut statement = self.conn.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM entries
             WHERE set_id = ?1 AND present = 1 AND failing_since IS NOT NULL AND failing_since <= ?2 ORDER BY rel_path"
        ))?;
        let rows = statement.query_map(params![set, since], entry)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    // ---- Progress and status ---------------------------------------------------

    /// What is still to do: files to upload and their bytes, plus folders to
    /// create, leaving out files failing since before `stuck_before`.
    pub fn pending(&self, set: i64, stuck_before: i64) -> Result<Pending, StoreError> {
        // Folders have no sizes or times, so for them this is "not in Drive yet".
        let mut statement = self.conn.prepare_cached(&format!(
            "SELECT
                count(*) FILTER (WHERE kind = 'file'),
                coalesce(sum(local_size) FILTER (WHERE kind = 'file'), 0),
                count(*) FILTER (WHERE kind = 'dir')
             FROM entries
             WHERE set_id = ?1 AND {NEEDS_UPLOAD} AND (failing_since IS NULL OR failing_since > ?2)"
        ))?;
        Ok(statement.query_row(params![set, stuck_before], |row| {
            Ok(Pending { files: row.get(0)?, bytes: row.get(1)?, folders: row.get(2)? })
        })?)
    }

    pub fn last_backup_at(&self, set: i64) -> Result<Option<i64>, StoreError> {
        Ok(self.conn.query_row("SELECT last_backup_at FROM backup_sets WHERE id = ?1", [set], |row| row.get(0))?)
    }

    pub fn set_last_backup_at(&self, set: i64, at: i64) -> Result<(), StoreError> {
        self.conn.execute("UPDATE backup_sets SET last_backup_at = ?2 WHERE id = ?1", params![set, at])?;
        Ok(())
    }

    /// The user chose to continue an existing destination: before uploading,
    /// link local items to identical copies already there.
    pub fn set_match_existing(&self, set: i64, enabled: bool) -> Result<(), StoreError> {
        self.conn.execute("UPDATE backup_sets SET match_existing = ?2 WHERE id = ?1", params![set, enabled])?;
        Ok(())
    }

    pub fn match_existing(&self, set: i64) -> Result<bool, StoreError> {
        Ok(self.conn.query_row("SELECT match_existing FROM backup_sets WHERE id = ?1", [set], |row| row.get(0))?)
    }

    // ---- Upload sessions (resumable uploads survive restarts) -----------------

    pub fn upload_session(&self, id: i64) -> Result<Option<(String, Stamp)>, StoreError> {
        Ok(self
            .conn
            .query_row("SELECT uri, size, mtime FROM upload_sessions WHERE entry_id = ?1", [id], |row| {
                Ok((row.get(0)?, Stamp { size: row.get(1)?, mtime: row.get(2)? }))
            })
            .optional()?)
    }

    pub fn save_upload_session(&self, id: i64, uri: &str, stamp: Stamp, now: i64) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT OR REPLACE INTO upload_sessions (entry_id, uri, size, mtime, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, uri, stamp.size, stamp.mtime, now],
        )?;
        Ok(())
    }

    pub fn delete_upload_session(&self, id: i64) -> Result<(), StoreError> {
        self.conn.execute("DELETE FROM upload_sessions WHERE entry_id = ?1", [id])?;
        Ok(())
    }

    // ---- Skipped items and activity --------------------------------------------

    /// Replaces the skipped list inside `scope` with `items` (path, reason).
    pub fn replace_skipped(&self, set: i64, scope: Option<&RelPath>, items: &[(RelPath, String)]) -> Result<(), StoreError> {
        let prefix = scope.map(RelPath::key).unwrap_or_default();
        self.conn.execute(
            "DELETE FROM skipped WHERE set_id = ?1 AND (?2 = '' OR lower(rel_path) = ?2
                OR substr(lower(rel_path), 1, length(?2) + 1) = ?2 || '/')",
            params![set, prefix],
        )?;
        let mut statement = self.conn.prepare_cached("INSERT OR REPLACE INTO skipped VALUES (?1, ?2, ?3)")?;
        for (path, reason) in items {
            statement.execute(params![set, path.as_str(), reason])?;
        }
        Ok(())
    }

    pub fn skipped(&self, set: i64) -> Result<Vec<(RelPath, String)>, StoreError> {
        let mut statement = self.conn.prepare_cached("SELECT rel_path, reason FROM skipped WHERE set_id = ?1 ORDER BY rel_path")?;
        let rows = statement.query_map([set], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
        Ok(rows
            .filter_map(Result::ok)
            .filter_map(|(path, reason)| RelPath::parse(&path).map(|p| (p, reason)))
            .collect())
    }

    /// Keeps the 20 most recent uploads for Settings → Recent.
    pub fn add_activity(&self, set: i64, path: &RelPath, now: i64) -> Result<(), StoreError> {
        self.conn.execute("INSERT INTO activity (set_id, rel_path, at) VALUES (?1, ?2, ?3)", params![set, path.as_str(), now])?;
        self.conn.execute(
            "DELETE FROM activity WHERE set_id = ?1 AND id NOT IN
                (SELECT id FROM activity WHERE set_id = ?1 ORDER BY id DESC LIMIT 20)",
            [set],
        )?;
        Ok(())
    }

    pub fn recent_activity(&self, set: i64) -> Result<Vec<(RelPath, i64)>, StoreError> {
        let mut statement = self.conn.prepare_cached("SELECT rel_path, at FROM activity WHERE set_id = ?1 ORDER BY id DESC")?;
        let rows = statement.query_map([set], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))?;
        Ok(rows.filter_map(Result::ok).filter_map(|(path, at)| RelPath::parse(&path).map(|p| (p, at))).collect())
    }

    fn query_entries(&self, condition: &str, set: i64) -> Result<Vec<Entry>, StoreError> {
        let mut statement = self.conn.prepare_cached(&format!("SELECT {COLUMNS} FROM entries {condition}"))?;
        let rows = statement.query_map([set], entry)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_queries_use_their_partial_indexes() {
        let store = Store::open_in_memory().unwrap();
        for (query, index) in [
            (
                format!("SELECT count(*) FROM entries WHERE set_id = 1 AND {NEEDS_UPLOAD} AND (failing_since IS NULL OR failing_since > 0)"),
                "entries_pending",
            ),
            (format!("SELECT id FROM entries WHERE set_id = 1 AND {NEEDS_UPLOAD} AND kind = 'file' ORDER BY local_size, id"), "entries_pending"),
            (
                "SELECT id FROM entries WHERE set_id = 1 AND present = 1 AND failing_since IS NOT NULL AND failing_since <= 5 ORDER BY rel_path"
                    .to_owned(),
                "entries_failing",
            ),
        ] {
            let plan: Vec<String> = store
                .conn
                .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
                .unwrap()
                .query_map([], |row| row.get::<_, String>(3))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert!(plan.iter().any(|step| step.contains(index)), "{query}: {plan:?}");
        }
    }

    fn path(value: &str) -> RelPath {
        RelPath::parse(value).unwrap()
    }

    fn store_with_set() -> (Store, i64) {
        let store = Store::open_in_memory().unwrap();
        let set = store.create_backup_set(std::path::Path::new(r"D:\Docs")).unwrap().id;
        (store, set)
    }

    const A: Stamp = Stamp { size: 10, mtime: 1 };
    const B: Stamp = Stamp { size: 12, mtime: 2 };

    #[test]
    fn a_new_file_needs_uploading_until_synced() {
        let (store, set) = store_with_set();
        let id = store.insert_entry(set, &path("a.txt"), Kind::File, None, Some(A), 0).unwrap();
        assert!(store.entry(id).unwrap().needs_upload());
        store.record_placed(id, &DriveId::new("d1"), &DriveId::new("root"), "a.txt").unwrap();
        store.record_synced(id, A, "md5").unwrap();
        assert!(!store.entry(id).unwrap().needs_upload());
        store.observe(id, Some(B), 5).unwrap();
        assert!(store.entry(id).unwrap().needs_upload());
        assert_eq!(store.files_to_upload(set).unwrap().len(), 1);
    }

    #[test]
    fn observe_moves_the_clock_only_on_change() {
        let (store, set) = store_with_set();
        let id = store.insert_entry(set, &path("a.txt"), Kind::File, None, Some(A), 100).unwrap();
        store.observe(id, Some(A), 200).unwrap();
        assert_eq!(store.entry(id).unwrap().observed_at, 100);
        store.observe(id, Some(B), 300).unwrap();
        assert_eq!(store.entry(id).unwrap().observed_at, 300);
    }

    #[test]
    fn gone_records_free_their_path_but_stay_findable() {
        let (store, set) = store_with_set();
        let old = store.insert_entry(set, &path("a.txt"), Kind::File, None, Some(A), 0).unwrap();
        store.record_placed(old, &DriveId::new("d1"), &DriveId::new("root"), "a.txt").unwrap();
        store.mark_gone(&[old]).unwrap();
        assert!(store.present_entry(set, &path("A.TXT")).unwrap().is_none());
        assert_eq!(store.gone_entry(set, &path("a.txt"), Kind::File).unwrap().unwrap().id, old);
        // A new present record may take the path again.
        store.insert_entry(set, &path("a.txt"), Kind::File, None, Some(B), 1).unwrap();
    }

    #[test]
    fn two_present_records_cannot_share_a_path_case_insensitively() {
        let (store, set) = store_with_set();
        store.insert_entry(set, &path("a.txt"), Kind::File, None, Some(A), 0).unwrap();
        assert!(store.insert_entry(set, &path("A.txt"), Kind::File, None, Some(A), 0).is_err());
    }

    #[test]
    fn scope_queries_match_whole_names_only() {
        let (store, set) = store_with_set();
        let work = store.insert_entry(set, &path("Work"), Kind::Dir, None, None, 0).unwrap();
        let inner = store.insert_entry(set, &path("Work/a.txt"), Kind::File, None, Some(A), 0).unwrap();
        store.insert_entry(set, &path("Workshop/b.txt"), Kind::File, None, Some(A), 0).unwrap();
        let mut ids = store.present_ids_in(set, Some(&path("work"))).unwrap();
        ids.sort();
        assert_eq!(ids, vec![work, inner]);
        assert_eq!(store.present_ids_in(set, None).unwrap().len(), 3);
    }

    #[test]
    fn dirs_are_created_parents_first() {
        let (store, set) = store_with_set();
        store.insert_entry(set, &path("a/b/c"), Kind::Dir, None, None, 0).unwrap();
        store.insert_entry(set, &path("a"), Kind::Dir, None, None, 0).unwrap();
        store.insert_entry(set, &path("a/b"), Kind::Dir, None, None, 0).unwrap();
        let order: Vec<String> = store.dirs_to_create(set).unwrap().into_iter().map(|e| e.rel_path.to_string()).collect();
        assert_eq!(order, ["a", "a/b", "a/b/c"]);
    }

    #[test]
    fn moved_items_report_their_new_drive_folder() {
        let (store, set) = store_with_set();
        let root = DriveId::new("root-folder");
        let dir = store.insert_entry(set, &path("Archive"), Kind::Dir, None, None, 0).unwrap();
        store.record_placed(dir, &DriveId::new("archive"), &root, "Archive").unwrap();
        let file = store.insert_entry(set, &path("a.txt"), Kind::File, None, Some(A), 0).unwrap();
        store.record_placed(file, &DriveId::new("f"), &root, "a.txt").unwrap();
        assert!(store.items_to_move(set, &root).unwrap().is_empty());

        store.relocate(file, &path("Archive/renamed.txt")).unwrap();
        let moves = store.items_to_move(set, &root).unwrap();
        assert_eq!(moves.len(), 1);
        assert_eq!(moves[0].0.id, file);
        assert_eq!(moves[0].1, DriveId::new("archive"));
    }

    #[test]
    fn pending_counts_work_but_not_files_stuck_for_long() {
        let (store, set) = store_with_set();
        store.insert_entry(set, &path("Dir"), Kind::Dir, None, None, 0).unwrap();
        store.insert_entry(set, &path("a.txt"), Kind::File, None, Some(A), 0).unwrap();
        let stuck = store.insert_entry(set, &path("locked.db"), Kind::File, None, Some(B), 0).unwrap();
        store.record_failure(stuck, "unreadable", 100).unwrap();
        assert_eq!(store.pending(set, 50).unwrap(), Pending { files: 2, bytes: 22, folders: 1 });
        assert_eq!(store.pending(set, 100).unwrap(), Pending { files: 1, bytes: 10, folders: 1 });
    }

    #[test]
    fn upload_sessions_round_trip() {
        let (store, set) = store_with_set();
        let id = store.insert_entry(set, &path("big.iso"), Kind::File, None, Some(A), 0).unwrap();
        store.save_upload_session(id, "https://upload/session", A, 0).unwrap();
        assert_eq!(store.upload_session(id).unwrap(), Some(("https://upload/session".into(), A)));
        store.delete_upload_session(id).unwrap();
        assert_eq!(store.upload_session(id).unwrap(), None);
    }

    #[test]
    fn activity_keeps_the_last_twenty() {
        let (store, set) = store_with_set();
        for n in 0..25 {
            store.add_activity(set, &path(&format!("f{n}.txt")), n).unwrap();
        }
        let recent = store.recent_activity(set).unwrap();
        assert_eq!(recent.len(), 20);
        assert_eq!(recent[0].0.as_str(), "f24.txt");
    }

    #[test]
    fn a_failed_transaction_leaves_nothing_behind() {
        let (store, set) = store_with_set();
        let result: Result<(), StoreError> = store.in_transaction(|s| {
            s.insert_entry(set, &path("a.txt"), Kind::File, None, Some(A), 0)?;
            s.insert_entry(set, &path("A.TXT"), Kind::File, None, Some(A), 0)?;
            Ok(())
        });
        assert!(result.is_err());
        assert!(store.present_entry(set, &path("a.txt")).unwrap().is_none());
    }
}

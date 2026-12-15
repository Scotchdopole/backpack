//! Local scanning: walk the folder, then bring the records in line with it.
//!
//! Scanning only ever changes Backpack's own records. A disappeared item is
//! marked not present, never "deleted": nothing here reaches Drive. A folder
//! that cannot be listed, or a root that vanishes mid-scan, marks nothing
//! gone at all.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::time::UNIX_EPOCH;

use crate::relpath::RelPath;
use crate::store::{Kind, Stamp, Store, StoreError};

#[derive(Debug, thiserror::Error)]
pub enum ScanError {
    /// The chosen folder is missing (unplugged drive, renamed folder…).
    #[error("the backed-up folder was not found")]
    FolderNotFound,
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// Why an item is listed in Needs attention instead of being backed up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// Symbolic link or junction.
    Link,
    /// Cloud placeholder (e.g. OneDrive "online-only"): reading it would download it.
    OnlineOnly,
    /// A folder Backpack is not allowed to list.
    Unreadable,
    /// Name that cannot be represented (not valid Unicode) or that differs
    /// from a sibling only by letter case.
    UnsupportedName,
}

impl SkipReason {
    pub fn as_str(self) -> &'static str {
        match self {
            SkipReason::Link => "link",
            SkipReason::OnlineOnly => "online-only",
            SkipReason::Unreadable => "unreadable",
            SkipReason::UnsupportedName => "unsupported-name",
        }
    }
}

/// Built-in exclusions (spec: no user-defined rules in v1).
pub fn is_excluded(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.starts_with("~$")
        || [".tmp", ".crdownload", ".part"].iter().any(|ext| lower.ends_with(ext))
        || ["thumbs.db", "desktop.ini", "$recycle.bin", "system volume information"].contains(&lower.as_str())
}

const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x4_0000;
const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;

/// Whether reading a file would make the cloud provider download it.
pub fn is_online_only(attributes: u32) -> bool {
    attributes & (FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS) != 0
}

/// Size and modification time of a local file.
pub fn stamp_of(meta: &fs::Metadata) -> Stamp {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |since| i64::try_from(since.as_nanos()).unwrap_or(i64::MAX));
    Stamp { size: i64::try_from(meta.len()).unwrap_or(i64::MAX), mtime }
}

/// The Windows file ID (stable across renames and moves on one volume).
pub fn file_id_of(path: &Path) -> Option<String> {
    Some(match file_id::get_file_id(path).ok()? {
        file_id::FileId::HighRes { volume_serial_number, file_id } => format!("{volume_serial_number:x}-{file_id:x}"),
        file_id::FileId::LowRes { volume_serial_number, file_index } => format!("{volume_serial_number:x}-{file_index:x}"),
        file_id::FileId::Inode { device_id, inode_number } => format!("{device_id:x}-{inode_number:x}"),
    })
}

#[derive(Debug)]
struct Observed {
    path: RelPath,
    kind: Kind,
    stamp: Option<Stamp>,
}

/// What a walk saw. Produced without touching the database.
#[derive(Debug, Default)]
pub struct Walk {
    items: Vec<Observed>,
    skipped: Vec<(RelPath, SkipReason)>,
    /// Folders that could not be listed: nothing inside them is marked gone.
    unreadable: Vec<RelPath>,
}

impl Walk {
    /// Records one item; returns it when it is a folder to descend into.
    fn observe(&mut self, path: RelPath, meta: &fs::Metadata) -> Option<RelPath> {
        if meta.file_type().is_symlink() {
            self.skipped.push((path, SkipReason::Link));
            None
        } else if meta.is_dir() {
            self.items.push(Observed { path: path.clone(), kind: Kind::Dir, stamp: None });
            Some(path)
        } else if is_online_only(meta.file_attributes()) {
            self.skipped.push((path, SkipReason::OnlineOnly));
            None
        } else {
            self.items.push(Observed { path, kind: Kind::File, stamp: Some(stamp_of(meta)) });
            None
        }
    }

    fn cannot_list(&mut self, dir: RelPath) {
        self.skipped.push((dir.clone(), SkipReason::Unreadable));
        self.unreadable.push(dir);
    }
}

/// Backpack's own data folder as a path inside `root`, if it is there: it is
/// never backed up (its database and log change with every upload).
pub fn own_data_inside(root: &Path, data_dir: &Path) -> Option<RelPath> {
    // Resolved, so letter case and short names cannot hide the relation.
    RelPath::of(&fs::canonicalize(root).ok()?, &fs::canonicalize(data_dir).ok()?)
}

/// Lists `scope` (or the whole folder) under `root`, leaving out `skip`. Blocking.
pub fn walk(root: &Path, scope: Option<&RelPath>, skip: Option<&RelPath>) -> Result<Walk, ScanError> {
    if !root.is_dir() {
        return Err(ScanError::FolderNotFound);
    }
    let mut walk = Walk::default();
    let mut pending: Vec<Option<RelPath>> = Vec::new();
    match scope {
        None => pending.push(None),
        // Changes inside excluded items (e.g. "$RECYCLE.BIN/…") are not ours.
        Some(scope) if scope.as_str().split('/').any(is_excluded) => {}
        Some(scope) if skip.is_some_and(|skip| scope.is_within(skip)) => {}
        Some(scope) => match fs::symlink_metadata(scope.to_local(root)) {
            Ok(meta) => pending.extend(walk.observe(scope.clone(), &meta).map(Some)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => walk.cannot_list(scope.clone()),
        },
    }

    while let Some(dir) = pending.pop() {
        let local = dir.as_ref().map_or_else(|| root.to_path_buf(), |dir| dir.to_local(root));
        let listing = match fs::read_dir(&local) {
            Ok(listing) => listing,
            // Removed while we were walking: genuinely gone.
            Err(error) if error.kind() == io::ErrorKind::NotFound && dir.is_some() => continue,
            Err(_) => match dir {
                Some(dir) => {
                    walk.cannot_list(dir);
                    continue;
                }
                None => return Err(ScanError::FolderNotFound),
            },
        };
        let mut names = HashSet::new();
        for item in listing {
            let Ok(item) = item else {
                if let Some(dir) = dir.clone() {
                    walk.cannot_list(dir);
                }
                break;
            };
            let name = item.file_name();
            let Some(name) = name.to_str() else {
                let shown = RelPath::child(dir.as_ref(), &name.to_string_lossy().replace(['/', '\\', ':'], "_"));
                walk.skipped.push((shown, SkipReason::UnsupportedName));
                continue;
            };
            if is_excluded(name) {
                continue;
            }
            let path = RelPath::child(dir.as_ref(), name);
            if skip.is_some_and(|skip| path.is_within(skip)) {
                continue;
            }
            // Case-sensitive folders can hold "a.txt" and "A.txt"; Drive
            // paths here are case-insensitive, so only the first is kept.
            if !names.insert(name.to_lowercase()) {
                walk.skipped.push((path, SkipReason::UnsupportedName));
                continue;
            }
            match item.metadata() {
                Ok(meta) => pending.extend(walk.observe(path, &meta).map(Some)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(_) => walk.skipped.push((path, SkipReason::Unreadable)),
            }
        }
    }

    // A drive unplugged mid-walk must not look like "everything deleted".
    if !root.is_dir() {
        return Err(ScanError::FolderNotFound);
    }
    Ok(walk)
}

/// Brings the records for `scope` in line with `walk`, in one transaction.
pub fn apply(store: &Store, set: i64, root: &Path, scope: Option<&RelPath>, walk: Walk, now: i64) -> Result<(), ScanError> {
    let Walk { mut items, skipped, unreadable } = walk;
    // Parents first, so a renamed folder carries its contents with it.
    items.sort_by_key(|item| item.path.depth());
    store.in_transaction(|store| {
        let mut seen = HashSet::new();
        for item in &items {
            reconcile(store, set, root, item, now, &mut seen)?;
        }
        for dir in &unreadable {
            seen.extend(store.present_ids_in(set, Some(dir))?);
        }
        store.mark_unseen_gone(set, scope, &seen)?;
        let skipped: Vec<(RelPath, String)> =
            skipped.into_iter().map(|(path, reason)| (path, reason.as_str().to_owned())).collect();
        store.replace_skipped(set, scope, &skipped)
    })?;
    Ok(())
}

fn reconcile(store: &Store, set: i64, root: &Path, item: &Observed, now: i64, seen: &mut HashSet<i64>) -> Result<(), StoreError> {
    // 1. Same path as before (possibly a case-only rename, or an app that
    //    saves by replacing the file): the same record, maybe modified.
    if let Some(entry) = store.present_entry(set, &item.path)? {
        if entry.kind == item.kind && seen.insert(entry.id) {
            if entry.rel_path != item.path {
                store.relocate(entry.id, &item.path)?;
            }
            if entry.local != item.stamp {
                store.observe(entry.id, item.stamp, now)?;
                store.set_file_id(entry.id, file_id_of(&item.path.to_local(root)).as_deref())?;
            }
            return Ok(());
        }
        // A folder replaced by a file of the same name, or the reverse.
        store.mark_gone(&[entry.id])?;
    }

    // 2. A known item that moved here (same Windows file ID).
    let file_id = file_id_of(&item.path.to_local(root));
    if let Some(moved) = file_id.as_deref().map(|id| moved_from(store, set, root, id, item.kind, seen)).transpose()?.flatten() {
        let descendants = if item.kind == Kind::Dir && moved.present {
            store.entries_within(set, &moved.rel_path)?
        } else {
            Vec::new()
        };
        store.relocate(moved.id, &item.path)?;
        store.observe(moved.id, item.stamp, now)?;
        for child in descendants.into_iter().filter(|child| child.present && child.id != moved.id) {
            if let Some(path) = child.rel_path.rebase(&moved.rel_path, &item.path)
                && store.present_entry(set, &path)?.is_none()
            {
                store.relocate(child.id, &path)?;
            }
        }
        seen.insert(moved.id);
        return Ok(());
    }

    // 3. Something comes back where a deleted item used to be: reuse its
    //    Drive copy (an identical file is not uploaded again; a different
    //    one becomes a new version of it).
    if let Some(previous) = store.gone_entry(set, &item.path, item.kind)? {
        store.relocate(previous.id, &item.path)?;
        store.set_file_id(previous.id, file_id.as_deref())?;
        store.observe(previous.id, item.stamp, now)?;
        seen.insert(previous.id);
        return Ok(());
    }

    // 4. Genuinely new.
    seen.insert(store.insert_entry(set, &item.path, item.kind, file_id.as_deref(), item.stamp, now)?);
    Ok(())
}

/// The record this file ID belonged to, if that item has really left its old
/// path (a hard link still present there is not a move).
fn moved_from(
    store: &Store,
    set: i64,
    root: &Path,
    file_id: &str,
    kind: Kind,
    seen: &HashSet<i64>,
) -> Result<Option<crate::store::Entry>, StoreError> {
    Ok(store.entries_with_file_id(set, file_id, kind)?.into_iter().find(|candidate| {
        !seen.contains(&candidate.id)
            && (!candidate.present || file_id_of(&candidate.rel_path.to_local(root)).as_deref() != Some(file_id))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Fixture {
        dir: tempfile::TempDir,
        store: Store,
        set: i64,
        now: i64,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open_in_memory().unwrap();
            let set = store.create_backup_set(dir.path()).unwrap().id;
            Self { dir, store, set, now: 0 }
        }

        fn root(&self) -> PathBuf {
            self.dir.path().to_path_buf()
        }

        fn write(&self, rel: &str, content: &str) {
            let path = self.dir.path().join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }

        fn scan(&mut self) {
            self.scan_in(None);
        }

        fn scan_in(&mut self, scope: Option<&str>) {
            self.now += 1;
            let scope = scope.map(|s| RelPath::parse(s).unwrap());
            let walk = walk(&self.root(), scope.as_ref(), None).unwrap();
            apply(&self.store, self.set, &self.root(), scope.as_ref(), walk, self.now).unwrap();
        }

        fn present(&self, rel: &str) -> Option<crate::store::Entry> {
            self.store.present_entry(self.set, &RelPath::parse(rel).unwrap()).unwrap()
        }

        fn id(&self, rel: &str) -> i64 {
            self.present(rel).unwrap_or_else(|| panic!("{rel} not present")).id
        }
    }

    #[test]
    fn records_files_and_folders_but_not_exclusions() {
        let mut fx = Fixture::new();
        fx.write("a.txt", "a");
        fx.write("Sub/b.txt", "b");
        fs::create_dir(fx.dir.path().join("Empty")).unwrap();
        for junk in ["~$draft.docx", "x.TMP", "Thumbs.db", "desktop.ini", "video.part", "d.crdownload"] {
            fx.write(junk, "junk");
        }
        fx.scan();
        assert_eq!(fx.present("a.txt").unwrap().kind, Kind::File);
        assert_eq!(fx.present("Sub").unwrap().kind, Kind::Dir);
        assert!(fx.present("Sub/b.txt").is_some());
        assert!(fx.present("Empty").is_some(), "empty folders are backed up too");
        assert_eq!(fx.store.present_ids_in(fx.set, None).unwrap().len(), 4);
    }

    #[test]
    fn a_modified_file_needs_uploading() {
        let mut fx = Fixture::new();
        fx.write("a.txt", "one");
        fx.scan();
        let id = fx.id("a.txt");
        fx.write("a.txt", "longer content");
        fx.scan();
        assert_eq!(fx.id("a.txt"), id);
        assert_eq!(fx.present("a.txt").unwrap().local.unwrap().size, 14);
    }

    #[test]
    fn a_renamed_or_moved_file_keeps_its_record() {
        let mut fx = Fixture::new();
        fx.write("a.txt", "a");
        fs::create_dir(fx.dir.path().join("Archive")).unwrap();
        fx.scan();
        let id = fx.id("a.txt");
        fs::rename(fx.dir.path().join("a.txt"), fx.dir.path().join("Archive/renamed.txt")).unwrap();
        fx.scan();
        assert_eq!(fx.id("Archive/renamed.txt"), id);
        assert!(fx.present("a.txt").is_none());
    }

    #[test]
    fn a_renamed_folder_carries_its_contents() {
        let mut fx = Fixture::new();
        fx.write("Old/x.txt", "x");
        fx.write("Old/Deep/y.txt", "y");
        fx.scan();
        let ids = (fx.id("Old"), fx.id("Old/x.txt"), fx.id("Old/Deep/y.txt"));
        fs::rename(fx.dir.path().join("Old"), fx.dir.path().join("New")).unwrap();
        fx.scan();
        assert_eq!((fx.id("New"), fx.id("New/x.txt"), fx.id("New/Deep/y.txt")), ids);
    }

    #[test]
    fn a_case_only_rename_keeps_its_record() {
        let mut fx = Fixture::new();
        fx.write("report.txt", "r");
        fx.scan();
        let id = fx.id("report.txt");
        fs::rename(fx.dir.path().join("report.txt"), fx.dir.path().join("Report.txt")).unwrap();
        fx.scan();
        let entry = fx.present("Report.txt").unwrap();
        assert_eq!((entry.id, entry.rel_path.as_str()), (id, "Report.txt"));
    }

    #[test]
    fn a_deleted_file_is_only_marked_gone_and_comes_back_as_the_same_record() {
        let mut fx = Fixture::new();
        fx.write("a.txt", "a");
        fx.scan();
        let id = fx.id("a.txt");
        fs::remove_file(fx.dir.path().join("a.txt")).unwrap();
        fx.scan();
        assert!(fx.present("a.txt").is_none());
        let kept = fx.store.entry(id).unwrap();
        assert!(!kept.present, "the record is kept, not deleted");

        // Re-created at the same path: the record (and so its Drive copy) is reused.
        fx.store.record_placed(id, &crate::drive::DriveId::new("d"), &crate::drive::DriveId::new("r"), "a.txt").unwrap();
        fx.write("a.txt", "new content");
        fx.scan();
        assert_eq!(fx.id("a.txt"), id);
    }

    #[test]
    fn a_missing_root_marks_nothing_gone() {
        let mut fx = Fixture::new();
        fx.write("a.txt", "a");
        fx.scan();
        let missing = fx.dir.path().join("does-not-exist");
        assert!(matches!(walk(&missing, None, None), Err(ScanError::FolderNotFound)));
        assert!(fx.present("a.txt").is_some());
    }

    #[test]
    fn a_scoped_scan_only_affects_its_scope() {
        let mut fx = Fixture::new();
        fx.write("A/one.txt", "1");
        fx.write("B/two.txt", "2");
        fx.scan();
        fs::remove_file(fx.dir.path().join("B/two.txt")).unwrap();
        fx.write("A/three.txt", "3");
        fx.scan_in(Some("A"));
        assert!(fx.present("A/three.txt").is_some());
        assert!(fx.present("B/two.txt").is_some(), "outside the scope: untouched until scanned");
        fx.scan_in(Some("B"));
        assert!(fx.present("B/two.txt").is_none());
    }

    #[test]
    fn a_deleted_folder_scope_marks_its_contents_gone() {
        let mut fx = Fixture::new();
        fx.write("A/one.txt", "1");
        fx.scan();
        fs::remove_dir_all(fx.dir.path().join("A")).unwrap();
        fx.scan_in(Some("A"));
        assert!(fx.present("A").is_none());
        assert!(fx.present("A/one.txt").is_none());
    }

    #[test]
    fn junctions_are_skipped_and_listed() {
        let mut fx = Fixture::new();
        let target = tempfile::tempdir().unwrap();
        fs::write(target.path().join("outside.txt"), "o").unwrap();
        let link = fx.dir.path().join("Link");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(target.path())
            .output()
            .unwrap()
            .status;
        assert!(status.success());
        fx.scan();
        assert!(fx.present("Link").is_none());
        assert!(fx.present("Link/outside.txt").is_none(), "never follows a link out of the folder");
        let skipped = fx.store.skipped(fx.set).unwrap();
        assert_eq!(skipped, vec![(RelPath::parse("Link").unwrap(), "link".to_owned())]);
    }

    #[test]
    fn recognises_cloud_placeholders() {
        assert!(is_online_only(FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS | 0x20));
        assert!(is_online_only(FILE_ATTRIBUTE_OFFLINE));
        assert!(!is_online_only(0x20 | 0x80));
    }

    #[test]
    fn exclusions_match_names_case_insensitively() {
        for name in ["~$Book.xlsx", "A.TMP", "THUMBS.DB", "$Recycle.Bin", "System Volume Information", "x.Part"] {
            assert!(is_excluded(name), "{name}");
        }
        for name in ["notes.tmpl", "part.txt", "a.lnk", ".hidden"] {
            assert!(!is_excluded(name), "{name}");
        }
    }
}

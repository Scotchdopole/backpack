//! Putting local changes into Drive: folders, renames and moves, content.
//!
//! Every write goes to a Drive ID recorded in the store, or creates a new
//! item inside a recorded folder. Nothing is ever deleted, trashed or
//! downloaded (the [`DriveApi`] cannot). Before content replaces a Drive copy
//! that was edited in Drive, that revision is marked "keep forever".

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, SeekFrom};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

use bytes::Bytes;
use md5::{Digest, Md5};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use crate::drive::{ChunkOutcome, DriveApi, DriveError, DriveId, RemoteItem, RetryPolicy, UploadTarget};
use crate::now_ms;
use crate::scan::{is_online_only, stamp_of};
use crate::store::{Entry, Kind, SharedStore, Stamp, StoreError, with_store};

/// Files up to this size go up in one request.
const SMALL_FILE: i64 = 5 * 1024 * 1024;
/// Resumable chunk size (Drive requires multiples of 256 KiB).
pub(crate) const CHUNK: u64 = 8 * 1024 * 1024;
/// Consecutive failed chunks before giving up on this attempt (the session
/// is kept, so the next attempt continues where Drive stopped).
const CHUNK_FAILURES: u32 = 5;

#[derive(Debug, thiserror::Error)]
pub enum UploadError {
    #[error(transparent)]
    Drive(#[from] DriveError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("could not read the file: {0}")]
    Local(#[from] io::Error),
    #[error("Drive's copy did not match the local file")]
    Mismatch,
}

/// What happened to one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Uploaded {
    /// New content is in Drive and verified.
    Done,
    /// Drive already held exactly this content; nothing was sent.
    AlreadyInDrive,
    /// The file changed since it was last seen; it waits to settle again.
    Changed,
    /// Its Drive folder does not exist yet.
    NeedsParent,
    /// It is no longer a regular file inside the folder (link, placeholder…).
    NotEligible,
}

/// Everything an upload pass needs.
pub struct Uploader<'a, D: DriveApi> {
    pub drive: &'a D,
    pub store: &'a SharedStore,
    pub set: i64,
    /// The local folder, as chosen.
    pub root: &'a Path,
    /// The local folder with links resolved, to refuse paths leading out of it.
    pub canonical_root: PathBuf,
    /// The Drive folder of this backup.
    pub destination: &'a DriveId,
    pub retry: RetryPolicy,
}

impl<D: DriveApi> Uploader<'_, D> {
    fn db<T>(&self, work: impl FnOnce(&crate::store::Store) -> Result<T, StoreError>) -> Result<T, StoreError> {
        with_store(self.store, work)
    }

    /// Creates the Drive folders that exist only locally, parents first.
    pub async fn create_folders(&self) -> Result<(), UploadError> {
        for dir in self.db(|s| s.dirs_to_create(self.set))? {
            let Some(parent) = self.db(|s| s.remote_parent_of(self.set, &dir.rel_path, self.destination))? else {
                continue; // its parent failed earlier in this pass
            };
            let name = dir.rel_path.name();
            if dir.create_attempted
                && let Some(found) = self.unclaimed(self.drive.find_folders(&parent, name).await?)?
            {
                self.db(|s| s.record_placed(dir.id, &found.id, &parent, name))?;
                continue;
            }
            self.db(|s| s.set_create_attempted(dir.id, true))?;
            let created = self.drive.create_folder(&parent, name).await?;
            self.db(|s| s.record_placed(dir.id, &created.id, &parent, name))?;
        }
        Ok(())
    }

    /// Continuing an existing destination: links local folders to Drive
    /// folders of the same name, and local files to Drive files of the same
    /// name **and** identical content. Anything else is uploaded as a new
    /// item beside what is there: existing Drive files are never overwritten.
    pub async fn match_existing(&self) -> Result<(), UploadError> {
        let mut listings: HashMap<DriveId, Vec<RemoteItem>> = HashMap::new();
        let dirs = self.db(|s| s.dirs_to_create(self.set))?;
        let files = self.db(|s| s.files_to_upload(self.set))?.into_iter().filter(|f| f.drive_id.is_none());
        for entry in dirs.into_iter().chain(files) {
            let Some(parent) = self.db(|s| s.remote_parent_of(self.set, &entry.rel_path, self.destination))? else {
                continue;
            };
            if !listings.contains_key(&parent) {
                listings.insert(parent.clone(), self.list_all(&parent).await?);
            }
            let name = entry.rel_path.name();
            let is_dir = entry.kind == Kind::Dir;
            let candidates: Vec<RemoteItem> =
                listings[&parent].iter().filter(|item| item.name == name && item.is_folder() == is_dir).cloned().collect();
            if candidates.is_empty() {
                continue;
            }
            if is_dir {
                if let Some(found) = self.unclaimed(candidates)? {
                    self.db(|s| s.record_placed(entry.id, &found.id, &parent, name))?;
                }
                continue;
            }
            let local = entry.rel_path.to_local(self.root);
            let (Some(stamp), Some(now)) = (entry.local, self.eligible(&local)?) else { continue };
            if now != stamp {
                continue; // changing: it will be uploaded once settled
            }
            let md5 = md5_of_file(&local).await?;
            let same: Vec<RemoteItem> = candidates.into_iter().filter(|c| c.md5_checksum.as_deref() == Some(md5.as_str())).collect();
            if let Some(found) = self.unclaimed(same)? {
                self.db(|s| {
                    s.record_placed(entry.id, &found.id, &parent, name)?;
                    s.record_synced(entry.id, stamp, &md5)
                })?;
            }
        }
        Ok(())
    }

    async fn list_all(&self, folder: &DriveId) -> Result<Vec<RemoteItem>, DriveError> {
        let mut items = Vec::new();
        let mut page_token = None;
        loop {
            let page = self.drive.list_children(folder, page_token.as_deref(), 1000).await?;
            items.extend(page.items);
            page_token = page.next;
            if page_token.is_none() {
                return Ok(items);
            }
        }
    }

    /// Renames and moves Drive copies to match local renames and moves.
    pub async fn apply_moves(&self) -> Result<(), UploadError> {
        for (entry, target) in self.db(|s| s.items_to_move(self.set, self.destination))? {
            let (Some(id), Some(from)) = (&entry.drive_id, &entry.remote_parent) else { continue };
            let name = entry.rel_path.name();
            match self.drive.move_item(id, from, &target, name).await {
                Ok(moved) => self.db(|s| s.record_placed(entry.id, &moved.id, &target, name))?,
                Err(DriveError::NotFound) => self.forget(&entry)?,
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    /// Finds Drive copies the user deleted or trashed in Drive, so they are
    /// uploaded again. Changes nothing in Drive.
    pub async fn find_removed_in_drive(&self) -> Result<(), UploadError> {
        let mut folders = vec![self.destination.clone()];
        folders.extend(self.db(|s| s.placed_dirs(self.set))?.into_iter().filter_map(|dir| dir.drive_id));
        for folder in folders {
            let records = self.db(|s| s.placed_children(self.set, &folder))?;
            if records.is_empty() {
                continue;
            }
            let listed: HashSet<DriveId> = self.list_all(&folder).await?.into_iter().map(|item| item.id).collect();
            for record in records {
                let Some(id) = &record.drive_id else { continue };
                if listed.contains(id) {
                    continue;
                }
                // A listing is not proof: confirm before forgetting. A copy the
                // user merely moved elsewhere in Drive is still Backpack's.
                match self.drive.get(id).await {
                    Ok(item) if !item.trashed => {}
                    Ok(_) | Err(DriveError::NotFound) => self.forget(&record)?,
                    Err(error) => return Err(error.into()),
                }
            }
        }
        Ok(())
    }

    /// Uploads one file's current content, if Drive does not have it yet.
    pub async fn upload_file(&self, entry_id: i64) -> Result<Uploaded, UploadError> {
        let entry = self.db(|s| s.entry(entry_id))?;
        let Some(expected) = entry.local.filter(|_| entry.needs_upload()) else {
            return Ok(Uploaded::AlreadyInDrive);
        };
        let local = entry.rel_path.to_local(self.root);
        let Some(stamp) = self.eligible(&local)? else { return Ok(Uploaded::NotEligible) };
        if stamp != expected {
            self.db(|s| s.observe(entry.id, Some(stamp), now_ms()))?;
            return Ok(Uploaded::Changed);
        }

        // Where it goes, and what Drive holds there now.
        let mut existing: Option<(DriveId, Option<String>)> = None;
        let mut adopted = false;
        if let Some(id) = &entry.drive_id {
            match self.drive.get(id).await {
                Ok(item) if !item.trashed => {
                    if entry.synced_md5.is_some() && item.md5_checksum.is_some() && item.md5_checksum != entry.synced_md5 {
                        // Edited in Drive since Backpack's last upload: keep that version.
                        self.drive.keep_head_revision(id).await?;
                    }
                    existing = Some((id.clone(), item.md5_checksum));
                }
                // Deleted or trashed in Drive by the user: upload it again.
                Ok(_) | Err(DriveError::NotFound) => self.forget(&entry)?,
                Err(error) => return Err(error.into()),
            }
        }
        let parent = match &existing {
            Some(_) => None,
            None => match self.db(|s| s.remote_parent_of(self.set, &entry.rel_path, self.destination))? {
                Some(parent) => Some(parent),
                None => return Ok(Uploaded::NeedsParent),
            },
        };
        let name = entry.rel_path.name();
        if let Some(parent) = &parent
            && entry.create_attempted
            && let Some(found) = self.unclaimed(self.drive.find_files(parent, name).await?)?
        {
            // An earlier upload reached Drive but its answer did not reach us.
            self.db(|s| s.record_placed(entry.id, &found.id, parent, name))?;
            existing = Some((found.id, found.md5_checksum));
            adopted = true;
        }

        // Identical content (a restored file, a touched file): nothing to send.
        if let Some((_, Some(remote_md5))) = &existing
            && (adopted || entry.synced.map(|s| s.size) == Some(stamp.size))
            && &md5_of_file(&local).await? == remote_md5
        {
            return self.finish(&entry, &local, stamp, remote_md5, Uploaded::AlreadyInDrive);
        }

        let target = match (&existing, &parent) {
            (Some((id, _)), _) => UploadTarget::Existing(id),
            (None, Some(parent)) => {
                self.db(|s| s.set_create_attempted(entry.id, true))?;
                UploadTarget::New { parent, name }
            }
            (None, None) => return Ok(Uploaded::NeedsParent),
        };
        let sent = if stamp.size <= SMALL_FILE {
            self.send_small(&local, stamp, target).await?
        } else {
            self.send_resumable(&entry, &local, stamp, target).await?
        };
        let Some((item, local_md5)) = sent else {
            let now = self.eligible(&local)?;
            self.db(|s| s.observe(entry.id, now, now_ms()))?;
            return Ok(Uploaded::Changed);
        };
        if let Some(parent) = &parent {
            self.db(|s| s.record_placed(entry.id, &item.id, parent, name))?;
        }
        if item.md5_checksum.as_deref() != Some(local_md5.as_str()) {
            return Err(UploadError::Mismatch);
        }
        self.finish(&entry, &local, stamp, &local_md5, Uploaded::Done)
    }

    /// Records a verified upload, unless the file changed meanwhile.
    fn finish(&self, entry: &Entry, local: &Path, stamp: Stamp, md5: &str, outcome: Uploaded) -> Result<Uploaded, UploadError> {
        let now = now_ms();
        let after = self.eligible(local)?;
        if after != Some(stamp) {
            // Changed while it was read: what Drive got may be a mix. Upload
            // again once it settles (the mixed revision stays in history).
            self.db(|s| s.observe(entry.id, after, now))?;
            return Ok(Uploaded::Changed);
        }
        self.db(|s| {
            s.record_synced(entry.id, stamp, md5)?;
            if outcome == Uploaded::Done {
                s.add_activity(self.set, &entry.rel_path, now)?;
            }
            Ok(())
        })?;
        Ok(outcome)
    }

    /// The file's stamp if it is still a regular, local file inside the folder.
    fn eligible(&self, local: &Path) -> Result<Option<Stamp>, UploadError> {
        let meta = match fs::symlink_metadata(local) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if !meta.is_file() || is_online_only(meta.file_attributes()) {
            return Ok(None);
        }
        // A folder on the way may have been replaced by a link since the scan.
        if !fs::canonicalize(local)?.starts_with(&self.canonical_root) {
            return Ok(None);
        }
        Ok(Some(stamp_of(&meta)))
    }

    async fn send_small(&self, local: &Path, stamp: Stamp, target: UploadTarget<'_>) -> Result<Option<(RemoteItem, String)>, UploadError> {
        let content = tokio::fs::read(local).await?;
        if i64::try_from(content.len()).ok() != Some(stamp.size) {
            return Ok(None);
        }
        let md5 = hex(Md5::digest(&content).as_slice());
        let item = self.drive.upload_small(target, Bytes::from(content)).await?;
        Ok(Some((item, md5)))
    }

    async fn send_resumable(
        &self,
        entry: &Entry,
        local: &Path,
        stamp: Stamp,
        target: UploadTarget<'_>,
    ) -> Result<Option<(RemoteItem, String)>, UploadError> {
        let total = u64::try_from(stamp.size).unwrap_or(0);
        let mut offset = 0;
        let mut session = None;
        // Continue a session from an earlier attempt (or an earlier run).
        if let Some((uri, saved)) = self.db(|s| s.upload_session(entry.id))?
            && saved == stamp
        {
            match self.drive.upload_status(&uri, total).await {
                Ok(ChunkOutcome::Incomplete { committed }) => {
                    offset = committed;
                    session = Some(uri);
                }
                Ok(ChunkOutcome::Complete(item)) => {
                    self.db(|s| s.delete_upload_session(entry.id))?;
                    return Ok(Some((item, md5_of_file(local).await?)));
                }
                Err(DriveError::NotFound) => {} // expired: start over
                Err(error) => return Err(error.into()),
            }
        }
        let uri = match session {
            Some(uri) => uri,
            None => {
                let uri = self.drive.start_resumable(target, total).await?;
                self.db(|s| s.save_upload_session(entry.id, &uri, stamp, now_ms()))?;
                uri
            }
        };

        let mut file = tokio::fs::File::open(local).await?;
        let mut hasher = hash_prefix(&mut file, offset).await?;
        let mut failures = 0;
        loop {
            let length = CHUNK.min(total - offset);
            let mut chunk = vec![0; usize::try_from(length).unwrap_or(0)];
            if let Err(error) = file.read_exact(&mut chunk).await {
                return if error.kind() == io::ErrorKind::UnexpectedEof { Ok(None) } else { Err(error.into()) };
            }
            let chunk = Bytes::from(chunk);
            let outcome = match self.drive.upload_chunk(&uri, offset, chunk.clone(), total).await {
                Ok(outcome) => {
                    failures = 0;
                    outcome
                }
                Err(DriveError::NotFound) => {
                    self.db(|s| s.delete_upload_session(entry.id))?;
                    return Err(DriveError::NotFound.into());
                }
                Err(error @ (DriveError::Network(_) | DriveError::Unavailable)) => {
                    failures += 1;
                    if failures >= CHUNK_FAILURES {
                        return Err(error.into());
                    }
                    tokio::time::sleep(self.retry.delay(failures, None)).await;
                    self.drive.upload_status(&uri, total).await?
                }
                Err(error) => return Err(error.into()),
            };
            match outcome {
                ChunkOutcome::Complete(item) => {
                    hasher.update(&chunk);
                    self.db(|s| s.delete_upload_session(entry.id))?;
                    return Ok(Some((item, hex(hasher.finalize().as_slice()))));
                }
                ChunkOutcome::Incomplete { committed } if committed == offset + length => {
                    hasher.update(&chunk);
                    offset = committed;
                }
                ChunkOutcome::Incomplete { committed } => {
                    // Drive kept a different amount than sent: continue from there.
                    offset = committed.min(total);
                    hasher = hash_prefix(&mut file, offset).await?;
                }
            }
        }
    }

    /// The first item no record owns yet (Backpack's own orphan, if any).
    fn unclaimed(&self, candidates: Vec<RemoteItem>) -> Result<Option<RemoteItem>, StoreError> {
        for candidate in candidates {
            if !self.db(|s| s.drive_id_known(self.set, &candidate.id))? {
                return Ok(Some(candidate));
            }
        }
        Ok(None)
    }

    /// Drops the Drive link of a record (and, for a folder, of everything in
    /// it) so it is uploaded afresh. Drive itself is not touched.
    fn forget(&self, entry: &Entry) -> Result<(), StoreError> {
        self.db(|s| {
            let affected = match entry.kind {
                Kind::File => vec![entry.id],
                Kind::Dir => s.entries_within(self.set, &entry.rel_path)?.into_iter().filter(|e| e.present).map(|e| e.id).collect(),
            };
            s.in_transaction(|s| affected.iter().try_for_each(|id| s.forget_remote(*id)))
        })
    }
}

/// Hashes bytes `0..length` and leaves the file positioned at `length`.
async fn hash_prefix(file: &mut tokio::fs::File, length: u64) -> io::Result<Md5> {
    file.seek(SeekFrom::Start(0)).await?;
    let mut hasher = Md5::new();
    let mut remaining = length;
    let mut buffer = vec![0; 1024 * 1024];
    while remaining > 0 {
        let want = usize::try_from(remaining.min(buffer.len() as u64)).unwrap_or(buffer.len());
        file.read_exact(&mut buffer[..want]).await?;
        hasher.update(&buffer[..want]);
        remaining -= want as u64;
    }
    Ok(hasher)
}

async fn md5_of_file(path: &Path) -> io::Result<String> {
    let mut file = tokio::fs::File::open(path).await?;
    let length = file.metadata().await?.len();
    Ok(hex(hash_prefix(&mut file, length).await?.finalize().as_slice()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::FOLDER_MIME_TYPE;
    use crate::drive::fake::{FakeDrive, Revision, md5_hex};
    use crate::relpath::RelPath;
    use crate::scan;
    use crate::store::Store;

    struct Fixture {
        dir: tempfile::TempDir,
        store: SharedStore,
        set: i64,
        drive: FakeDrive,
        destination: DriveId,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open_in_memory().unwrap();
            let set = store.create_backup_set(dir.path()).unwrap().id;
            let drive = FakeDrive::default();
            let destination = drive.insert(&DriveId::my_drive(), "Docs", FOLDER_MIME_TYPE);
            Self { dir, store: SharedStore::new(store), set, drive, destination }
        }

        fn uploader(&self) -> Uploader<'_, FakeDrive> {
            Uploader {
                drive: &self.drive,
                store: &self.store,
                set: self.set,
                root: self.dir.path(),
                canonical_root: fs::canonicalize(self.dir.path()).unwrap(),
                destination: &self.destination,
                retry: RetryPolicy::immediate(3),
            }
        }

        fn write(&self, rel: &str, content: &[u8]) {
            let path = self.dir.path().join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }

        fn scan(&self) {
            let walk = scan::walk(self.dir.path(), None, None).unwrap();
            with_store(&self.store, |s| {
                scan::apply(s, self.set, self.dir.path(), None, walk, now_ms()).map_err(|e| match e {
                    scan::ScanError::Store(e) => e,
                    scan::ScanError::FolderNotFound => panic!("root missing"),
                })
            })
            .unwrap();
        }

        /// One full pass, the way the engine runs it.
        async fn sync(&self) -> Vec<Uploaded> {
            self.scan();
            let uploader = self.uploader();
            uploader.create_folders().await.unwrap();
            uploader.apply_moves().await.unwrap();
            let files = with_store(&self.store, |s| s.files_to_upload(self.set)).unwrap();
            let mut outcomes = Vec::new();
            for file in files {
                outcomes.push(uploader.upload_file(file.id).await.unwrap());
            }
            outcomes
        }

        fn entry(&self, rel: &str) -> Entry {
            with_store(&self.store, |s| s.present_entry(self.set, &RelPath::parse(rel).unwrap())).unwrap().unwrap()
        }

        fn drive_id(&self, rel: &str) -> DriveId {
            self.entry(rel).drive_id.unwrap()
        }

        fn ops(&self) -> usize {
            self.drive.log().len()
        }
    }

    #[tokio::test]
    async fn mirrors_files_and_folders_including_empty_ones() {
        let fx = Fixture::new();
        fx.write("a.txt", b"alpha");
        fx.write("Work/Reports/q4.txt", b"numbers");
        fs::create_dir(fx.dir.path().join("Empty")).unwrap();
        assert_eq!(fx.sync().await, vec![Uploaded::Done, Uploaded::Done]);

        let work = fx.drive.child(&fx.destination, "Work");
        let reports = fx.drive.child(&work.id, "Reports");
        let q4 = fx.drive.child(&reports.id, "q4.txt");
        assert_eq!(fx.drive.content(&q4.id), b"numbers");
        assert!(fx.drive.child(&fx.destination, "Empty").is_folder());
        assert_eq!(fx.entry("a.txt").synced_md5, Some(md5_hex(b"alpha")));
        assert_eq!(with_store(&fx.store, |s| s.recent_activity(fx.set)).unwrap().len(), 2);

        // Nothing changed: a second pass sends nothing.
        let before = fx.ops();
        assert!(fx.sync().await.is_empty());
        assert_eq!(fx.ops(), before);
    }

    #[tokio::test]
    async fn a_modified_file_becomes_a_new_revision_of_the_same_drive_file() {
        let fx = Fixture::new();
        fx.write("a.txt", b"one");
        fx.sync().await;
        let id = fx.drive_id("a.txt");
        fx.write("a.txt", b"two, longer");
        assert_eq!(fx.sync().await, vec![Uploaded::Done]);
        assert_eq!(fx.drive_id("a.txt"), id);
        let contents: Vec<Vec<u8>> = fx.drive.revisions(&id).into_iter().map(|r| r.content).collect();
        assert_eq!(contents, vec![b"one".to_vec(), b"two, longer".to_vec()]);
    }

    #[tokio::test]
    async fn a_rename_or_move_moves_the_drive_copy_without_uploading() {
        let fx = Fixture::new();
        fx.write("a.txt", b"alpha");
        fs::create_dir(fx.dir.path().join("Archive")).unwrap();
        fx.sync().await;
        let id = fx.drive_id("a.txt");
        fs::rename(fx.dir.path().join("a.txt"), fx.dir.path().join("Archive/b.txt")).unwrap();
        assert!(fx.sync().await.is_empty(), "no content upload for a move");
        let archive = fx.drive.child(&fx.destination, "Archive");
        assert_eq!(fx.drive.child(&archive.id, "b.txt").id, id);
        assert_eq!(fx.drive.revisions(&id).len(), 1);
    }

    #[tokio::test]
    async fn a_drive_edit_is_kept_forever_before_the_local_version_replaces_it() {
        let fx = Fixture::new();
        fx.write("a.txt", b"local v1");
        fx.sync().await;
        let id = fx.drive_id("a.txt");
        fx.drive.edit_in_drive(&id, b"edited in Drive");

        // Unchanged locally: the Drive edit is left alone, and never comes down.
        assert!(fx.sync().await.is_empty());
        assert_eq!(fx.drive.content(&id), b"edited in Drive");
        assert_eq!(fs::read(fx.dir.path().join("a.txt")).unwrap(), b"local v1");

        fx.write("a.txt", b"local v2, changed");
        assert_eq!(fx.sync().await, vec![Uploaded::Done]);
        assert_eq!(
            fx.drive.revisions(&id),
            vec![
                Revision { content: b"local v1".to_vec(), keep_forever: false },
                Revision { content: b"edited in Drive".to_vec(), keep_forever: true },
                Revision { content: b"local v2, changed".to_vec(), keep_forever: false },
            ]
        );
    }

    #[tokio::test]
    async fn a_copy_deleted_or_trashed_in_drive_is_uploaded_again_as_a_new_file() {
        let fx = Fixture::new();
        fx.write("deleted.txt", b"d");
        fx.write("trashed.txt", b"t");
        fx.sync().await;
        let (deleted, trashed) = (fx.drive_id("deleted.txt"), fx.drive_id("trashed.txt"));
        fx.drive.delete_forever(&deleted);
        fx.drive.trash(&trashed);

        fx.uploader().find_removed_in_drive().await.unwrap();
        assert_eq!(fx.sync().await, vec![Uploaded::Done, Uploaded::Done]);
        assert_ne!(fx.drive_id("deleted.txt"), deleted);
        assert_ne!(fx.drive_id("trashed.txt"), trashed);
        // The trashed copy is untouched: still in the trash, same content.
        assert!(fx.drive.item(&trashed).trashed);
        assert_eq!(fx.drive.revisions(&trashed).len(), 1);
    }

    #[tokio::test]
    async fn a_folder_trashed_in_drive_is_rebuilt_with_its_contents() {
        let fx = Fixture::new();
        fx.write("Photos/1.jpg", b"jpg");
        fx.sync().await;
        let old_folder = fx.drive_id("Photos");
        fx.drive.trash(&old_folder);
        fx.uploader().find_removed_in_drive().await.unwrap();
        assert_eq!(fx.sync().await, vec![Uploaded::Done]);
        let photos = fx.drive.child(&fx.destination, "Photos");
        assert_ne!(photos.id, old_folder);
        assert_eq!(fx.drive.content(&fx.drive.child(&photos.id, "1.jpg").id), b"jpg");
    }

    #[tokio::test]
    async fn a_local_delete_changes_nothing_in_drive() {
        let fx = Fixture::new();
        fx.write("a.txt", b"alpha");
        fx.write("Sub/b.txt", b"beta");
        fx.sync().await;
        let (count, ops) = (fx.drive.len(), fx.ops());
        fs::remove_file(fx.dir.path().join("a.txt")).unwrap();
        fs::remove_dir_all(fx.dir.path().join("Sub")).unwrap();
        assert!(fx.sync().await.is_empty());
        fx.uploader().find_removed_in_drive().await.unwrap();
        assert_eq!((fx.drive.len(), fx.ops()), (count, ops));
        assert!(fx.drive.children_of(&fx.destination).iter().all(|item| !item.trashed));
    }

    #[tokio::test]
    async fn a_file_recreated_at_the_same_path_reuses_its_drive_copy() {
        let fx = Fixture::new();
        fx.write("a.txt", b"original");
        fx.sync().await;
        let id = fx.drive_id("a.txt");

        fs::remove_file(fx.dir.path().join("a.txt")).unwrap();
        fx.sync().await;
        fx.write("a.txt", b"original");
        assert_eq!(fx.sync().await, vec![Uploaded::AlreadyInDrive], "identical: not uploaded again");
        assert_eq!(fx.drive.revisions(&id).len(), 1);

        fs::remove_file(fx.dir.path().join("a.txt")).unwrap();
        fx.sync().await;
        fx.write("a.txt", b"a different file");
        assert_eq!(fx.sync().await, vec![Uploaded::Done]);
        assert_eq!(fx.drive_id("a.txt"), id, "a normal new version of the same Drive file");
        assert_eq!(fx.drive.revisions(&id).len(), 2);
    }

    #[tokio::test]
    async fn an_upload_whose_answer_was_lost_is_adopted_not_duplicated() {
        let fx = Fixture::new();
        fx.write("a.txt", b"alpha");
        fx.scan();
        let entry = fx.entry("a.txt");
        with_store(&fx.store, |s| s.set_create_attempted(entry.id, true)).unwrap();
        fx.drive.insert_file(&fx.destination, "a.txt", b"alpha");

        assert_eq!(fx.sync().await, vec![Uploaded::AlreadyInDrive]);
        assert_eq!(fx.drive.children_of(&fx.destination).len(), 1);
    }

    #[tokio::test]
    async fn a_file_that_changed_since_the_scan_waits() {
        let fx = Fixture::new();
        fx.write("a.txt", b"one");
        fx.scan();
        fx.write("a.txt", b"one two");
        let id = fx.entry("a.txt").id;
        fx.uploader().create_folders().await.unwrap();
        assert_eq!(fx.uploader().upload_file(id).await.unwrap(), Uploaded::Changed);
        assert_eq!(fx.entry("a.txt").local.unwrap().size, 7);
        assert_eq!(fx.drive.children_of(&fx.destination).len(), 0);
    }

    #[tokio::test]
    async fn continuing_an_existing_destination_reuses_identical_copies_only() {
        let fx = Fixture::new();
        // Left in Drive by an earlier backup whose local records were lost.
        let sub = fx.drive.insert(&fx.destination, "Sub", FOLDER_MIME_TYPE);
        let same = fx.drive.insert_file(&sub, "same.txt", b"identical");
        let other = fx.drive.insert_file(&fx.destination, "edited.txt", b"older content");
        fx.write("Sub/same.txt", b"identical");
        fx.write("edited.txt", b"newer local content");
        fx.write("new.txt", b"new");

        fx.scan();
        fx.uploader().match_existing().await.unwrap();
        assert_eq!(fx.sync().await, vec![Uploaded::Done, Uploaded::Done]);
        assert_eq!(fx.drive_id("Sub"), sub);
        assert_eq!(fx.drive_id("Sub/same.txt"), same);
        assert_eq!(fx.drive.revisions(&same).len(), 1, "identical: not uploaded again");
        // A different file of the same name is kept as it was; the local one goes beside it.
        assert_eq!(fx.drive.revisions(&other).len(), 1);
        assert_eq!(fx.drive.content(&other), b"older content");
        assert_ne!(fx.drive_id("edited.txt"), other);
        assert_eq!(fx.drive.children_of(&fx.destination).iter().filter(|i| i.name == "edited.txt").count(), 2);
    }

    #[tokio::test]
    async fn large_files_resume_where_drive_stopped() {
        let fx = Fixture::new();
        let content: Vec<u8> = (0..(CHUNK as usize + 1_500_000)).map(|n| (n % 251) as u8).collect();
        fx.write("big.bin", &content);
        fx.scan();
        let entry = fx.entry("big.bin");

        // An earlier run sent the first chunk, then the app stopped.
        let session = fx.drive.start_resumable(UploadTarget::New { parent: &fx.destination, name: "big.bin" }, content.len() as u64).await.unwrap();
        fx.drive.upload_chunk(&session, 0, Bytes::copy_from_slice(&content[..CHUNK as usize]), content.len() as u64).await.unwrap();
        with_store(&fx.store, |s| s.save_upload_session(entry.id, &session, entry.local.unwrap(), 0)).unwrap();

        // And the network fails once on the way.
        fx.drive.fail_next_uploads(1);
        assert_eq!(fx.uploader().upload_file(entry.id).await.unwrap(), Uploaded::Done);
        let uploaded = fx.drive.child(&fx.destination, "big.bin");
        assert_eq!(fx.drive.content(&uploaded.id), content);
        assert_eq!(fx.entry("big.bin").synced_md5, Some(md5_hex(&content)));
        assert_eq!(with_store(&fx.store, |s| s.upload_session(entry.id)).unwrap(), None);
    }

    #[tokio::test]
    async fn never_reads_through_a_link_swapped_in_after_the_scan() {
        let fx = Fixture::new();
        fx.write("Sub/secret.txt", b"inside");
        fx.scan();
        let id = fx.entry("Sub/secret.txt").id;

        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret.txt"), b"inside").unwrap();
        fs::remove_dir_all(fx.dir.path().join("Sub")).unwrap();
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(fx.dir.path().join("Sub"))
            .arg(outside.path())
            .output()
            .unwrap()
            .status;
        assert!(status.success());

        fx.uploader().create_folders().await.unwrap();
        assert_eq!(fx.uploader().upload_file(id).await.unwrap(), Uploaded::NotEligible);
        let sub = fx.drive.child(&fx.destination, "Sub");
        assert!(fx.drive.children_of(&sub.id).is_empty());
    }
}

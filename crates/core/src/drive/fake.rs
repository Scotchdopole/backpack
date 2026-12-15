//! An in-memory Google Drive for tests. Behaves like the real API as far as
//! Backpack relies on it: IDs, parents, trash, `drive.file` visibility,
//! revisions, resumable sessions, MD5 checksums.

use std::collections::HashMap;
use std::sync::Mutex;

use bytes::Bytes;
use md5::{Digest, Md5};

use super::{ChunkOutcome, DriveApi, DriveError, DriveId, FOLDER_MIME_TYPE, Page, RemoteItem, UploadTarget};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Revision {
    pub content: Vec<u8>,
    pub keep_forever: bool,
}

struct Session {
    target: Target,
    total: u64,
    received: Vec<u8>,
}

enum Target {
    New { parent: DriveId, name: String },
    Existing(DriveId),
}

#[derive(Default)]
struct State {
    /// Items in creation order (the API's `orderBy=createdTime`).
    items: Vec<RemoteItem>,
    revisions: HashMap<DriveId, Vec<Revision>>,
    sessions: HashMap<String, Session>,
    next_id: u32,
    /// Fail this many upload requests (content or chunk) with `Unavailable`…
    failing_uploads: u32,
    /// …after letting this many through.
    passing_uploads: u32,
    /// Every chunk Drive accepted: session and offset.
    chunks: Vec<(String, u64)>,
    /// Every operation, in order, for assertions ("create a.txt", "update id3"…).
    log: Vec<String>,
}

#[derive(Default)]
pub(crate) struct FakeDrive {
    state: Mutex<State>,
}

pub(crate) fn md5_hex(content: &[u8]) -> String {
    Md5::digest(content).iter().map(|b| format!("{b:02x}")).collect()
}

impl State {
    fn add(&mut self, parent: &DriveId, name: &str, mime_type: &str, content: Option<&[u8]>) -> DriveId {
        self.next_id += 1;
        let id = DriveId::new(format!("id{}", self.next_id));
        self.items.push(RemoteItem {
            id: id.clone(),
            name: name.into(),
            mime_type: mime_type.into(),
            trashed: false,
            parents: vec![parent.clone()],
            md5_checksum: content.map(md5_hex),
        });
        if let Some(content) = content {
            self.revisions.insert(id.clone(), vec![Revision { content: content.to_vec(), keep_forever: false }]);
        }
        id
    }

    fn item(&mut self, id: &DriveId) -> Result<&mut RemoteItem, DriveError> {
        self.items.iter_mut().find(|item| &item.id == id).ok_or(DriveError::NotFound)
    }

    fn write(&mut self, target: &Target, content: &[u8]) -> Result<RemoteItem, DriveError> {
        let id = match target {
            Target::New { parent, name } => {
                self.log.push(format!("create {name}"));
                self.add(parent, name, "application/octet-stream", Some(content))
            }
            Target::Existing(id) => {
                self.log.push(format!("update {id}"));
                let item = self.item(id)?;
                item.md5_checksum = Some(md5_hex(content));
                self.revisions.entry(id.clone()).or_default().push(Revision { content: content.to_vec(), keep_forever: false });
                id.clone()
            }
        };
        Ok(self.item(&id)?.clone())
    }

    fn take_failure(&mut self) -> Result<(), DriveError> {
        if self.failing_uploads > 0 {
            if self.passing_uploads > 0 {
                self.passing_uploads -= 1;
                return Ok(());
            }
            self.failing_uploads -= 1;
            return Err(DriveError::Unavailable);
        }
        Ok(())
    }
}

impl Target {
    fn from(target: UploadTarget<'_>) -> Self {
        match target {
            UploadTarget::New { parent, name } => Target::New { parent: parent.clone(), name: name.into() },
            UploadTarget::Existing(id) => Target::Existing(id.clone()),
        }
    }
}

impl FakeDrive {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Adds an item as if Backpack had created it earlier.
    pub fn insert(&self, parent: &DriveId, name: &str, mime_type: &str) -> DriveId {
        self.state().add(parent, name, mime_type, None)
    }

    /// Adds a file with content as if Backpack had uploaded it earlier.
    pub fn insert_file(&self, parent: &DriveId, name: &str, content: &[u8]) -> DriveId {
        self.state().add(parent, name, "application/octet-stream", Some(content))
    }

    /// What the user does in the Drive web UI.
    pub fn trash(&self, id: &DriveId) {
        self.state().item(id).expect("no such item").trashed = true;
    }

    /// What the user does in the Drive web UI ("Delete forever").
    pub fn delete_forever(&self, id: &DriveId) {
        self.state().items.retain(|item| &item.id != id);
    }

    /// The user edits the file in Drive (or an app does, through Drive).
    pub fn edit_in_drive(&self, id: &DriveId, content: &[u8]) {
        let mut state = self.state();
        state.item(id).expect("no such item").md5_checksum = Some(md5_hex(content));
        state.revisions.entry(id.clone()).or_default().push(Revision { content: content.to_vec(), keep_forever: false });
    }

    pub fn fail_next_uploads(&self, count: u32) {
        self.fail_uploads_after(0, count);
    }

    /// Lets `passing` upload requests through, then fails `count`: an upload cut off midway.
    pub fn fail_uploads_after(&self, passing: u32, count: u32) {
        let mut state = self.state();
        state.passing_uploads = passing;
        state.failing_uploads = count;
    }

    pub fn chunks(&self) -> Vec<(String, u64)> {
        self.state().chunks.clone()
    }

    /// Every item with its revisions, to compare before and after.
    pub fn everything(&self) -> Vec<(RemoteItem, Vec<Revision>)> {
        let state = self.state();
        state.items.iter().map(|item| (item.clone(), state.revisions.get(&item.id).cloned().unwrap_or_default())).collect()
    }

    pub fn children_of(&self, parent: &DriveId) -> Vec<RemoteItem> {
        let state = self.state();
        state.items.iter().filter(|i| i.parents.contains(parent) && !i.trashed).cloned().collect()
    }

    /// The child called `name` (panics unless exactly one).
    pub fn child(&self, parent: &DriveId, name: &str) -> RemoteItem {
        let mut matches: Vec<_> = self.children_of(parent).into_iter().filter(|i| i.name == name).collect();
        assert_eq!(matches.len(), 1, "expected one {name:?} in {parent}");
        matches.remove(0)
    }

    pub fn revisions(&self, id: &DriveId) -> Vec<Revision> {
        self.state().revisions.get(id).cloned().unwrap_or_default()
    }

    pub fn content(&self, id: &DriveId) -> Vec<u8> {
        self.revisions(id).last().map(|r| r.content.clone()).unwrap_or_default()
    }

    pub fn item(&self, id: &DriveId) -> RemoteItem {
        self.state().item(id).expect("no such item").clone()
    }

    pub fn len(&self) -> usize {
        self.state().items.len()
    }

    pub fn log(&self) -> Vec<String> {
        self.state().log.clone()
    }
}

impl DriveApi for FakeDrive {
    async fn account_email(&self) -> Result<String, DriveError> {
        Ok("you@gmail.com".into())
    }

    async fn get(&self, id: &DriveId) -> Result<RemoteItem, DriveError> {
        Ok(self.state().item(id)?.clone())
    }

    async fn list_children(&self, parent: &DriveId, page_token: Option<&str>, page_size: u32) -> Result<Page, DriveError> {
        let all = self.children_of(parent);
        let start: usize = page_token.map_or(0, |t| t.parse().unwrap());
        let end = (start + page_size as usize).min(all.len());
        Ok(Page { items: all[start..end].to_vec(), next: (end < all.len()).then(|| end.to_string()) })
    }

    async fn find_folders(&self, parent: &DriveId, name: &str) -> Result<Vec<RemoteItem>, DriveError> {
        Ok(self.children_of(parent).into_iter().filter(|i| i.is_folder() && i.name == name).collect())
    }

    async fn create_folder(&self, parent: &DriveId, name: &str) -> Result<RemoteItem, DriveError> {
        let mut state = self.state();
        state.log.push(format!("mkdir {name}"));
        let id = state.add(parent, name, FOLDER_MIME_TYPE, None);
        Ok(state.item(&id)?.clone())
    }

    async fn find_files(&self, parent: &DriveId, name: &str) -> Result<Vec<RemoteItem>, DriveError> {
        Ok(self.children_of(parent).into_iter().filter(|i| !i.is_folder() && i.name == name).collect())
    }

    async fn upload_small(&self, target: UploadTarget<'_>, content: Bytes) -> Result<RemoteItem, DriveError> {
        let mut state = self.state();
        state.take_failure()?;
        state.write(&Target::from(target), &content)
    }

    async fn start_resumable(&self, target: UploadTarget<'_>, size: u64) -> Result<String, DriveError> {
        let mut state = self.state();
        if let UploadTarget::Existing(id) = target {
            state.item(id)?;
        }
        let uri = format!("session{}", state.sessions.len() + 1);
        state.sessions.insert(uri.clone(), Session { target: Target::from(target), total: size, received: Vec::new() });
        Ok(uri)
    }

    async fn upload_chunk(&self, session: &str, offset: u64, chunk: Bytes, total: u64) -> Result<ChunkOutcome, DriveError> {
        let mut state = self.state();
        state.take_failure()?;
        let open = state.sessions.get_mut(session).ok_or(DriveError::NotFound)?;
        assert_eq!(open.total, total, "total changed within a session");
        assert_eq!(open.received.len() as u64, offset, "chunk does not continue where Drive stopped");
        open.received.extend_from_slice(&chunk);
        let committed = open.received.len() as u64;
        state.chunks.push((session.to_owned(), offset));
        if committed < total {
            return Ok(ChunkOutcome::Incomplete { committed });
        }
        let Session { target, received, .. } = state.sessions.remove(session).expect("present");
        state.write(&target, &received).map(ChunkOutcome::Complete)
    }

    async fn upload_status(&self, session: &str, _total: u64) -> Result<ChunkOutcome, DriveError> {
        let state = self.state();
        let open = state.sessions.get(session).ok_or(DriveError::NotFound)?;
        Ok(ChunkOutcome::Incomplete { committed: open.received.len() as u64 })
    }

    async fn move_item(&self, id: &DriveId, from: &DriveId, to: &DriveId, name: &str) -> Result<RemoteItem, DriveError> {
        let mut state = self.state();
        state.log.push(format!("move {id} {name}"));
        let item = state.item(id)?;
        item.name = name.into();
        if let Some(parent) = item.parents.iter_mut().find(|p| *p == from) {
            *parent = to.clone();
        }
        Ok(item.clone())
    }

    async fn keep_head_revision(&self, id: &DriveId) -> Result<(), DriveError> {
        let mut state = self.state();
        state.log.push(format!("keep {id}"));
        if let Some(head) = state.revisions.get_mut(id).and_then(|r| r.last_mut()) {
            head.keep_forever = true;
        }
        Ok(())
    }
}

//! An in-memory Google Drive for tests. Behaves like the real API as far as
//! Backpack relies on it: IDs, parents, trash, `drive.file` visibility.

use std::sync::Mutex;

use super::{DriveApi, DriveError, DriveId, FOLDER_MIME_TYPE, Page, RemoteItem};

#[derive(Default)]
pub(crate) struct FakeDrive {
    /// Items in creation order (the API's `orderBy=createdTime`).
    items: Mutex<Vec<RemoteItem>>,
    next_id: Mutex<u32>,
}

impl FakeDrive {
    /// Adds an item as if Backpack had created it earlier.
    pub fn insert(&self, parent: &DriveId, name: &str, mime_type: &str) -> DriveId {
        let id = {
            let mut next = self.next_id.lock().unwrap();
            *next += 1;
            DriveId::new(format!("id{next}"))
        };
        self.items.lock().unwrap().push(RemoteItem {
            id: id.clone(),
            name: name.into(),
            mime_type: mime_type.into(),
            trashed: false,
            parents: vec![parent.clone()],
            md5_checksum: None,
        });
        id
    }

    /// What the user does in the Drive web UI.
    pub fn trash(&self, id: &DriveId) {
        self.with_item(id, |item| item.trashed = true);
    }

    /// What the user does in the Drive web UI ("Delete forever").
    pub fn delete_forever(&self, id: &DriveId) {
        self.items.lock().unwrap().retain(|item| &item.id != id);
    }

    pub fn children_of(&self, parent: &DriveId) -> Vec<RemoteItem> {
        let items = self.items.lock().unwrap();
        items.iter().filter(|i| i.parents.contains(parent) && !i.trashed).cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.items.lock().unwrap().len()
    }

    fn with_item(&self, id: &DriveId, change: impl FnOnce(&mut RemoteItem)) {
        let mut items = self.items.lock().unwrap();
        change(items.iter_mut().find(|item| &item.id == id).expect("no such item"));
    }
}

impl DriveApi for FakeDrive {
    async fn account_email(&self) -> Result<String, DriveError> {
        Ok("you@gmail.com".into())
    }

    async fn get(&self, id: &DriveId) -> Result<RemoteItem, DriveError> {
        let items = self.items.lock().unwrap();
        items.iter().find(|item| &item.id == id).cloned().ok_or(DriveError::NotFound)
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
        let id = self.insert(parent, name, FOLDER_MIME_TYPE);
        self.get(&id).await
    }
}

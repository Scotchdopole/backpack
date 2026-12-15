//! Where in Drive the backup goes: `My Drive / Backpack / <local folder name>`.
//!
//! The destination is remembered by Drive ID, so the user may rename or move
//! it in Drive. Nothing here ever removes or replaces anything remote: when a
//! destination already holds files, the user decides (see `Resolution`).

use std::path::{Component, Path, Prefix};

use crate::drive::{DriveApi, DriveError, DriveId, RemoteItem};

/// The parent folder Backpack creates at the top of My Drive.
pub const ROOT_FOLDER_NAME: &str = "Backpack";

const LISTING_PAGE: u32 = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Destination {
    pub folder: DriveId,
    /// How to show it, e.g. `Backpack › Documents`.
    pub display_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// Empty or already Backpack's: back up into it.
    Ready(Destination),
    /// Found from an earlier backup, with files in it. The user chooses:
    /// continue it, or start a new one beside it. Never decided silently.
    HasFiles(Destination),
    /// The remembered destination is in Drive's trash.
    Trashed,
    /// The remembered destination is gone (deleted forever, or no longer
    /// visible to Backpack).
    Missing,
}

/// Checks a destination Backpack already knows by ID.
pub async fn resolve_known(drive: &impl DriveApi, folder: &DriveId) -> Result<Resolution, DriveError> {
    match drive.get(folder).await {
        Ok(item) if item.trashed => Ok(Resolution::Trashed),
        Ok(item) => Ok(Resolution::Ready(Destination { display_path: display_path(drive, &item).await, folder: item.id })),
        Err(DriveError::NotFound) => Ok(Resolution::Missing),
        Err(error) => Err(error),
    }
}

/// Finds or creates the destination for a folder named `name` when Backpack
/// has no record of one (first setup, or local records lost).
pub async fn resolve_by_name(drive: &impl DriveApi, name: &str) -> Result<Resolution, DriveError> {
    let root = find_or_create_root(drive).await?;
    let Some(existing) = drive.find_folders(&root, name).await?.into_iter().next() else {
        let created = drive.create_folder(&root, name).await?;
        return Ok(Resolution::Ready(destination_in_root(created)));
    };
    let has_files = !drive.list_children(&existing.id, None, 1).await?.items.is_empty();
    let destination = destination_in_root(existing);
    Ok(if has_files { Resolution::HasFiles(destination) } else { Resolution::Ready(destination) })
}

/// Creates a new, empty destination beside any existing ones:
/// `Documents`, then `Documents (2)`, `Documents (3)`, …
pub async fn create_fresh(drive: &impl DriveApi, name: &str) -> Result<Destination, DriveError> {
    let root = find_or_create_root(drive).await?;
    let mut taken = Vec::new();
    let mut page_token = None;
    loop {
        let page = drive.list_children(&root, page_token.as_deref(), LISTING_PAGE).await?;
        taken.extend(page.items.into_iter().map(|item| item.name));
        match page.next {
            Some(next) => page_token = Some(next),
            None => break,
        }
    }
    let candidate = std::iter::once(name.to_owned())
        .chain((2..).map(|n| format!("{name} ({n})")))
        .find(|candidate| !taken.contains(candidate))
        .expect("an unbounded sequence always has a free name");
    let created = drive.create_folder(&root, &candidate).await?;
    Ok(destination_in_root(created))
}

/// The name a local folder gets in Drive. A whole drive (`D:\`) becomes `D drive`.
pub fn name_for(local_root: &Path) -> String {
    if let Some(name) = local_root.file_name() {
        return name.to_string_lossy().into_owned();
    }
    match local_root.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => format!("{} drive", char::from(letter)),
            _ => "Network folder".into(),
        },
        _ => "Folder".into(),
    }
}

/// The Drive name for a newly added folder, unique among Backpack's folders
/// (`taken`, compared without case): its own name, then with its drive letter
/// (`Photos (D)`), then with its parent's name (`Photos (Home)`), then numbered.
pub fn unique_name(local_root: &Path, taken: &[String]) -> String {
    let base = name_for(local_root);
    let free = |candidate: &String| !taken.iter().any(|name| name.to_lowercase() == candidate.to_lowercase());
    let letter = match local_root.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => Some(char::from(letter).to_string()),
            _ => None,
        },
        _ => None,
    };
    let parent = local_root.parent().and_then(Path::file_name).map(|name| name.to_string_lossy().into_owned());
    std::iter::once(base.clone())
        .chain(letter.into_iter().chain(parent).map(|tag| format!("{base} ({tag})")))
        .chain((2..).map(|n| format!("{base} ({n})")))
        .find(free)
        .unwrap_or(base)
}

/// The oldest non-trashed `Backpack` folder at the top of My Drive, or a new one.
async fn find_or_create_root(drive: &impl DriveApi) -> Result<DriveId, DriveError> {
    let my_drive = DriveId::my_drive();
    match drive.find_folders(&my_drive, ROOT_FOLDER_NAME).await?.into_iter().next() {
        Some(root) => Ok(root.id),
        None => Ok(drive.create_folder(&my_drive, ROOT_FOLDER_NAME).await?.id),
    }
}

fn destination_in_root(item: RemoteItem) -> Destination {
    Destination { display_path: format!("{ROOT_FOLDER_NAME} › {}", item.name), folder: item.id }
}

/// `Parent › Name` when the parent is visible to Backpack, else just `Name`
/// (e.g. after the user moved the folder into one of their own).
async fn display_path(drive: &impl DriveApi, item: &RemoteItem) -> String {
    if let Some(parent_id) = item.parents.first()
        && let Ok(parent) = drive.get(parent_id).await
        && parent.is_folder()
        && !parent.trashed
    {
        return format!("{} › {}", parent.name, item.name);
    }
    item.name.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::FOLDER_MIME_TYPE;
    use crate::drive::fake::FakeDrive;

    fn ready(resolution: Resolution) -> Destination {
        match resolution {
            Resolution::Ready(destination) => destination,
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn first_setup_creates_backpack_and_the_folder() {
        let drive = FakeDrive::default();
        let destination = ready(resolve_by_name(&drive, "Documents").await.unwrap());
        assert_eq!(destination.display_path, "Backpack › Documents");

        let roots = drive.children_of(&DriveId::my_drive());
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0].name, "Backpack");
        assert_eq!(drive.children_of(&roots[0].id)[0].id, destination.folder);
    }

    #[tokio::test]
    async fn an_empty_earlier_destination_is_reused_without_duplicates() {
        let drive = FakeDrive::default();
        let first = ready(resolve_by_name(&drive, "Documents").await.unwrap());
        let second = ready(resolve_by_name(&drive, "Documents").await.unwrap());
        assert_eq!(first, second);
        assert_eq!(drive.len(), 2);
    }

    #[tokio::test]
    async fn a_destination_with_files_is_left_to_the_user() {
        let drive = FakeDrive::default();
        let destination = ready(resolve_by_name(&drive, "Documents").await.unwrap());
        drive.insert(&destination.folder, "report.docx", "application/octet-stream");

        assert_eq!(resolve_by_name(&drive, "Documents").await.unwrap(), Resolution::HasFiles(destination));
        // Deciding nothing changed nothing.
        assert_eq!(drive.len(), 3);
    }

    #[tokio::test]
    async fn a_fresh_destination_never_reuses_a_name() {
        let drive = FakeDrive::default();
        resolve_by_name(&drive, "Documents").await.unwrap();
        assert_eq!(create_fresh(&drive, "Documents").await.unwrap().display_path, "Backpack › Documents (2)");
        assert_eq!(create_fresh(&drive, "Documents").await.unwrap().display_path, "Backpack › Documents (3)");
        assert_eq!(create_fresh(&drive, "Photos").await.unwrap().display_path, "Backpack › Photos");
    }

    #[tokio::test]
    async fn a_trashed_backpack_folder_is_not_reused() {
        let drive = FakeDrive::default();
        let old_root = drive.insert(&DriveId::my_drive(), "Backpack", FOLDER_MIME_TYPE);
        drive.trash(&old_root);
        let destination = ready(resolve_by_name(&drive, "Documents").await.unwrap());
        let new_root = drive.get(&destination.folder).await.unwrap().parents[0].clone();
        assert_ne!(new_root, old_root);
    }

    #[tokio::test]
    async fn a_known_destination_is_followed_by_id() {
        let drive = FakeDrive::default();
        let destination = ready(resolve_by_name(&drive, "Documents").await.unwrap());
        assert_eq!(ready(resolve_known(&drive, &destination.folder).await.unwrap()), destination);
    }

    #[tokio::test]
    async fn a_known_destination_in_the_trash_or_gone_is_reported() {
        let drive = FakeDrive::default();
        let destination = ready(resolve_by_name(&drive, "Documents").await.unwrap());
        drive.trash(&destination.folder);
        assert_eq!(resolve_known(&drive, &destination.folder).await.unwrap(), Resolution::Trashed);
        drive.delete_forever(&destination.folder);
        assert_eq!(resolve_known(&drive, &destination.folder).await.unwrap(), Resolution::Missing);
    }

    #[test]
    fn names_local_folders_and_whole_drives() {
        assert_eq!(name_for(Path::new(r"D:\Users\jiri\Documents")), "Documents");
        assert_eq!(name_for(Path::new(r"D:\")), "D drive");
        assert_eq!(name_for(Path::new(r"\\?\E:\")), "E drive");
    }

    #[test]
    fn a_name_already_used_gets_the_drive_letter_then_the_parent_then_a_number() {
        let taken = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        assert_eq!(unique_name(Path::new(r"D:\Photos"), &taken(&["Documents"])), "Photos");
        assert_eq!(unique_name(Path::new(r"D:\Photos"), &taken(&["photos"])), "Photos (D)");
        assert_eq!(unique_name(Path::new(r"C:\Home\Photos"), &taken(&["Photos", "Photos (C)"])), "Photos (Home)");
        assert_eq!(unique_name(Path::new(r"C:\Home\Photos"), &taken(&["Photos", "Photos (C)", "Photos (Home)"])), "Photos (2)");
    }
}

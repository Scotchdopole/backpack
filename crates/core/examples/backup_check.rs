//! Developer check of the backup engine against a real Google account
//! (Phase 4). Not part of the app.
//!
//! ```powershell
//! cargo run -p backpack-core --example backup_check
//! ```
//!
//! Uses the saved sign-in (run `connect_google` first). Creates a throwaway
//! local folder under %TEMP%, backs it up to a new `Backpack › Engine test`
//! folder in Drive, then modifies, renames and deletes files locally and
//! shows what Drive holds. It never deletes anything in Drive; remove the
//! test folder from Drive yourself when done.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use backpack_core::auth::{AuthEndpoints, CredentialManager, GoogleSession, OAuthClient};
use backpack_core::destination;
use backpack_core::drive::{DriveApi, DriveId, HttpDrive};
use backpack_core::engine::{self, Backup, Timing};
use backpack_core::network::WindowsNetwork;
use backpack_core::status::BackupState;
use backpack_core::store::{SharedStore, Store};

#[tokio::main]
async fn main() {
    if let Err(message) = run().await {
        eprintln!("error: {message}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), String> {
    let data_dir = backpack_core::data_dir().ok_or("APPDATA is not set")?;
    let client = OAuthClient::load(&data_dir.join("google-client.json")).map_err(|e| e.to_string())?;
    let http = backpack_core::http_client().map_err(|e| e.to_string())?;
    let session = GoogleSession::new(http.clone(), client, AuthEndpoints::default(), CredentialManager::open().map_err(|e| e.to_string())?);
    if !session.is_signed_in().map_err(|e| e.to_string())? {
        return Err("not signed in: run the connect_google example first".into());
    }
    let drive = Arc::new(HttpDrive::new(http, session));
    println!("Account: {}", drive.account_email().await.map_err(|e| e.to_string())?);

    // A throwaway local folder.
    let work = std::env::temp_dir().join(format!("backpack-engine-check-{}", backpack_core::now_ms()));
    let root = work.join("Engine test");
    write(&root, "a.txt", b"first version");
    write(&root, "Notes/b.md", b"# notes");
    write(&root, "Notes/Deep/c.txt", b"deep file");
    let big: Vec<u8> = (0..12_000_000u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    write(&root, "big.bin", &big);
    std::fs::create_dir_all(root.join("Empty")).map_err(|e| e.to_string())?;
    write(&root, "~$lock.docx", b"excluded");
    println!("Local test folder: {}", root.display());

    let destination = destination::create_fresh(&*drive, "Engine test").await.map_err(|e| e.to_string())?;
    println!("Destination: {} (ID {})", destination.display_path, destination.folder);

    let store = Store::open(&work.join("backpack.sqlite")).map_err(|e| e.to_string())?;
    let set = store.create_backup_set(&root).map_err(|e| e.to_string())?.id;
    let store = Arc::new(SharedStore::new(store));
    let backup = Backup { set, root: root.clone(), destination: destination.clone(), skip: None };
    let handle = engine::start(drive.clone(), store.clone(), backup, WindowsNetwork, Timing::default(), false, Default::default());

    println!("\n1. Initial backup");
    wait_up_to_date(&handle).await?;
    let a_id = drive_id(&store, set, "a.txt")?;

    println!("\n2. Modify a.txt, rename Notes/b.md → Notes/renamed.md, delete Notes/Deep/c.txt");
    write(&root, "a.txt", b"second version, changed locally");
    std::fs::rename(root.join("Notes/b.md"), root.join("Notes/renamed.md")).map_err(|e| e.to_string())?;
    std::fs::remove_file(root.join("Notes/Deep/c.txt")).map_err(|e| e.to_string())?;
    tokio::time::sleep(Duration::from_secs(6)).await;
    wait_up_to_date(&handle).await?;
    handle.shutdown().await;

    println!("\n3. What Drive holds now");
    print_tree(&*drive, &destination.folder, 1).await?;

    let a_after = drive_id(&store, set, "a.txt")?;
    println!("\na.txt kept its Drive ID (new revision, not a new file): {}", a_id == a_after);
    println!("Local test folder left at {} — delete it when done.", work.display());
    Ok(())
}

fn write(root: &Path, rel: &str, content: &[u8]) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().expect("has a parent")).expect("create folder");
    std::fs::write(path, content).expect("write file");
}

fn drive_id(store: &SharedStore, set: i64, rel: &str) -> Result<Option<DriveId>, String> {
    let path = backpack_core::relpath::RelPath::parse(rel).ok_or("bad path")?;
    backpack_core::store::with_store(store, |s| s.present_entry(set, &path))
        .map(|entry| entry.and_then(|e| e.drive_id))
        .map_err(|e| e.to_string())
}

async fn wait_up_to_date(handle: &engine::EngineHandle) -> Result<(), String> {
    let mut status = handle.status();
    let mut last = None;
    for _ in 0..1200 {
        let snapshot = status.borrow_and_update().clone();
        let line = format!("   {:?} {:?}", snapshot.state, snapshot.progress.map(|p| (p.files_done, p.files_total)));
        if last.as_ref() != Some(&line) {
            println!("{line}");
            last = Some(line);
        }
        if snapshot.state == BackupState::UpToDate {
            return Ok(());
        }
        let _ = tokio::time::timeout(Duration::from_millis(250), status.changed()).await;
    }
    Err("not up to date after 5 minutes".into())
}

async fn print_tree(drive: &impl DriveApi, folder: &DriveId, depth: usize) -> Result<(), String> {
    let mut token = None;
    loop {
        let page = drive.list_children(folder, token.as_deref(), 1000).await.map_err(|e| e.to_string())?;
        for item in page.items {
            let detail = item.md5_checksum.as_deref().map(|md5| format!("  md5 {md5}")).unwrap_or_default();
            println!("{}{}{}{detail}", "   ".repeat(depth), item.name, if item.is_folder() { "/" } else { "" });
            if item.is_folder() {
                Box::pin(print_tree(drive, &item.id, depth + 1)).await?;
            }
        }
        token = page.next;
        if token.is_none() {
            return Ok(());
        }
    }
}

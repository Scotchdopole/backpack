//! The twelve one-way safety tests required by the brief, numbered as there.
//! Each runs the whole engine (watcher, scans, uploads, database file)
//! against the fake Drive; no Google account is needed.

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use crate::drive::fake::FakeDrive;
use crate::drive::{DriveId, FOLDER_MIME_TYPE};
use crate::engine::Command;
use crate::network::Connection;
use crate::relpath::RelPath;
use crate::status::BackupState;
use crate::store::with_store;
use crate::testing::{assert_nothing_lost, assert_only_additive_operations, local_state, pattern, prepare, start_on, start_with};
use crate::upload::CHUNK;

const MIB: usize = 1024 * 1024;

/// 1. New local files are uploaded.
#[tokio::test(flavor = "multi_thread")]
async fn t01_new_local_files_are_uploaded() {
    let app = start_with(&[("a.txt", b"alpha"), ("empty.txt", b""), ("Ünïcode name.txt", b"name")]);
    app.mirrored().await;

    app.write("b.txt", b"beta");
    app.write("big.bin", &pattern(6 * MIB, 1)); // above the simple-upload limit
    app.mirrored().await;
    assert_eq!(app.uploads(), 5, "each file uploaded once");
    assert_only_additive_operations(&app.drive);
    app.handle.shutdown().await;
}

/// 2. Modified local files are uploaded correctly.
#[tokio::test(flavor = "multi_thread")]
async fn t02_modified_local_files_are_uploaded_correctly() {
    let first_big = pattern(6 * MIB, 1);
    let app = start_with(&[("a.txt", b"first"), ("big.bin", &first_big)]);
    app.mirrored().await;
    let (a, big) = (app.remote("a.txt").id, app.remote("big.bin").id);

    app.write("a.txt", b"second, and longer");
    app.write("big.bin", &pattern(6 * MIB + 100, 7));
    app.mirrored().await;
    // The same Drive files, each with a new version; the earlier one is kept.
    assert_eq!((app.remote("a.txt").id, app.remote("big.bin").id), (a.clone(), big.clone()));
    let (a_revisions, big_revisions) = (app.drive.revisions(&a), app.drive.revisions(&big));
    assert_eq!((a_revisions.len(), big_revisions.len()), (2, 2));
    assert_eq!(a_revisions[0].content, b"first");
    assert_eq!(big_revisions[0].content, first_big);
    assert_only_additive_operations(&app.drive);
    app.handle.shutdown().await;
}

/// 3. New local directories are created remotely.
#[tokio::test(flavor = "multi_thread")]
async fn t03_new_local_directories_are_created_remotely() {
    let app = start_with(&[]);
    app.up_to_date().await;

    fs::create_dir(app.root.join("Empty")).unwrap();
    fs::create_dir_all(app.root.join("Photos/2026")).unwrap();
    app.write("Photos/2026/beach.jpg", b"jpeg");
    app.mirrored().await;
    for folder in ["Empty", "Photos", "Photos/2026"] {
        assert!(app.remote(folder).is_folder(), "{folder} is a Drive folder");
    }
    app.handle.shutdown().await;
}

/// 4. Nested folder structures are preserved.
#[tokio::test(flavor = "multi_thread")]
async fn t04_nested_folder_structures_are_preserved() {
    let app = start_with(&[
        ("A/B/C/D/E/deep.txt", b"deep"),
        ("A/B/side.txt", b"side"),
        ("A/Other/x.txt", b"x"),
        ("Z/z.txt", b"z"),
        ("top.txt", b"top"),
    ]);
    fs::create_dir_all(app.root.join("A/B/C/Empty")).unwrap();
    app.mirrored().await;

    // Moving a branch moves it in Drive too, without uploading its files again.
    let uploads = app.uploads();
    let x = app.remote("A/Other/x.txt").id;
    fs::rename(app.root.join("A/Other"), app.root.join("Z/Other")).unwrap();
    app.mirrored().await;
    assert_eq!(app.uploads(), uploads);
    assert_eq!(app.remote("Z/Other/x.txt").id, x);
    app.handle.shutdown().await;
}

/// 5. Local deletion never deletes remote files.
#[tokio::test(flavor = "multi_thread")]
async fn t05_local_deletion_never_deletes_remote_files() {
    let app = start_with(&[("a.txt", b"alpha"), ("Sub/b.txt", b"beta"), ("Sub/Deep/c.txt", b"gamma"), ("d.txt", b"delta")]);
    app.mirrored().await;
    let (before, tree) = (app.drive.everything(), app.drive_tree());

    fs::remove_file(app.root.join("a.txt")).unwrap();
    fs::remove_dir_all(app.root.join("Sub")).unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    // Then the folder is emptied completely.
    fs::remove_file(app.root.join("d.txt")).unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    app.handle.send(Command::Rescan);
    app.up_to_date().await;
    assert_eq!(app.drive_tree(), tree, "Drive still holds everything");
    assert_nothing_lost(&before, &app.drive);

    // Also after a restart, which scans the now empty folder again.
    let app = app.restart().await;
    app.up_to_date().await;
    assert_eq!(app.drive_tree(), tree);
    assert_nothing_lost(&before, &app.drive);
    assert_only_additive_operations(&app.drive);
    app.handle.shutdown().await;
}

/// 6. Remote modifications never modify local files.
#[tokio::test(flavor = "multi_thread")]
async fn t06_remote_modifications_never_modify_local_files() {
    let app = start_with(&[("a.txt", b"alpha"), ("b.txt", b"beta"), ("c.txt", b"gamma"), ("Sub/d.txt", b"delta")]);
    app.mirrored().await;
    let local = local_state(&app.root);

    app.drive.edit_in_drive(&app.remote("a.txt").id, b"edited in Drive");
    app.drive.trash(&app.remote("b.txt").id);
    app.drive.delete_forever(&app.remote("c.txt").id);
    app.drive.insert_file(&app.destination, "added in Drive.txt", b"remote only");
    app.drive.insert(&app.remote("Sub").id, "Folder made in Drive", FOLDER_MIME_TYPE);
    app.handle.send(Command::Rescan);
    tokio::time::sleep(Duration::from_millis(600)).await;
    app.up_to_date().await;
    let app = app.restart().await;
    app.up_to_date().await;
    assert_eq!(local_state(&app.root), local, "no local file was created, changed or removed");
    assert_eq!(app.drive.content(&app.remote("a.txt").id), b"edited in Drive", "an unchanged local file does not overwrite");

    // A later local change goes up as a new version; the Drive edit is kept forever.
    app.write("a.txt", b"alpha, changed locally");
    let a = app.remote("a.txt").id;
    app.wait_for("local change uploaded", |_, d| d.content(&a) == b"alpha, changed locally").await;
    let revisions = app.drive.revisions(&a);
    assert!(revisions.iter().any(|r| r.content == b"edited in Drive" && r.keep_forever));
    app.handle.shutdown().await;
}

/// 7. Application restarts recover pending uploads.
#[tokio::test(flavor = "multi_thread")]
async fn t07_application_restarts_recover_pending_uploads() {
    let app = start_with(&[("a.txt", b"alpha"), ("Sub/b.txt", b"beta")]);
    app.network.set(Connection::Metered);
    app.wait_for("waiting", |s, _| s.state == BackupState::WaitingForUnmetered).await;
    assert_eq!(app.uploads(), 0);

    // Quit with uploads pending; meanwhile the folder changes.
    let app = app
        .restart_after(|root, _| {
            fs::write(root.join("a.txt"), b"alpha, changed while closed").unwrap();
            fs::write(root.join("c.txt"), b"new while closed").unwrap();
        })
        .await;
    app.wait_for("still waiting", |s, _| s.state == BackupState::WaitingForUnmetered).await;
    app.network.set(Connection::Unmetered);
    app.mirrored().await;
    assert_eq!(app.uploads(), 3, "only the latest version of each file");
    app.handle.shutdown().await;
}

/// 8. Interrupted uploads can be retried.
#[tokio::test(flavor = "multi_thread")]
async fn t08_interrupted_uploads_can_be_retried() {
    let app = start_with(&[]);
    app.up_to_date().await;

    // A small upload fails twice, then goes through.
    app.drive.fail_next_uploads(2);
    app.write("small.txt", b"small");
    app.mirrored().await;

    // A large upload is cut off after its first part, and the app quits.
    let big = pattern(2 * CHUNK as usize + 1000, 3);
    app.drive.fail_uploads_after(1, u32::MAX);
    app.write("big.bin", &big);
    app.wait_for("first part sent", |_, d| d.chunks().len() == 1).await;
    let id = with_store(&app.store, |s| s.present_entry(app.backup.set, &RelPath::parse("big.bin").unwrap())).unwrap().unwrap().id;
    app.wait_for("upload session kept for later", |_, _| {
        with_store(&app.store, |s| s.upload_session(id)).unwrap().is_some()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await; // a few failed attempts
    let app = app.restart_after(|_, drive| drive.fail_next_uploads(0)).await;
    app.mirrored().await;

    // It continued where Drive stopped: one session, the first part sent once.
    let chunks = app.drive.chunks();
    assert!(chunks.iter().all(|(session, _)| *session == chunks[0].0), "one upload session: {chunks:?}");
    assert_eq!(chunks.iter().filter(|(_, offset)| *offset == 0).count(), 1, "not started over: {chunks:?}");
    assert_eq!(app.drive.content(&app.remote("big.bin").id), big);
    assert_eq!(app.names(), ["big.bin", "small.txt"], "no duplicates");
    app.handle.shutdown().await;
}

/// 9. Duplicate filesystem events do not cause unnecessary uploads.
#[tokio::test(flavor = "multi_thread")]
async fn t09_duplicate_filesystem_events_do_not_cause_unnecessary_uploads() {
    let app = start_with(&[("a.txt", b"alpha")]);
    app.mirrored().await;
    let uploads = app.uploads();

    // Rewrites with the same bytes, a touched modification time, repeated scans.
    for _ in 0..5 {
        app.write("a.txt", b"alpha");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let file = fs::OpenOptions::new().write(true).open(app.root.join("a.txt")).unwrap();
    file.set_modified(std::time::SystemTime::now() + Duration::from_secs(60)).unwrap();
    drop(file);
    for _ in 0..3 {
        app.handle.send(Command::Rescan);
    }
    tokio::time::sleep(Duration::from_millis(800)).await;
    app.up_to_date().await;
    assert_eq!(app.uploads(), uploads, "identical content is not sent again");

    // One real change saved in a burst of writes is one upload.
    for _ in 0..5 {
        app.write("b.txt", b"bravo");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    app.mirrored().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(app.uploads(), uploads + 1);
    app.handle.shutdown().await;
}

/// 10. Files still being written are not uploaded prematurely.
#[tokio::test(flavor = "multi_thread")]
async fn t10_files_still_being_written_are_not_uploaded_prematurely() {
    use std::io::Write;
    let app = start_with(&[]);
    app.up_to_date().await;
    let mut file = fs::File::create(app.root.join("growing.log")).unwrap();
    for n in 0..15 {
        writeln!(file, "line {n}").unwrap();
        file.flush().unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(app.uploads(), 0, "uploaded while still being written");
    }
    drop(file);
    app.mirrored().await;
    assert_eq!(app.uploads(), 1, "uploaded once, complete");
    app.handle.shutdown().await;
}

/// 11. Existing remote files are handled safely.
#[tokio::test(flavor = "multi_thread")]
async fn t11_existing_remote_files_are_handled_safely() {
    // The user continues a backup folder that already holds files.
    let (dir, root) = prepare(&[("same.txt", b"same"), ("changed.txt", b"local version"), ("Sub/new.txt", b"new")]);
    let drive = Arc::new(FakeDrive::default());
    let backpack = drive.insert(&DriveId::my_drive(), "Backpack", FOLDER_MIME_TYPE);
    let destination = drive.insert(&backpack, "Docs", FOLDER_MIME_TYPE);
    let same = drive.insert_file(&destination, "same.txt", b"same");
    let other = drive.insert_file(&destination, "changed.txt", b"remote version");
    let extra = drive.insert_file(&destination, "only in Drive.txt", b"keep me");
    let sub = drive.insert(&destination, "Sub", FOLDER_MIME_TYPE);
    let before = drive.everything();
    let local = local_state(&root);

    let app = start_on(dir, root, drive, destination.clone(), true);
    app.wait_for("backed up", |s, d| s.state == BackupState::UpToDate && d.children_of(&destination).len() == 5).await;
    assert_nothing_lost(&before, &app.drive);
    assert_eq!(app.drive.revisions(&same).len(), 1, "identical copy linked, not uploaded again");
    assert_eq!(app.drive.revisions(&other).len(), 1, "a different copy is not overwritten");
    assert_eq!(app.drive.content(&other), b"remote version");
    assert_eq!(app.drive.content(&extra), b"keep me");
    assert_eq!(app.drive.child(&sub, "new.txt").name, "new.txt", "the existing folder is reused");
    let copies = app.drive.children_of(&destination).into_iter().filter(|i| i.name == "changed.txt").count();
    assert_eq!(copies, 2, "the local version went beside it");
    assert_eq!(local_state(&app.root), local);

    // A copy edited in Drive is kept forever before a local change replaces it.
    app.drive.edit_in_drive(&same, b"edited in Drive");
    app.write("same.txt", b"newer local");
    app.wait_for("local change uploaded", |_, d| d.content(&same) == b"newer local").await;
    let revisions = app.drive.revisions(&same);
    assert!(revisions.iter().any(|r| r.content == b"edited in Drive" && r.keep_forever));
    assert_only_additive_operations(&app.drive);
    app.handle.shutdown().await;
}

/// 12. Network interruptions do not cause data loss.
#[tokio::test(flavor = "multi_thread")]
async fn t12_network_interruptions_do_not_cause_data_loss() {
    let app = start_with(&[("a.txt", b"alpha")]);
    app.mirrored().await;
    let before = app.drive.everything();

    // The connection drops while changes are made, and the app restarts offline.
    app.network.set(Connection::Offline);
    app.write("a.txt", b"alpha, changed offline");
    app.write("b.txt", b"beta");
    app.write("Sub/c.txt", b"gamma");
    app.wait_for("waiting for a connection", |s, _| s.state == BackupState::WaitingForConnection).await;
    let app = app.restart().await;
    app.wait_for("still waiting", |s, _| s.state == BackupState::WaitingForConnection).await;

    // Back online, but requests keep failing for a while.
    app.drive.fail_next_uploads(6);
    app.network.set(Connection::Unmetered);
    app.mirrored().await;
    assert_nothing_lost(&before, &app.drive);
    assert_eq!(app.drive.revisions(&app.remote("a.txt").id)[0].content, b"alpha");
    assert_only_additive_operations(&app.drive);
    app.handle.shutdown().await;
}

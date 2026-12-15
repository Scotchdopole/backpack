//! Beyond the twelve: large folders, and how long scanning them takes.

use std::time::{Duration, Instant};

use crate::engine::Command;
use crate::now_ms;
use crate::scan;
use crate::store::with_store;
use crate::status::BackupState;
use crate::testing::{Running, start_with};

/// `folders` folders of `per_folder` small files, three levels deep.
fn large_tree(folders: usize, per_folder: usize) -> Running {
    let app = start_with(&[]);
    for f in 0..folders {
        let dir = app.root.join(format!("Area {}/Project {}/Folder {f}", f % 7, f % 31));
        std::fs::create_dir_all(&dir).unwrap();
        for n in 0..per_folder {
            std::fs::write(dir.join(format!("file {n}.txt")), format!("{f}-{n}")).unwrap();
        }
    }
    app
}

/// Scans the unchanged tree again: returns how long the scan took (walk and
/// records). Then lets the engine rescan too and checks nothing is uploaded.
async fn rescan_unchanged(app: &Running) -> Duration {
    let started = Instant::now();
    let walk = scan::walk(&app.root, None, None).unwrap();
    with_store(&app.store, |s| scan::apply(s, app.backup.set, &app.root, None, walk, now_ms())).unwrap();
    let took = started.elapsed();

    let uploads = app.uploads();
    app.handle.send(Command::Rescan);
    tokio::time::sleep(Duration::from_millis(500)).await;
    app.up_to_date().await;
    assert_eq!(app.uploads(), uploads, "an unchanged tree uploads nothing");
    took
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_tree_is_backed_up_completely() {
    let app = large_tree(60, 10);
    app.wait_for("all uploaded", |s, _| s.state == BackupState::UpToDate && app.uploads() == 600).await;
    assert_eq!(app.drive_tree(), app.local_tree());
    rescan_unchanged(&app).await;
    app.handle.shutdown().await;
}

/// `cargo test -p backpack-core --release -- --ignored --nocapture large_tree_timing`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "timing run, 10,000 files"]
async fn large_tree_timing() {
    let app = large_tree(500, 20);
    let started = Instant::now();
    app.wait_for_long("all uploaded", |s, _| s.state == BackupState::UpToDate && app.uploads() == 10_000).await;
    println!("first backup of 10,000 files (fake Drive): {:?}", started.elapsed());
    println!("rescan without changes: {:?}", rescan_unchanged(&app).await);
    app.handle.shutdown().await;
}

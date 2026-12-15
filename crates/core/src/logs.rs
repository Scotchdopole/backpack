//! Local log files in `%APPDATA%\Backpack\logs`, rotated by size.
//!
//! Only Backpack's own messages are written (not those of the HTTP stack).
//! Messages never contain tokens, authorization codes or request headers;
//! file paths are included because they explain which file failed.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const FILE_NAME: &str = "backpack.log";
/// A log file is rotated when it grows past this…
const MAX_BYTES: u64 = 1024 * 1024;
/// …and this many older files are kept (`backpack.log.1` … `.3`).
const KEEP: u32 = 3;

struct FileLog {
    dir: PathBuf,
    max_bytes: u64,
    file: Mutex<Option<File>>,
}

impl FileLog {
    fn new(dir: &Path, max_bytes: u64) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        Ok(Self { dir: dir.to_path_buf(), max_bytes, file: Mutex::new(Some(open(dir)?)) })
    }

    fn write_line(&self, line: &str) {
        let mut file = self.file.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let full = file.as_ref().and_then(|f| f.metadata().ok()).is_some_and(|meta| meta.len() >= self.max_bytes);
        if full {
            *file = None; // close before renaming
            rotate(&self.dir);
            *file = open(&self.dir).ok();
        }
        if let Some(file) = file.as_mut() {
            // A log line that cannot be written must not disturb the backup.
            let _ = file.write_all(line.as_bytes());
        }
    }
}

impl log::Log for FileLog {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Info && metadata.target().starts_with("backpack")
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            self.write_line(&format!("{} {:<5} {}\r\n", timestamp(crate::now_ms()), record.level(), record.args()));
        }
    }

    fn flush(&self) {}
}

fn open(dir: &Path) -> io::Result<File> {
    OpenOptions::new().create(true).append(true).open(dir.join(FILE_NAME))
}

fn rotate(dir: &Path) {
    let numbered = |n: u32| dir.join(format!("{FILE_NAME}.{n}"));
    // Missing older files are normal; failures only mean less history.
    let _ = fs::remove_file(numbered(KEEP));
    for n in (1..KEEP).rev() {
        let _ = fs::rename(numbered(n), numbered(n + 1));
    }
    let _ = fs::rename(dir.join(FILE_NAME), numbered(1));
}

/// Starts writing log files into `dir`. Call once, at startup.
pub fn init(dir: &Path) -> io::Result<()> {
    log::set_boxed_logger(Box::new(FileLog::new(dir, MAX_BYTES)?)).map_err(io::Error::other)?;
    log::set_max_level(log::LevelFilter::Info);
    Ok(())
}

/// `2026-12-15 09:41:07Z` from milliseconds since the Unix epoch (UTC).
fn timestamp(ms: i64) -> String {
    let seconds = ms.div_euclid(1000);
    let (days, time) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // Days to civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}Z", time / 3600, time % 3600 / 60, time % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_utc_timestamps() {
        assert_eq!(timestamp(0), "1970-01-01 00:00:00Z");
        assert_eq!(timestamp(1_797_346_252_809), "2026-12-15 14:50:52Z");
        assert_eq!(timestamp(951_782_400_000), "2000-02-29 00:00:00Z");
    }

    #[test]
    fn rotates_and_keeps_three_old_files() {
        let dir = tempfile::tempdir().unwrap();
        let log = FileLog::new(dir.path(), 100).unwrap();
        for n in 0..40 {
            log.write_line(&format!("line {n:02} of the log, long enough to fill\r\n"));
        }
        let mut names: Vec<String> =
            fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["backpack.log", "backpack.log.1", "backpack.log.2", "backpack.log.3"]);
        let newest = fs::read_to_string(dir.path().join("backpack.log")).unwrap();
        assert!(newest.contains("line 39"));
    }

    #[test]
    fn writes_only_backpacks_own_messages() {
        let dir = tempfile::tempdir().unwrap();
        let log = FileLog::new(dir.path(), MAX_BYTES).unwrap();
        let ours = log::Metadata::builder().level(log::Level::Info).target("backpack_core::engine").build();
        let theirs = log::Metadata::builder().level(log::Level::Info).target("reqwest::connect").build();
        let debug = log::Metadata::builder().level(log::Level::Debug).target("backpack_core::engine").build();
        use log::Log;
        assert!(log.enabled(&ours));
        assert!(!log.enabled(&theirs));
        assert!(!log.enabled(&debug));
    }
}

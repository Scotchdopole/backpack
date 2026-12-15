//! Which folders may be added to the backup.
//!
//! A folder inside, or containing, a folder already backed up is refused:
//! its files would go to Drive twice. So are the places Windows itself lives
//! in, which are full of files that are always locked or always changing.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("the folder is inside, or contains, a folder already backed up")]
    Overlaps,
    #[error("the folder belongs to Windows or to installed programs")]
    SystemFolder,
}

/// The places that are never backed up as a whole.
#[derive(Debug, Clone, Default)]
pub struct SystemFolders {
    /// The drive Windows is on, e.g. `C:\`: refused as a whole, its folders allowed.
    pub system_drive: Option<PathBuf>,
    /// Refused, with everything inside them.
    pub protected: Vec<PathBuf>,
}

impl SystemFolders {
    pub fn from_env() -> Self {
        let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
        Self {
            system_drive: var("SystemDrive").map(|drive| PathBuf::from(format!(r"{}\", drive.display()))),
            protected: ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]
                .into_iter()
                .filter_map(var)
                .collect(),
        }
    }
}

/// Checks a folder before it is added. `backed_up` are the folders already
/// being backed up; `own_data` is Backpack's own data folder.
pub fn check(folder: &Path, backed_up: &[PathBuf], own_data: &Path, system: &SystemFolders) -> Result<(), Refusal> {
    let folder = plain(folder);
    if system.system_drive.as_deref().is_some_and(|drive| folder == plain(drive)) {
        return Err(Refusal::SystemFolder);
    }
    if system.protected.iter().chain(std::iter::once(&own_data.to_path_buf())).any(|place| folder.starts_with(plain(place))) {
        return Err(Refusal::SystemFolder);
    }
    if backed_up.iter().map(|root| plain(root)).any(|root| folder.starts_with(&root) || root.starts_with(&folder)) {
        return Err(Refusal::Overlaps);
    }
    Ok(())
}

/// A comparable form: the real path when it exists (links resolved), without
/// the `\\?\` prefix, in lower case (Windows paths ignore case).
fn plain(path: &Path) -> PathBuf {
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = real.to_string_lossy();
    let text = match text.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned(),
    };
    PathBuf::from(text.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn system() -> SystemFolders {
        SystemFolders {
            system_drive: Some(PathBuf::from(r"C:\")),
            protected: vec![PathBuf::from(r"C:\Windows"), PathBuf::from(r"C:\Program Files")],
        }
    }

    const OWN: &str = r"C:\Users\jiri\AppData\Roaming\Backpack";

    #[test]
    fn folders_inside_or_around_a_backed_up_folder_are_refused() {
        let backed_up = [PathBuf::from(r"D:\Documents")];
        let check = |path: &str| check(Path::new(path), &backed_up, Path::new(OWN), &system());
        assert_eq!(check(r"D:\Documents\Work"), Err(Refusal::Overlaps));
        assert_eq!(check(r"d:\documents"), Err(Refusal::Overlaps));
        assert_eq!(check(r"D:\"), Err(Refusal::Overlaps));
        assert_eq!(check(r"D:\Documents old"), Ok(()), "a similar name is a different folder");
        assert_eq!(check(r"D:\Photos"), Ok(()));
    }

    #[test]
    fn windows_and_program_folders_are_refused_but_other_drives_are_fine() {
        let check = |path: &str| check(Path::new(path), &[], Path::new(OWN), &system());
        assert_eq!(check(r"C:\"), Err(Refusal::SystemFolder));
        assert_eq!(check(r"C:\Windows\System32"), Err(Refusal::SystemFolder));
        assert_eq!(check(r"C:\Program Files"), Err(Refusal::SystemFolder));
        assert_eq!(check(r"C:\Users\jiri\AppData\Roaming\Backpack"), Err(Refusal::SystemFolder));
        assert_eq!(check(r"C:\Users\jiri"), Ok(()), "a folder holding Backpack's data is fine: that part is skipped");
        assert_eq!(check(r"D:\"), Ok(()));
        assert_eq!(check(r"\\nas\share\photos"), Ok(()));
    }
}

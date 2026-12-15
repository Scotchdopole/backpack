//! Paths inside the backed-up folder.
//!
//! A [`RelPath`] is relative to the chosen root, uses `/` between names, and
//! is built only from names returned by the directory listing, so it can
//! never point outside the root (no `..`, no drive letters, no separators).

use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RelPath(String);

impl RelPath {
    /// From a stored value. Rejects anything that is not a clean relative path.
    pub fn parse(value: &str) -> Option<Self> {
        let clean = !value.is_empty()
            && value.split('/').all(|name| !name.is_empty() && name != "." && name != ".." && !name.contains(['\\', ':']));
        clean.then(|| Self(value.to_owned()))
    }

    /// `parent/name`, or `name` at the top level.
    pub fn child(parent: Option<&RelPath>, name: &str) -> Self {
        match parent {
            Some(parent) => Self(format!("{}/{name}", parent.0)),
            None => Self(name.to_owned()),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or(&self.0)
    }

    pub fn parent(&self) -> Option<RelPath> {
        self.0.rsplit_once('/').map(|(parent, _)| Self(parent.to_owned()))
    }

    /// Windows compares names case-insensitively; so does Backpack.
    pub fn key(&self) -> String {
        self.0.to_lowercase()
    }

    pub fn depth(&self) -> usize {
        self.0.matches('/').count()
    }

    /// `path` relative to `root`, if it is inside it (and not `root` itself).
    pub fn of(root: &Path, path: &Path) -> Option<RelPath> {
        let rest = path.strip_prefix(root).ok()?;
        let mut names = Vec::new();
        for component in rest.components() {
            match component {
                Component::Normal(name) => names.push(name.to_str()?),
                _ => return None,
            }
        }
        RelPath::parse(&names.join("/"))
    }

    /// Whether `self` is `ancestor` or inside it.
    pub fn is_within(&self, ancestor: &RelPath) -> bool {
        let (key, prefix) = (self.key(), ancestor.key());
        key == prefix || key.strip_prefix(&prefix).is_some_and(|rest| rest.starts_with('/'))
    }

    /// `self` with the leading `from` replaced by `to` (for directory moves).
    pub fn rebase(&self, from: &RelPath, to: &RelPath) -> Option<RelPath> {
        if !self.is_within(from) {
            return None;
        }
        // Lowercasing can change byte lengths for a few scripts; never guess.
        let rest = self.0.get(from.0.len()..)?;
        Some(Self(format!("{}{rest}", to.0)))
    }

    pub fn to_local(&self, root: &Path) -> PathBuf {
        self.0.split('/').fold(root.to_path_buf(), |path, name| path.join(name))
    }
}

impl std::fmt::Display for RelPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_inside_the_root_become_relative_paths() {
        let root = Path::new(r"D:\Docs");
        assert_eq!(RelPath::of(root, Path::new(r"D:\Docs\a\b.txt")), RelPath::parse("a/b.txt"));
        assert_eq!(RelPath::of(root, root), None);
        assert_eq!(RelPath::of(root, Path::new(r"D:\Other\x")), None);
    }

    #[test]
    fn rejects_paths_that_could_escape_the_root() {
        for bad in ["", "..", "a/../b", "/a", "a/", "C:/x", r"a\b", "a//b", "."] {
            assert!(RelPath::parse(bad).is_none(), "{bad:?}");
        }
        assert!(RelPath::parse("Photos/2026/IMG 1.jpg").is_some());
    }

    #[test]
    fn navigates_names_and_parents() {
        let path = RelPath::parse("Work/Reports/Q4.docx").unwrap();
        assert_eq!(path.name(), "Q4.docx");
        assert_eq!(path.parent(), RelPath::parse("Work/Reports"));
        assert_eq!(path.depth(), 2);
        assert_eq!(RelPath::parse("top.txt").unwrap().parent(), None);
    }

    #[test]
    fn containment_is_case_insensitive_and_whole_names_only() {
        let dir = RelPath::parse("Work").unwrap();
        assert!(RelPath::parse("work/a.txt").unwrap().is_within(&dir));
        assert!(RelPath::parse("Work").unwrap().is_within(&dir));
        assert!(!RelPath::parse("Workshop/a.txt").unwrap().is_within(&dir));
    }

    #[test]
    fn rebases_for_directory_moves() {
        let from = RelPath::parse("Old").unwrap();
        let to = RelPath::parse("Archive/New").unwrap();
        assert_eq!(RelPath::parse("Old/x/y.txt").unwrap().rebase(&from, &to), RelPath::parse("Archive/New/x/y.txt"));
        assert_eq!(RelPath::parse("Other/y.txt").unwrap().rebase(&from, &to), None);
    }

    #[test]
    fn maps_to_a_local_path_under_the_root() {
        let local = RelPath::parse("a/b.txt").unwrap().to_local(Path::new(r"D:\Docs"));
        assert_eq!(local, PathBuf::from(r"D:\Docs\a\b.txt"));
    }
}

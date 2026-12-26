use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use os::DiskWalk;

use crate::Error;
use crate::git::Git;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct IgnoredFiles(Vec<PathBuf>);

pub(crate) struct Removed {
    pub bytes_freed: u64,
    pub failed: Option<String>,
}

impl IgnoredFiles {
    pub fn of(git: &Git, tree: &Path) -> Result<IgnoredFiles, Error> {
        let args = [
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ];
        let listed = git.bytes(tree, &args, None)?;
        let mut paths: Vec<PathBuf> = listed
            .split(|byte| *byte == 0)
            .map(|name| name.strip_suffix(b"/").unwrap_or(name))
            .filter(|name| !name.is_empty())
            .map(|name| tree.join(std::ffi::OsStr::from_bytes(name)))
            .collect();
        paths.sort();
        paths.dedup_by(|inner, outer| inner.starts_with(outer));
        Ok(IgnoredFiles(paths))
    }

    pub fn split(self, goes_first: impl Fn(&Path) -> bool) -> (IgnoredFiles, IgnoredFiles) {
        let (first, second) = self.0.into_iter().partition(|path| goes_first(path));
        (IgnoredFiles(first), IgnoredFiles(second))
    }

    pub fn paths(&self) -> &[PathBuf] {
        &self.0
    }

    pub fn bytes(&self) -> u64 {
        let mut walk = DiskWalk::default();
        self.0.iter().map(|path| walk.measure(path).bytes).sum()
    }

    pub fn remove(&self) -> Removed {
        let before = self.bytes();
        let mut failed = None;
        for path in &self.0 {
            if let Err(error) = removed(path) {
                failed.get_or_insert_with(|| format!("{}: {error}", path.display()));
            }
        }
        Removed {
            bytes_freed: before.saturating_sub(self.bytes()),
            failed,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

pub(crate) fn removed(path: &Path) -> std::io::Result<()> {
    let removed = std::fs::symlink_metadata(path).and_then(|found| {
        if found.is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        }
    });
    match removed {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::IgnoredFiles;
    use crate::git::Git;

    #[test]
    fn only_what_git_ignores_is_removed_and_no_link_is_followed() {
        let held = tempfile::tempdir().unwrap();
        let (tree, outside) = (held.path().join("tree"), held.path().join("outside"));
        std::fs::create_dir_all(tree.join("target/deep")).unwrap();
        std::fs::create_dir_all(tree.join("made/deep")).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("kept"), "text").unwrap();
        std::os::unix::fs::symlink(&outside, tree.join("target/link")).unwrap();
        std::os::unix::fs::symlink(&outside, tree.join("link.log")).unwrap();
        std::fs::write(tree.join(".gitignore"), "target/\n*.log\n").unwrap();
        std::fs::write(tree.join("target/deep/large"), vec![7; 1 << 20]).unwrap();
        std::fs::write(tree.join("made/deep/ä b.log"), "text").unwrap();
        std::fs::write(tree.join("made/own"), "text").unwrap();
        let git = Git::limited_to(crate::DEFAULT_GIT_LIMIT);
        git.run(&tree, &["init", "-q"]).unwrap();

        let ignored = IgnoredFiles::of(&git, &tree).unwrap();
        assert!(ignored.bytes() >= 1 << 20);
        let removed = ignored.remove();
        assert!(removed.bytes_freed >= 1 << 20);
        assert_eq!(removed.failed, None);
        assert!(IgnoredFiles::of(&git, &tree).unwrap().is_empty());
        for gone in ["target", "link.log", "made/deep"] {
            assert!(tree.join(gone).symlink_metadata().is_err(), "{gone}");
        }
        assert!(tree.join(".gitignore").exists() && tree.join("made/own").exists());
        assert!(outside.join("kept").exists());
    }
}

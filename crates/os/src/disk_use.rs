use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::Metadata;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const STAT_BLOCK_BYTES: u64 = 512;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskUse {
    pub bytes: u64,
    pub unread: u64,
    pub unread_because: Option<String>,
}

impl DiskUse {
    pub fn add(&mut self, other: &DiskUse) {
        self.bytes += other.bytes;
        self.unread += other.unread;
        if self.unread_because.is_none() {
            self.unread_because.clone_from(&other.unread_because);
        }
    }

    fn missed(&mut self, path: &Path, why: &dyn std::fmt::Display) {
        self.unread += 1;
        self.unread_because
            .get_or_insert_with(|| format!("{}: {why}", path.display()));
    }
}

#[derive(Debug, Default)]
pub struct DiskWalk {
    linked: HashSet<(u64, u64)>,
    left_out: HashSet<PathBuf>,
    looked_at: u64,
}

impl DiskWalk {
    pub fn looked_at(&self) -> u64 {
        self.looked_at
    }

    pub fn measure(&mut self, path: &Path) -> DiskUse {
        let mut used = DiskUse::default();
        let mut left = Vec::new();
        self.count(path, std::fs::symlink_metadata(path), &mut used, &mut left);
        while let Some(dir) = left.pop() {
            self.list(&dir, &mut used, &mut left);
        }
        used
    }

    pub fn measure_without(&mut self, path: &Path, left_out: HashSet<PathBuf>) -> DiskUse {
        self.left_out = left_out;
        let used = self.measure(path);
        self.left_out.clear();
        used
    }

    pub fn measure_each(&mut self, dir: &Path) -> (DiskUse, Vec<(OsString, DiskUse)>) {
        let mut own = DiskUse::default();
        let found = std::fs::symlink_metadata(dir);
        if found.as_ref().is_ok_and(|meta| !meta.is_dir()) {
            own.missed(dir, &"it is not a directory, and a link is not followed");
            return (own, Vec::new());
        }
        self.count(dir, found, &mut own, &mut Vec::new());
        let mut names = Vec::new();
        match std::fs::read_dir(dir) {
            Err(error) if gone(&error) => {}
            Err(error) => own.missed(dir, &error),
            Ok(listing) => {
                for listed in listing {
                    match listed {
                        Ok(listed) => names.push(listed.file_name()),
                        Err(error) => {
                            own.missed(dir, &error);
                            break;
                        }
                    }
                }
            }
        }
        names.sort();
        let each = names
            .into_iter()
            .map(|name| {
                let used = self.measure(&dir.join(&name));
                (name, used)
            })
            .collect();
        (own, each)
    }

    fn list(&mut self, dir: &Path, used: &mut DiskUse, left: &mut Vec<PathBuf>) {
        let listing = match std::fs::read_dir(dir) {
            Ok(listing) => listing,
            Err(error) if gone(&error) => return,
            Err(error) => return used.missed(dir, &error),
        };
        for listed in listing {
            match listed {
                Ok(listed) => self.count(&listed.path(), listed.metadata(), used, left),
                Err(error) => return used.missed(dir, &error),
            }
        }
    }

    fn count(
        &mut self,
        path: &Path,
        found: std::io::Result<Metadata>,
        used: &mut DiskUse,
        left: &mut Vec<PathBuf>,
    ) {
        if self.left_out.contains(path) {
            return;
        }
        let meta = match found {
            Ok(meta) => meta,
            Err(error) if gone(&error) => return,
            Err(error) => return used.missed(path, &error),
        };
        self.looked_at += 1;
        if meta.is_dir() {
            left.push(path.to_path_buf());
        } else if meta.nlink() > 1 && !self.linked.insert((meta.dev(), meta.ino())) {
            return;
        }
        used.bytes += meta.blocks() * STAT_BLOCK_BYTES;
    }
}

fn gone(error: &std::io::Error) -> bool {
    matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::Path;

    use super::{DiskUse, DiskWalk, HashSet, STAT_BLOCK_BYTES};

    fn on_disk(path: &Path) -> u64 {
        path.symlink_metadata().unwrap().blocks() * STAT_BLOCK_BYTES
    }

    fn written(path: &Path, bytes: usize) -> u64 {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![7; bytes]).unwrap();
        std::fs::File::open(path).unwrap().sync_all().unwrap();
        on_disk(path)
    }

    #[test]
    fn a_hard_linked_file_counts_once_over_every_tree_one_walk_measures() {
        let held = tempfile::tempdir().unwrap();
        let (one, two) = (held.path().join("one"), held.path().join("two"));
        let build = one.join("target/build");
        let bytes = written(&build, 65536);
        assert!(bytes >= 65536);
        std::fs::hard_link(&build, one.join("again")).unwrap();
        std::fs::create_dir(&two).unwrap();
        std::fs::hard_link(&build, two.join("elsewhere")).unwrap();
        let mut walk = DiskWalk::default();
        let dirs = on_disk(&one) + on_disk(&one.join("target"));
        assert_eq!(walk.measure(&one).bytes, bytes + dirs);
        assert_eq!(walk.measure(&two).bytes, on_disk(&two));
        assert_eq!(
            DiskWalk::default().measure(&two).bytes,
            bytes + on_disk(&two)
        );
    }

    #[test]
    fn a_folder_left_out_counts_nothing_and_only_for_that_measure() {
        let held = tempfile::tempdir().unwrap();
        let tree = held.path().join("tree");
        written(&tree.join("inner/large"), 1 << 20);
        let mut walk = DiskWalk::default();
        let without = walk.measure_without(&tree, HashSet::from([tree.join("inner")]));
        assert_eq!(without.bytes, on_disk(&tree));
        assert!(walk.measure(&tree).bytes >= 1 << 20);
    }

    #[test]
    fn a_link_is_never_followed_even_as_the_directory_asked_for() {
        let held = tempfile::tempdir().unwrap();
        let outside = held.path().join("outside");
        written(&outside.join("large"), 1 << 20);
        let tree = held.path().join("tree");
        std::fs::create_dir(&tree).unwrap();
        symlink(&outside, tree.join("out")).unwrap();
        symlink(&tree, tree.join("loop")).unwrap();
        assert!(DiskWalk::default().measure(&tree).bytes < 1 << 20);
        let (own, each) = DiskWalk::default().measure_each(&tree.join("out"));
        assert_eq!((own.bytes, own.unread, each.len()), (0, 1, 0));
        assert!(own.unread_because.unwrap().contains("not followed"));
    }

    #[test]
    fn a_directory_that_cannot_be_read_is_told_and_one_that_is_not_there_is_empty() {
        let held = tempfile::tempdir().unwrap();
        assert_eq!(
            DiskWalk::default().measure_each(&held.path().join("none")),
            (DiskUse::default(), Vec::new())
        );
        let shut = held.path().join("tree/shut");
        std::fs::create_dir_all(&shut).unwrap();
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o000)).unwrap();
        let readable_anyway = std::fs::read_dir(&shut).is_ok();
        let used = DiskWalk::default().measure(&held.path().join("tree"));
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o600)).unwrap();
        if !readable_anyway {
            assert_eq!(used.unread, 1);
            assert!(used.unread_because.unwrap().contains("shut"));
        }
    }
}

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use wf::first_look::WorkTree;

struct Written {
    path: PathBuf,
    at: Timestamp,
}

pub struct FilesNow {
    tree: WorkTree,
    written: Vec<Written>,
    heads: Vec<together::Moved>,
}

fn paths_in(answer: &[u8]) -> impl Iterator<Item = PathBuf> {
    answer
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(OsStr::from_bytes(path)))
}

fn status_changed_at(there: &std::fs::Metadata) -> Option<Timestamp> {
    let nanos = i32::try_from(there.ctime_nsec()).ok()?;
    Timestamp::new(there.ctime(), nanos).ok()
}

fn gone_no_later_than(file: &Path) -> Option<Timestamp> {
    let above = file.ancestors().skip(1);
    let there = above.filter_map(|folder| folder.symlink_metadata().ok());
    there.map(|folder| status_changed_at(&folder)).next()?
}

impl FilesNow {
    pub fn of(tree: WorkTree) -> anyhow::Result<FilesNow> {
        let asked = [
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--deduplicate",
        ];
        let listed = tree.git(&asked, None, None)?;
        let written = paths_in(&listed)
            .filter_map(|path| {
                let there = tree.folder().join(&path).symlink_metadata().ok()?;
                let at = status_changed_at(&there).filter(|_| !there.is_dir())?;
                Some(Written { path, at })
            })
            .collect();
        Ok(FilesNow {
            heads: together::moves_of_head(&tree)?,
            written,
            tree,
        })
    }

    fn head_at(&self, at: Timestamp) -> &str {
        let before = |moved: &&together::Moved| moved.at.as_second() < at.as_second();
        self.heads
            .iter()
            .rfind(before)
            .or(self.heads.first())
            .map_or("HEAD", |moved| moved.to.as_str())
    }

    fn deleted_since(&self, at: Timestamp) -> anyhow::Result<Vec<PathBuf>> {
        let head = self.head_at(at);
        let asked = ["rev-parse", "--verify", "--quiet", head];
        if self.tree.git(&asked, None, None).is_err() {
            return Ok(Vec::new());
        }
        let asked = [
            "diff",
            "--name-only",
            "--diff-filter=D",
            "--no-renames",
            "--no-ext-diff",
            "-z",
            head,
        ];
        let deleted = self.tree.git(&asked, None, None)?;
        Ok(paths_in(&deleted)
            .filter(|path| {
                gone_no_later_than(&self.tree.folder().join(path)).is_none_or(|gone| gone > at)
            })
            .collect())
    }

    pub fn written_after(&self, at: Timestamp) -> anyhow::Result<Vec<PathBuf>> {
        let after = self.written.iter().filter(|written| written.at > at);
        let mut files: Vec<PathBuf> = after.map(|written| written.path.clone()).collect();
        files.extend(self.deleted_since(at)?);
        files.sort_unstable();
        files.dedup();
        Ok(files)
    }
}

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use wf::first_look::WorkTree;

use crate::recap::How;
use crate::work::Changes;

const GIT: &str = ".git";
const IGNORED: &str = "!! ";

struct Written {
    path: PathBuf,
    at: Timestamp,
}

struct Missing {
    path: PathBuf,
    gone_no_later_than: Option<Timestamp>,
    last_seen_changed: Option<(Timestamp, How)>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Since {
    pub written: Vec<PathBuf>,
    pub signs_of_a_removal: Vec<String>,
}

pub struct FilesNow {
    tree: WorkTree,
    written: Vec<Written>,
    missing: Vec<Missing>,
    folders: Vec<Written>,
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

fn ignored_folders(tree: &WorkTree) -> anyhow::Result<BTreeSet<PathBuf>> {
    let asked = [
        "status",
        "--porcelain",
        "-z",
        "--no-renames",
        "--untracked-files=all",
        "--ignored=matching",
    ];
    let answer = tree.git(&asked, None, None)?;
    Ok(answer
        .split(|byte| *byte == 0)
        .filter_map(|line| line.strip_prefix(IGNORED.as_bytes())?.strip_suffix(b"/"))
        .map(|path| PathBuf::from(OsStr::from_bytes(path)))
        .collect())
}

fn unless_it_just_went<T>(read: std::io::Result<T>) -> std::io::Result<Option<T>> {
    match read {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        read => read.map(Some),
    }
}

fn folders_of(tree: &WorkTree) -> anyhow::Result<Vec<Written>> {
    let ignored = ignored_folders(tree)?;
    let mut found = Vec::new();
    let mut waiting = vec![PathBuf::new()];
    while let Some(path) = waiting.pop() {
        let folder = tree.folder().join(&path);
        let unread = || format!("cannot list the folder {}", folder.display());
        let Some(there) = unless_it_just_went(folder.symlink_metadata()).with_context(unread)?
        else {
            continue;
        };
        let Some(entries) = unless_it_just_went(folder.read_dir()).with_context(unread)? else {
            continue;
        };
        for entry in entries {
            let entry = entry.with_context(unread)?;
            let below = path.join(entry.file_name());
            let is_a_folder = entry.file_type().with_context(unread)?.is_dir();
            let is_another_checkout =
                || os::has_checkout(&entry.path()) || entry.path().join(GIT).is_symlink();
            if is_a_folder
                && entry.file_name() != GIT
                && !ignored.contains(&below)
                && !is_another_checkout()
            {
                waiting.push(below);
            }
        }
        let at = status_changed_at(&there).with_context(unread)?;
        found.push(Written { path, at });
    }
    Ok(found)
}

fn missing_among(tree: &WorkTree, listed: &[PathBuf], changes: &Changes) -> Vec<Missing> {
    let changed = changes.files();
    let changed = changed
        .iter()
        .filter_map(|(file, _)| file.strip_prefix(tree.folder()).ok());
    let every: BTreeSet<&Path> = listed.iter().map(PathBuf::as_path).chain(changed).collect();
    every
        .into_iter()
        .map(|path| (path, tree.folder().join(path)))
        .filter(|(_, file)| file.symlink_metadata().is_err())
        .map(|(path, file)| Missing {
            path: path.to_path_buf(),
            gone_no_later_than: gone_no_later_than(&file),
            last_seen_changed: changes.last_of(&file).map(|change| (change.at, change.how)),
        })
        .collect()
}

impl Missing {
    fn may_have_gone_after(&self, at: Timestamp) -> bool {
        self.gone_no_later_than.is_none_or(|gone| gone > at)
    }
}

impl FilesNow {
    pub fn of(tree: WorkTree, changes: &Changes) -> anyhow::Result<FilesNow> {
        let asked = [
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--deduplicate",
        ];
        let listed = tree.git(&asked, None, None)?;
        let listed: Vec<PathBuf> = paths_in(&listed).collect();
        let missing = missing_among(&tree, &listed, changes);
        let written = listed
            .into_iter()
            .filter_map(|path| {
                let there = tree.folder().join(&path).symlink_metadata().ok()?;
                let at = status_changed_at(&there).filter(|_| !there.is_dir())?;
                Some(Written { path, at })
            })
            .collect();
        Ok(FilesNow {
            heads: together::moves_of_head(&tree)?,
            folders: folders_of(&tree)?,
            missing,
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

    fn signs_of_a_removal_after(&self, at: Timestamp) -> Vec<String> {
        let was_there = |missing: &&Missing| {
            let was_deleted = matches!(missing.last_seen_changed, Some((_, How::Deleted)));
            !was_deleted && missing.may_have_gone_after(at)
        };
        let gone: Vec<String> = self
            .missing
            .iter()
            .filter(was_there)
            .map(|missing| format!("{} is gone", missing.path.display()))
            .collect();
        if !gone.is_empty() {
            return gone;
        }
        let changed = self.folders.iter().filter(|folder| folder.at > at);
        changed
            .map(|folder| match folder.path.as_os_str().is_empty() {
                true => String::from("the list of files in the top folder changed"),
                false => format!("the list of files in {} changed", folder.path.display()),
            })
            .collect()
    }

    pub fn after(&self, at: Timestamp) -> anyhow::Result<Since> {
        Ok(Since {
            written: self.written_after(at)?,
            signs_of_a_removal: self.signs_of_a_removal_after(at),
        })
    }

    fn written_after(&self, at: Timestamp) -> anyhow::Result<Vec<PathBuf>> {
        let after = self.written.iter().filter(|written| written.at > at);
        let mut files: Vec<PathBuf> = after.map(|written| written.path.clone()).collect();
        files.extend(self.deleted_since(at)?);
        let changed_then_gone = self.missing.iter().filter(|missing| {
            let seen = missing.last_seen_changed;
            seen.is_some_and(|(changed, _)| changed > at) && missing.may_have_gone_after(at)
        });
        files.extend(changed_then_gone.map(|missing| missing.path.clone()));
        files.sort_unstable();
        files.dedup();
        Ok(files)
    }
}

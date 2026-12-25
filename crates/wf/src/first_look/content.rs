use std::collections::BTreeMap;
use std::fs::File;
use std::io::{ErrorKind, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use tracker::{Content, FoundChanged};

use super::work_tree::WorkTree;

const HASHED_AT_MOST_BYTES: u64 = 64 << 20;
const STATUS_LETTERS_AND_A_SPACE: usize = 3;
const UNTRACKED: &[u8] = b"??";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listed {
    UntrackedFolders,
    EachFile,
}

pub fn uncommitted_in(tree: &WorkTree, listed: Listed) -> anyhow::Result<Vec<FoundChanged>> {
    let mut found: BTreeMap<Vec<u8>, FoundChanged> = BTreeMap::new();
    for entry in tree.status(listed)? {
        let path = path_in(&entry)?;
        let untracked = entry.starts_with(UNTRACKED);
        let staged = !untracked && entry[0] != b' ';
        let one = found.entry(path.to_vec()).or_insert(FoundChanged {
            path: path.to_vec(),
            staged: false,
            untracked: false,
            content: Content::NotHashed,
        });
        one.staged |= staged;
        one.untracked |= untracked;
    }
    let mut found: Vec<FoundChanged> = found.into_values().collect();
    hash(tree, &mut found)?;
    Ok(found)
}

pub fn path_in(status_entry: &[u8]) -> anyhow::Result<&[u8]> {
    status_entry
        .get(STATUS_LETTERS_AND_A_SPACE..)
        .filter(|path| !path.is_empty())
        .with_context(|| {
            let entry = String::from_utf8_lossy(status_entry);
            format!("cannot read git's status line {entry:?}")
        })
}

fn hash(tree: &WorkTree, found: &mut [FoundChanged]) -> anyhow::Result<()> {
    let mut left = HASHED_AT_MOST_BYTES;
    let mut hashed = Vec::new();
    for one in found {
        let file = tree.place(&one.path);
        match file.symlink_metadata() {
            Err(error) if is_absence(&error) => one.content = Content::Deleted,
            Ok(there)
                if there.is_file()
                    && there.len() <= left
                    && git_reads_as_one_line(&one.path)
                    && File::open(&file).is_ok() =>
            {
                left -= there.len();
                hashed.push(one);
            }
            _ => {}
        }
    }
    let paths: Vec<&[u8]> = hashed.iter().map(|one| one.path.as_slice()).collect();
    let blobs = blobs_of(tree, &paths)?;
    for (one, blob) in hashed.into_iter().zip(blobs) {
        one.content = Content::Blob(blob);
    }
    Ok(())
}

fn is_absence(error: &std::io::Error) -> bool {
    matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

fn git_reads_as_one_line(path: &[u8]) -> bool {
    !path.starts_with(b"\"") && !path.contains(&b'\n')
}

fn blobs_of(tree: &WorkTree, paths: &[&[u8]]) -> anyhow::Result<Vec<String>> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let mut input = tempfile::tempfile().context("cannot make a file of paths for git")?;
    let mut lines = paths.join(&b'\n');
    lines.push(b'\n');
    input
        .write_all(&lines)
        .and_then(|()| input.rewind())
        .context("cannot write the paths for git")?;
    let answer = tree.git(&["hash-object", "--stdin-paths"], None, Some(input))?;
    let blobs: Vec<String> = String::from_utf8_lossy(&answer)
        .lines()
        .map(str::to_owned)
        .collect();
    anyhow::ensure!(
        blobs.len() == paths.len(),
        "git hashed {} of {} files in {}",
        blobs.len(),
        paths.len(),
        tree.top
    );
    Ok(blobs)
}

pub fn blobs_now(tree: &WorkTree, places: &[&Path]) -> anyhow::Result<BTreeMap<PathBuf, String>> {
    let is_file = |place: &&&Path| {
        tree.folder()
            .join(place)
            .symlink_metadata()
            .is_ok_and(|there| there.is_file())
    };
    let files: Vec<&Path> = places.iter().filter(is_file).copied().collect();
    let names: Vec<&[u8]> = files
        .iter()
        .map(|file| file.as_os_str().as_bytes())
        .collect();
    let blobs = blobs_of(tree, &names)?;
    Ok(files
        .into_iter()
        .map(Path::to_path_buf)
        .zip(blobs)
        .collect())
}

pub fn differs(
    file: &Path,
    then: &Content,
    blob_now: Option<&String>,
    since: Timestamp,
) -> anyhow::Result<bool> {
    let now_there = file.symlink_metadata().is_ok();
    Ok(match then {
        Content::Deleted => now_there,
        _ if !now_there => true,
        Content::Blob(blob) => blob_now != Some(blob),
        Content::NotHashed => is_changed_after(file, since)?,
    })
}

pub fn differ_since(
    tree: &WorkTree,
    files: &[(&Path, &Content)],
    since: Timestamp,
) -> anyhow::Result<Vec<bool>> {
    let hashed: Vec<&Path> = files
        .iter()
        .filter(|(_, then)| matches!(then, Content::Blob(_)))
        .map(|(place, _)| *place)
        .collect();
    let blobs = blobs_now(tree, &hashed)?;
    files
        .iter()
        .map(|(place, then)| differs(&tree.folder().join(place), then, blobs.get(*place), since))
        .collect()
}

pub fn is_changed_after(path: &Path, at: Timestamp) -> anyhow::Result<bool> {
    let unread = || format!("cannot read when {} changed", path.display());
    let there = path.symlink_metadata().with_context(unread)?;
    let changed_at = there.ctime() * 1_000 + there.ctime_nsec() / 1_000_000;
    if changed_at > at.as_millisecond() {
        return Ok(true);
    }
    if there.is_dir() {
        for entry in path.read_dir().with_context(unread)? {
            if is_changed_after(&entry.with_context(unread)?.path(), at)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub fn was_there_at(path: &Path, at: Timestamp) -> bool {
    path.symlink_metadata()
        .and_then(|there| there.created())
        .ok()
        .and_then(|created| Timestamp::try_from(created).ok())
        .is_some_and(|created| created <= at)
}

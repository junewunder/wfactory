use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use wf::first_look::WorkTree;

use super::git::{Entry, Git, listed};
use super::there::There;
use super::{Move, MovedFile, Stays};
use crate::git::{baseline_of, keep_baseline};
use crate::kept::Locked;
use crate::look::Looker;
use crate::note;
use crate::on_disk::look_at;

const STAGING: &str = ".wf-move-out";
const IGNORES_ITSELF: &str = "*\n";
const CHANGED_MEANWHILE: &str =
    "it was changed while it was being moved, so both versions are kept";
const PLACE_IS_TAKEN: &str = "something else is in its place now";

struct Staged {
    dir: PathBuf,
}

impl Staged {
    fn of_the_head(git: &Git<'_>, moved: &Move, at_head: Vec<&Path>) -> anyhow::Result<Staged> {
        let staged = Staged {
            dir: moved.checkout.join(STAGING),
        };
        staged.clear()?;
        let cannot = || format!("cannot write {}", staged.dir.display());
        std::fs::create_dir(&staged.dir).with_context(cannot)?;
        std::fs::write(staged.dir.join(".gitignore"), IGNORES_ITSELF).with_context(cannot)?;
        std::fs::create_dir(staged.files()).with_context(cannot)?;
        let made = tempfile::tempdir().context("cannot make a folder for an index")?;
        let index = made.path().join("index");
        let apart = git.with_index(&index);
        apart.bytes(&["read-tree", "HEAD"])?;
        let into = format!("--prefix={STAGING}/files/");
        apart.told(
            &["checkout-index", &into, "-z", "--stdin"],
            &listed(at_head),
        )?;
        Ok(staged)
    }

    fn files(&self) -> PathBuf {
        self.dir.join("files")
    }

    fn clear(&self) -> anyhow::Result<()> {
        match std::fs::remove_dir_all(&self.dir) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            removed => removed.with_context(|| format!("cannot remove {}", self.dir.display())),
        }
    }
}

enum Next {
    IsRestored,
    Restore,
    Leave,
}

fn next(file: &MovedFile, now: &There, at_head: &There) -> Next {
    let was_only_taken_away = *now == There::Nothing;
    if now.is_the_same_to_git(at_head) {
        Next::IsRestored
    } else if *now == file.was || was_only_taken_away {
        Next::Restore
    } else {
        Next::Leave
    }
}

pub fn restore(moved: &mut Move, locked: &Locked<'_>) -> anyhow::Result<()> {
    let tree = WorkTree::around(&moved.checkout)
        .filter(|tree| tree.folder() == moved.checkout)
        .with_context(|| format!("{} is no work tree any more", moved.checkout.display()))?;
    Looker::now(locked, tree.clone())?;
    let git = Git::in_folder(&moved.checkout);
    let wanted = moved.paths();
    let at_head = git.entries_at("HEAD", &wanted)?;
    let staged = Staged::of_the_head(&git, moved, at_head.keys().map(PathBuf::as_path).collect())?;
    unstage(&git, moved)?;
    let top = &moved.checkout;
    let (come_back, go_away): (Vec<&MovedFile>, Vec<&MovedFile>) = moved
        .files
        .iter()
        .partition(|file| at_head.contains_key(&file.path.0));
    let mut stays = Vec::new();
    for file in go_away.into_iter().chain(come_back) {
        let path = &file.path.0;
        let wanted = There::at(&staged.files(), path)?;
        let why = match next(file, &There::at(top, path)?, &wanted) {
            Next::IsRestored => None,
            Next::Leave => Some(CHANGED_MEANWHILE),
            Next::Restore if wanted == There::Nothing => {
                remove(top, path)?;
                None
            }
            Next::Restore => (!is_put_back(top, path, &staged.files())?).then_some(PLACE_IS_TAKEN),
        };
        stays.extend(why.map(|why| Stays {
            path: file.path.clone(),
            why: why.to_owned(),
        }));
    }
    staged.clear()?;
    let mut restored = moved.paths();
    for stay in &stays {
        restored.remove(stay.path.0.as_path());
    }
    if let Some(mut baseline) = baseline_of(locked, &tree)? {
        baseline
            .files
            .retain(|file| !restored.contains(file.path.0.as_path()));
        keep_baseline(locked, &tree, &baseline)?;
    }
    note::changes_are_now_in(
        locked,
        &moved.session,
        (&moved.checkout, &moved.folder),
        &restored,
    )?;
    moved.stays.extend(stays);
    Ok(())
}

fn unstage(git: &Git<'_>, moved: &Move) -> anyhow::Result<()> {
    let wanted = moved.paths();
    let staged = git.entries_in_the_index(&wanted)?;
    let at_head = git.entries_at("HEAD", &wanted)?;
    let committed = git.entries_at(&moved.commit, &wanted)?;
    let blob = |entry: Option<&Entry>| entry.map(|entry| entry.blob.clone());
    let mut lines = Vec::new();
    for path in wanted {
        let (now, before) = (staged.get(path), at_head.get(path));
        let only_said_to_be_new = before.is_none() && now.is_some_and(Entry::is_empty);
        let is_the_sessions = blob(now) == blob(committed.get(path)) || only_said_to_be_new;
        if now == before || !is_the_sessions {
            continue;
        }
        let line = match (before, now) {
            (Some(before), _) => format!("{} {}\t", before.mode, before.blob),
            (None, Some(now)) => format!("0 {}\t", "0".repeat(now.blob.len())),
            (None, None) => continue,
        };
        lines.extend_from_slice(line.as_bytes());
        lines.extend_from_slice(path.as_os_str().as_bytes());
        lines.push(0);
    }
    if !lines.is_empty() {
        git.told(&["update-index", "-z", "--index-info"], &lines)?;
    }
    Ok(())
}

fn remove(top: &Path, path: &Path) -> anyhow::Result<()> {
    let file = top.join(path);
    std::fs::remove_file(&file).with_context(|| format!("cannot remove {}", file.display()))?;
    for folder in path.ancestors().skip(1) {
        let is_the_top = folder.as_os_str().is_empty();
        if is_the_top || std::fs::remove_dir(top.join(folder)).is_err() {
            break;
        }
    }
    Ok(())
}

fn is_put_back(top: &Path, path: &Path, staged: &Path) -> anyhow::Result<bool> {
    let mut folders: Vec<&Path> = path.ancestors().skip(1).collect();
    folders.reverse();
    for folder in folders {
        let folder = top.join(folder);
        match look_at(&folder)? {
            Some(there) if there.is_dir() => {}
            Some(_) => return Ok(false),
            None => std::fs::create_dir(&folder)
                .with_context(|| format!("cannot create {}", folder.display()))?,
        }
    }
    let file = top.join(path);
    let is_a_folder = look_at(&file)?.is_some_and(|there| there.is_dir());
    if is_a_folder && std::fs::remove_dir(&file).is_err() {
        return Ok(false);
    }
    std::fs::rename(staged.join(path), &file)
        .with_context(|| format!("cannot put back {}", file.display()))?;
    Ok(true)
}

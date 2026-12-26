use std::collections::HashSet;
use std::fs::Permissions;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

use super::Move;
use super::git::{Git, parts, path_of};
use super::there::There;

const STATUS: [&str; 4] = ["status", "--porcelain", "-z", "--untracked-files=all"];
const ONLY_NOT_WRITTEN_YET: &[u8] = b" D ";
const MUST_NOT_EXIST: &str = "";
const PERMISSION_BITS: u32 = 0o7777;
const REMOVE: [&str; 4] = ["worktree", "remove", "--force", "--force"];

fn reference(moved: &Move) -> String {
    format!("refs/heads/{}", moved.branch)
}

fn in_words(path: &Path) -> anyhow::Result<&str> {
    path.to_str().with_context(|| {
        format!(
            "{} is no text, so git cannot be asked for a work tree there",
            path.display()
        )
    })
}

pub fn commit_is_kept(moved: &Move) -> anyhow::Result<bool> {
    let kept = Git::in_folder(&moved.checkout).commit_at(&moved.commit)?;
    Ok(kept.is_some())
}

pub fn points_elsewhere(moved: &Move, tip: &str) -> anyhow::Error {
    let Move { branch, commit, .. } = moved;
    anyhow::anyhow!(
        "the branch {branch} now points at {tip}, and the changes were put in {commit}, so nothing more was changed in {}. Give that branch another name with git branch -m {branch} NAME, then run this again: it makes {branch} again",
        moved.checkout.display()
    )
}

pub fn make_branch(moved: &Move) -> anyhow::Result<String> {
    let git = Git::in_folder(&moved.checkout);
    let reference = reference(moved);
    let commit = &moved.commit;
    match git.commit_at(&reference)? {
        None => {
            git.bytes(&["update-ref", &reference, commit, MUST_NOT_EXIST])?;
            Ok(commit.clone())
        }
        Some(tip) if tip == *commit || git.is_reached_from(&tip, commit)? => Ok(tip),
        Some(tip) => Err(points_elsewhere(moved, &tip)),
    }
}

pub fn make_again_what_is_gone(moved: &Move) -> anyhow::Result<()> {
    let tip = make_branch(moved)?;
    if moved.folder.is_dir() && is_registered(moved)? {
        return Ok(());
    }
    add(moved)?;
    if tip != moved.commit {
        return Ok(());
    }
    if let Some(differs) = difference(moved)? {
        remove(moved)?;
        bail!(
            "nothing more was changed in {}: its new work tree was gone, and in the one made again {differs}. The changes are in {} on the branch {}. Run this again to try once more",
            moved.checkout.display(),
            moved.commit,
            moved.branch
        );
    }
    Ok(())
}

fn is_registered(moved: &Move) -> anyhow::Result<bool> {
    let listed =
        Git::in_folder(&moved.checkout).bytes(&["worktree", "list", "--porcelain", "-z"])?;
    let line = [b"worktree ", moved.folder.as_os_str().as_bytes()].concat();
    Ok(parts(&listed).any(|part| part == line))
}

fn holds_what_nobody_else_has(moved: &Move) -> anyhow::Result<bool> {
    let made = tempfile::tempdir().context("cannot make a folder for an index")?;
    let index = made.path().join("index");
    let there = Git::in_folder(&moved.folder);
    let apart = there.with_index(&index);
    apart.bytes(&["read-tree", &moved.commit])?;
    let status = apart.bytes(&STATUS)?;
    Ok(parts(&status).any(|entry| !entry.starts_with(ONLY_NOT_WRITTEN_YET)))
}

pub fn make(moved: &Move) -> anyhow::Result<Result<(), String>> {
    let folder = in_words(&moved.folder)?;
    if moved.folder.is_dir() && is_registered(moved)? {
        if difference(moved).is_ok_and(|differs| differs.is_none()) {
            return Ok(Ok(()));
        }
        if holds_what_nobody_else_has(moved)? {
            bail!(
                "{folder} was left half made, and a file there is in no commit: look at it, remove it with git worktree remove --force --force {folder}, then run this again"
            );
        }
    }
    add(moved)?;
    Ok(match difference(moved)? {
        None => Ok(()),
        Some(differs) => Err(differs),
    })
}

fn add(moved: &Move) -> anyhow::Result<()> {
    if is_registered(moved)? {
        remove(moved)?;
    }
    let folder = in_words(&moved.folder)?;
    Git::in_folder(&moved.checkout).bytes(&[
        "worktree",
        "add",
        "--quiet",
        folder,
        &moved.branch,
    ])?;
    for file in &moved.files {
        give_its_mode(&moved.folder, &file.path.0, &file.was)?;
    }
    Ok(())
}

fn remove(moved: &Move) -> anyhow::Result<()> {
    let folder = in_words(&moved.folder)?;
    Git::in_folder(&moved.checkout).bytes(&[REMOVE.as_slice(), &[folder]].concat())?;
    Ok(())
}

fn give_its_mode(folder: &Path, path: &Path, was: &There) -> anyhow::Result<()> {
    let There::File { mode: wanted, .. } = was else {
        return Ok(());
    };
    match There::at(folder, path)? {
        There::File { mode, .. } if mode != *wanted && !was.is_a_link() => {
            let file = folder.join(path);
            std::fs::set_permissions(&file, Permissions::from_mode(wanted & PERMISSION_BITS))
                .with_context(|| format!("cannot set the mode of {}", file.display()))
        }
        _ => Ok(()),
    }
}

fn difference(moved: &Move) -> anyhow::Result<Option<String>> {
    let there = Git::in_folder(&moved.folder);
    if there.commit_at("HEAD")?.as_ref() != Some(&moved.commit) {
        return Ok(Some(String::from("another commit is checked out")));
    }
    let answer = there.bytes(&[
        "diff-tree",
        "-r",
        "--name-only",
        "--no-renames",
        "-z",
        &moved.base,
        &moved.commit,
    ])?;
    let changed: HashSet<PathBuf> = parts(&answer).map(path_of).collect();
    let wanted = moved.paths();
    let missing = wanted.iter().find(|path| !changed.contains(**path));
    let foreign = changed.iter().find(|path| !wanted.contains(path.as_path()));
    if let Some(path) = missing {
        return Ok(Some(format!("{} has no change", path.display())));
    }
    if let Some(path) = foreign {
        return Ok(Some(format!(
            "{} is changed, which was not to move",
            path.display()
        )));
    }
    for file in &moved.files {
        if There::at(&moved.folder, &file.path.0)? != file.was {
            return Ok(Some(format!(
                "{} is not what it was in the shared checkout",
                file.path.0.display()
            )));
        }
    }
    let status = there.bytes(&STATUS)?;
    Ok((!status.is_empty()).then(|| {
        let first = parts(&status).next().unwrap_or_default();
        format!(
            "git finds a change that is in no commit: {}",
            String::from_utf8_lossy(first)
        )
    }))
}

pub fn take_back(moved: &Move) -> anyhow::Result<()> {
    remove(moved)?;
    Git::in_folder(&moved.checkout).bytes(&[
        "update-ref",
        "-d",
        &reference(moved),
        &moved.commit,
    ])?;
    Ok(())
}

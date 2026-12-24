use std::collections::HashSet;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use jiff::Timestamp;
use store::Store;
use tracker::{Content, FirstLook, FirstLooks, FoundChanged};

use super::content::path_in;
use super::work_tree::WorkTree;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tells {
    TheContentKept,
    TheChange,
    PerhapsAPart,
    None,
}

pub fn of(
    tree: &WorkTree,
    place: &Path,
    look: &FirstLook,
    found: &FoundChanged,
) -> anyhow::Result<Tells> {
    let commits = tree.commits_since(look.head.as_deref(), place)?;
    let took_in_content = commits.iter().any(|commit| commit.blob.is_some());
    let was_only_in_the_folder = found.untracked && !found.staged;
    let took_in_the_change = match &found.content {
        Content::Blob(kept) if commits.iter().any(|commit| commit.holds(kept)) => {
            return Ok(Tells::TheContentKept);
        }
        Content::Blob(_) => false,
        Content::Deleted => commits.iter().any(|commit| commit.blob.is_none()),
        Content::NotHashed => {
            took_in_content
                && was_only_in_the_folder
                && tree.in_head(place)?.contains(place.as_os_str().as_bytes())
        }
    };
    Ok(if took_in_the_change {
        Tells::TheChange
    } else if took_in_content {
        Tells::PerhapsAPart
    } else {
        Tells::None
    })
}

pub fn is_kept_on_a_branch(
    tree: &WorkTree,
    place: &Path,
    look: &FirstLook,
    found: &FoundChanged,
) -> anyhow::Result<bool> {
    let Content::Blob(kept) = &found.content else {
        return Ok(false);
    };
    let heads = tree.heads_since(look.looked_at)?;
    let commits = tree.commits_of(&heads, look.head.as_deref(), place)?;
    for commit in commits.iter().filter(|commit| commit.holds(kept)) {
        if tree.is_on_a_branch(&commit.id)? {
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Noted {
    WhatIsClean,
    NothingWhileWorkMayBeSetAside,
}

pub fn note_what_is_clean(
    store: &mut Store,
    tree: &WorkTree,
    look: &FirstLook,
    head: &str,
    at: Timestamp,
) -> anyhow::Result<Noted> {
    let mut paths = tracker::not_seen_committed(store.sql()?, look.id)?;
    if paths.is_empty() {
        return Ok(Noted::WhatIsClean);
    }
    if tree.may_hold_work_aside(look.looked_at)? {
        return Ok(Noted::NothingWhileWorkMayBeSetAside);
    }
    let committed = tree.committed_differently(look.head.as_deref(), head)?;
    paths.retain(|path| committed.contains(path));
    if !paths.is_empty() {
        let uncommitted = Uncommitted::in_all_of(tree)?;
        paths.retain(|path| !uncommitted.holds(path));
    }
    FirstLooks::new(store).keep_seen_committed(look.id, &paths, head, at)?;
    Ok(Noted::WhatIsClean)
}

struct Uncommitted(HashSet<Vec<u8>>);

impl Uncommitted {
    fn in_all_of(tree: &WorkTree) -> anyhow::Result<Uncommitted> {
        let entries = tree.status(None)?;
        let paths = entries.iter().map(|entry| Ok(path_in(entry)?.to_vec()));
        Ok(Uncommitted(paths.collect::<anyhow::Result<_>>()?))
    }

    fn holds(&self, path: &[u8]) -> bool {
        let mut ends_of_folders = (0..path.len()).filter(|nth| path[*nth] == b'/');
        self.0.contains(path) || ends_of_folders.any(|end| self.0.contains(&path[..=end]))
    }
}

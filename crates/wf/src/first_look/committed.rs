use std::collections::HashSet;

use jiff::Timestamp;
use store::Store;
use tracker::{Content, FirstLook, FirstLooks, FoundChanged};

use super::content::path_in;
use super::work_tree::{Committed, WorkTree};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tells {
    AllOfIt,
    PerhapsAPart,
    None,
}

pub fn of(found: &FoundChanged, commits: &[Committed]) -> Tells {
    let took_in_content = commits.iter().any(|commit| commit.blob.is_some());
    let was_only_in_the_folder = found.untracked && !found.staged;
    let took_in_all = match &found.content {
        Content::Deleted => commits.iter().any(|commit| commit.blob.is_none()),
        _ if was_only_in_the_folder => took_in_content,
        Content::Blob(kept) => commits
            .iter()
            .any(|commit| commit.blob.as_ref() == Some(kept)),
        Content::NotHashed => false,
    };
    if took_in_all {
        Tells::AllOfIt
    } else if took_in_content {
        Tells::PerhapsAPart
    } else {
        Tells::None
    }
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

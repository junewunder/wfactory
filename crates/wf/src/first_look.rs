mod committed;
mod content;
mod looked_in;
mod reached;
mod work_tree;

use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use anyhow::Context;
use tracker::{Content, FirstLook, FirstLooks, FoundChanged, Looked};

use crate::commands::{DATABASE_FILE, open_store};
use crate::hand::Hand;
use crate::hook::{Answer, App, Event, Handler, Moment, StartedBy};
use crate::opened::Opened;

use committed::{Noted, Tells};
use looked_in::LookedIn;
use work_tree::WorkTree;

pub const HANDLER: Handler = Handler::WithoutStore(look_first);

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display, strum::IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum ChangedBefore {
    No,
    AndUntouchedSince,
    AndSince,
    NotKnown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keeps {
    AllItFinds,
    OnlyACleanTree,
}

fn look_first(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let Some(opened) = Opened::by_a_hook(event) else {
        return Ok(Answer::Nothing);
    };
    let keeps = match &event.moment {
        Moment::SessionStarts(_) | Moment::BeforeTool(_) => Keeps::AllItFinds,
        Moment::AfterTool { call, .. } if event.app.shell_command(call).is_some() => {
            Keeps::OnlyACleanTree
        }
        _ => return Ok(Answer::Nothing),
    };
    let nothing_done_yet = event.moment == Moment::SessionStarts(StartedBy::New);
    let Some(mut looked_in) = LookedIn::of(hand.state_dir(), event, nothing_done_yet)? else {
        return Ok(Answer::Nothing);
    };
    let mut new_here = Vec::new();
    let mut watched = Vec::new();
    for tree in reached::trees(event, looked_in.repository()) {
        if looked_in.is_first_in(&tree)? {
            new_here.push(tree);
        } else if looked_in.watched(&tree).is_some() {
            watched.push(tree);
        }
    }
    for tree in &new_here {
        let at = hand.now();
        let head = tree.head()?;
        let found = content::uncommitted_in(tree)?;
        if keeps == Keeps::OnlyACleanTree && !found.is_empty() {
            tracing::info!(name: "first_look.too_late", work_tree = tree.top, found = found.len(), "first_look.too_late");
            continue;
        }
        let is_clean = found.is_empty();
        looked_in.set_aside(&Looked {
            work_tree: tree.top.clone(),
            head: head.clone(),
            found,
            at,
        })?;
        if !is_clean {
            looked_in.watch(tree, head)?;
        }
    }
    let set_aside = looked_in.looks_set_aside();
    if !set_aside.is_empty() {
        let mut store = open_store(hand.state_dir(), hand.now())?.reporting_moves();
        let session = opened.recorded_in(&mut store, hand.root().ok(), hand.now())?;
        for file in set_aside {
            FirstLooks::new(&mut store).keep_the_first(session, &looked_in::read(&file)?)?;
            std::fs::remove_file(&file)
                .with_context(|| format!("cannot remove {}", file.display()))?;
        }
    }
    for tree in &watched {
        note_commits(event, hand, &mut looked_in, tree)?;
    }
    Ok(Answer::Nothing)
}

fn note_commits(
    event: &Event,
    hand: &Hand<'_, ()>,
    looked_in: &mut LookedIn,
    tree: &WorkTree,
) -> anyhow::Result<()> {
    let head = tree.head()?;
    let has_moved = looked_in
        .watched(tree)
        .is_some_and(|watched| watched.head != head);
    let Some(head) = head.filter(|_| has_moved) else {
        return Ok(());
    };
    let mut store = open_store(hand.state_dir(), hand.now())?.reporting_moves();
    let app = event.app.to_string();
    let Some(look) = tracker::first_look(store.sql()?, &app, &event.session, &tree.top)? else {
        return Ok(());
    };
    match committed::note_what_is_clean(&mut store, tree, &look, &head, hand.now())? {
        Noted::WhatIsClean => looked_in.watch(tree, Some(head)),
        Noted::NothingWhileWorkMayBeSetAside => Ok(()),
    }
}

pub fn changed_before<S>(
    hand: &Hand<'_, S>,
    app: App,
    session: &str,
    path: &Path,
) -> anyhow::Result<ChangedBefore> {
    anyhow::ensure!(
        path.is_absolute(),
        "{} is a relative path, and a hook does not run in its session's folder: join it to the event's folder first",
        path.display()
    );
    let Some((tree, place)) = work_tree::holding(path) else {
        return Ok(ChangedBefore::NotKnown);
    };
    if !hand.state_dir().join(DATABASE_FILE).exists() {
        return Ok(ChangedBefore::NotKnown);
    }
    let store = open_store(hand.state_dir(), hand.now())?.reporting_moves();
    let sql = store.sql()?;
    let Some(look) = tracker::first_look(sql, &app.to_string(), session, &tree.top)? else {
        return Ok(ChangedBefore::NotKnown);
    };
    let is_folder = work_tree::is_folder(&tree.folder().join(&place));
    if let Some(found) = tracker::found_changed(sql, look.id, place.as_os_str().as_bytes())? {
        let seen_committed = tracker::seen_committed(sql, look.id, &found.path)?;
        return since(&tree, &place, &look, &found, seen_committed);
    }
    for folder in place.ancestors() {
        let itself = folder == place;
        if folder.as_os_str().is_empty() || (itself && !is_folder) {
            continue;
        }
        if tracker::found_changed(sql, look.id, &as_a_folder(folder))?.is_some() {
            return since_in_a_folder(&tree, &place, itself, &look);
        }
    }
    if is_folder && tracker::any_found_below(sql, look.id, &as_a_folder(&place))? {
        return Ok(ChangedBefore::NotKnown);
    }
    Ok(ChangedBefore::No)
}

fn as_a_folder(path: &Path) -> Vec<u8> {
    let mut bytes = path.as_os_str().as_bytes().to_vec();
    if !bytes.is_empty() {
        bytes.push(b'/');
    }
    bytes
}

fn since(
    tree: &WorkTree,
    place: &Path,
    look: &FirstLook,
    found: &FoundChanged,
    seen_committed: bool,
) -> anyhow::Result<ChangedBefore> {
    if !tree.is_uncommitted(place)? {
        return Ok(ChangedBefore::No);
    }
    let history_tells = committed::of(tree, place, look, found)?;
    if history_tells == Tells::TheContentKept {
        return Ok(ChangedBefore::No);
    }
    let file = tree.folder().join(place);
    let now_there = file.symlink_metadata().is_ok();
    let changed = match &found.content {
        Content::Deleted => now_there,
        _ if !now_there => true,
        Content::Blob(blob) => content::blob_of(tree, place)?.as_ref() != Some(blob),
        Content::NotHashed => content::is_changed_after(&file, look.looked_at)?,
    };
    if !changed {
        return Ok(ChangedBefore::AndUntouchedSince);
    }
    let is_committed = seen_committed
        || history_tells == Tells::TheChange
        || committed::is_kept_on_a_branch(tree, place, look, found)?;
    Ok(if is_committed {
        ChangedBefore::No
    } else if history_tells == Tells::PerhapsAPart {
        ChangedBefore::NotKnown
    } else {
        ChangedBefore::AndSince
    })
}

fn since_in_a_folder(
    tree: &WorkTree,
    place: &Path,
    is_the_folder: bool,
    look: &FirstLook,
) -> anyhow::Result<ChangedBefore> {
    let uncommitted = tree.status(Some(place))?;
    if uncommitted.is_empty() {
        return Ok(ChangedBefore::No);
    }
    let file = tree.folder().join(place);
    let now_there = file.symlink_metadata().is_ok();
    if now_there && !content::is_changed_after(&file, look.looked_at)? {
        return Ok(ChangedBefore::AndUntouchedSince);
    }
    let mut commits = tree.commits_since(look.head.as_deref(), place)?;
    commits.retain(|commit| commit.blob.is_some());
    let in_head = tree.in_head(place)?;
    let mut all_committed = true;
    for entry in &uncommitted {
        let path = content::path_in(entry)?;
        all_committed &= in_head.contains(path) && commits.iter().any(|commit| commit.path == path);
    }
    if all_committed {
        return Ok(ChangedBefore::No);
    }
    if !now_there {
        return Ok(ChangedBefore::NotKnown);
    }
    let was_there = if is_the_folder {
        commits.is_empty()
    } else {
        content::was_there_at(&file, look.looked_at)
    };
    Ok(if was_there {
        ChangedBefore::AndSince
    } else {
        ChangedBefore::NotKnown
    })
}

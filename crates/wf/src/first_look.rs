mod content;
mod looked_in;
mod reached;
pub(crate) mod work_tree;

use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use anyhow::Context;
use tracker::{Content, FirstLook, FirstLooks, FoundChanged, Looked};

use crate::commands::{DATABASE_FILE, open_store};
use crate::hand::Hand;
use crate::hook::{Answer, App, Event, Handler, Moment, StartedBy};
use crate::opened::Opened;

use looked_in::LookedIn;
use work_tree::Committed;
pub use work_tree::{WorkTree, holding as work_tree_holding};

pub const HANDLER: Handler = Handler::WithoutStore(look_first);

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display, strum::IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum ChangedBefore {
    No,
    AndUntouchedSince,
    AndSince,
    NotKnown,
}

fn look_first(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let Some(opened) = Opened::by_a_hook(event) else {
        return Ok(Answer::Nothing);
    };
    let is_too_late = match &event.moment {
        Moment::SessionStarts(_) | Moment::BeforeTool(_) => false,
        Moment::AfterTool { call, .. } if event.app.shell_command(call).is_some() => true,
        _ => return Ok(Answer::Nothing),
    };
    let nothing_done_yet = event.moment == Moment::SessionStarts(StartedBy::New);
    let Some(mut looked_in) = LookedIn::of(hand.state_dir(), event, nothing_done_yet, hand.now())?
    else {
        return Ok(Answer::Nothing);
    };
    let mut new_here = Vec::new();
    for tree in reached::trees(event, looked_in.repository()) {
        if looked_in.is_first_in(&tree)? {
            new_here.push(tree);
        }
    }
    for tree in &new_here {
        if is_too_late {
            tracing::info!(name: "first_look.too_late", work_tree = tree.top, "first_look.too_late");
            continue;
        }
        let at = hand.now();
        let head = tree.head()?;
        let found = content::uncommitted_in(tree)?;
        let may_miss_some = tree.index_or_head_is_written_since(looked_in.since())?;
        looked_in.set_aside(&Looked {
            work_tree: tree.top.clone(),
            head,
            found,
            may_miss_some,
            at,
        })?;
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
    Ok(Answer::Nothing)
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
    if let Some(found) = tracker::found_changed(sql, look.id, place.as_os_str().as_bytes())? {
        return since(&tree, &place, &look, &found);
    }
    for folder in place.ancestors() {
        if folder.as_os_str().is_empty() {
            continue;
        }
        if tracker::found_changed(sql, look.id, &as_a_folder(folder))?.is_some() {
            return since_in_a_folder(&tree, &place, folder == place, &look);
        }
    }
    if tracker::any_found_below(sql, look.id, &as_a_folder(&place))? {
        return Ok(ChangedBefore::NotKnown);
    }
    Ok(if look.may_miss_some {
        ChangedBefore::NotKnown
    } else {
        ChangedBefore::No
    })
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
) -> anyhow::Result<ChangedBefore> {
    if !tree.is_uncommitted(place)? || is_committed_since(tree, place, look, found)? {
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
    Ok(if changed {
        ChangedBefore::AndSince
    } else {
        ChangedBefore::AndUntouchedSince
    })
}

fn is_committed_since(
    tree: &WorkTree,
    place: &Path,
    look: &FirstLook,
    found: &FoundChanged,
) -> anyhow::Result<bool> {
    let kept = match &found.content {
        Content::Blob(blob) => Committed::Blob(blob.clone()),
        Content::Deleted => Committed::Deletion,
        Content::NotHashed => return Ok(false),
    };
    let committed = tree.committed_since(look.head.as_deref(), look.looked_at, place)?;
    Ok(committed.contains(&kept))
}

fn since_in_a_folder(
    tree: &WorkTree,
    place: &Path,
    is_the_folder: bool,
    look: &FirstLook,
) -> anyhow::Result<ChangedBefore> {
    if !tree.is_uncommitted(place)? {
        return Ok(ChangedBefore::No);
    }
    let file = tree.folder().join(place);
    let now_there = file.symlink_metadata().is_ok();
    if now_there && !content::is_changed_after(&file, look.looked_at)? {
        return Ok(ChangedBefore::AndUntouchedSince);
    }
    Ok(
        if is_the_folder || content::was_there_at(&file, look.looked_at) {
            ChangedBefore::AndSince
        } else {
            ChangedBefore::NotKnown
        },
    )
}

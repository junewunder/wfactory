mod heard;
mod open;
mod words;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use wf::first_look::{WorkTree, work_tree_holding};
use wf::hook::{Answer, Event, Handler, Moment, StateDir};
use wf::{Factory, Hand};

use crate::git::{StillUncommitted, uncommitted_among};
use crate::kept::Folder;
use crate::note::{Note, Notes, Session};
use crate::{changed_by_this_call, is_of_a_lane, looks_after, register};

pub use self::heard::{Heard, SHARED};
use self::open::others_open_beside;
use self::words::{SharedFile, told};

pub const SHARED_FILES: &str = "files two sessions change";

pub fn tells_of_shared_files(factory: Factory) -> Factory {
    register(factory).on_hook_where(
        SHARED_FILES,
        is_concerned_by,
        Handler::WithoutStore(tell_both),
    )
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct File {
    work_tree: PathBuf,
    path: PathBuf,
}

struct Pair {
    file: File,
    other: Session,
    other_changed_at: Timestamp,
    own_change_at: Option<Timestamp>,
}

impl Pair {
    fn first_change_at(&self) -> Timestamp {
        self.own_change_at
            .map_or(self.other_changed_at, |own| own.min(self.other_changed_at))
    }
}

fn is_concerned_by(event: &Event, state_dir: &StateDir) -> bool {
    if is_of_a_lane(event) {
        return false;
    }
    let is_waited_for = || {
        state_dir
            .find()
            .and_then(|dir| Heard::read(&Folder::of(&dir), &Session::of(event)))
            .map_or(true, |heard| heard.has_some_waiting())
    };
    match &event.moment {
        Moment::BeforeTool(call) => !event.app.edited_files(call).is_empty() || is_waited_for(),
        Moment::AfterTool { .. } => looks_after(event) || is_waited_for(),
        _ => false,
    }
}

fn tell_both(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    if is_of_a_lane(event) {
        return Ok(Answer::Nothing);
    }
    let session = Session::of(event);
    let can_be_told = event.agent_can_be_told_now();
    let touched = touched_by(event, hand)?;
    let folder = Folder::of(hand.state_dir());
    let heard = Heard::read(&folder, &session)?;
    let waiting = heard.waiting();
    if touched.is_empty() && (waiting.is_empty() || !can_be_told) {
        return Ok(Answer::Nothing);
    }

    let notes = Notes::in_state(hand.state_dir());
    let mut others: Vec<Note> = Vec::new();
    for other in others_open_beside(hand.state_dir(), &session)? {
        others.extend(notes.of(&other)?);
    }
    let own = notes.of(&session)?;
    let mut pairs = pairs_of(&touched, &others);
    for (other, file) in &waiting {
        let is_known = |pair: &Pair| pair.other == *other && pair.file == *file;
        if pairs.iter().any(is_known) {
            continue;
        }
        let its = others.iter().find(|note| note.session == *other);
        let theirs = its.and_then(|note| change_at(note, file));
        let own = own.as_ref().and_then(|note| change_at(note, file));
        if let (Some(theirs), Some(own)) = (theirs, own) {
            pairs.push(Pair {
                file: file.clone(),
                other: other.clone(),
                other_changed_at: theirs,
                own_change_at: Some(own),
            });
        }
    }
    let pairs = still_uncommitted(pairs)?;

    if pairs.is_empty() && waiting.is_empty() {
        return Ok(Answer::Nothing);
    }
    let mut news: Vec<Pair> = Vec::new();
    {
        let locked = folder.lock()?;
        let mut heard = Heard::read(&folder, &session)?;
        for (other, file) in &waiting {
            let stands = |pair: &Pair| pair.other == *other && pair.file == *file;
            if !pairs.iter().any(stands) {
                heard.settle(other, file)?;
            }
        }
        for pair in pairs {
            let has_changed_it_now =
                pair.own_change_at.is_some() && touched.contains_key(&pair.file);
            if has_changed_it_now {
                let mut others = Heard::read(&folder, &pair.other)?;
                if others.wait_to_tell(&session, &pair.file)? {
                    others.keep(&locked)?;
                }
            }
            let is_news = heard.wait_to_tell(&pair.other, &pair.file)?
                || heard.is_waiting(&pair.other, &pair.file);
            if is_news && can_be_told && !locked.keeps_nothing_of(&session.id) {
                heard.tell(&pair.other, &pair.file)?;
                news.push(pair);
            }
        }
        heard.keep(&locked)?;
    }
    if news.is_empty() {
        return Ok(Answer::Nothing);
    }
    let here = WorkTree::around(&event.folder);
    let shared = news.into_iter().map(|pair| SharedFile {
        name: name_of(&pair.file, here.as_ref()),
        other: pair.other,
        changed_at: pair.other_changed_at,
    });
    Ok(Answer::ForAgent(told(shared.collect(), hand.now())))
}

fn touched_by(
    event: &Event,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<BTreeMap<File, Option<Timestamp>>> {
    let mut touched: BTreeMap<File, Option<Timestamp>> = BTreeMap::new();
    match &event.moment {
        Moment::BeforeTool(call) if event.agent_can_be_told_now() => {
            for edited in event.app.edited_files(call) {
                if let Some((tree, path)) = work_tree_holding(&event.folder.join(edited)) {
                    let work_tree = tree.folder().to_path_buf();
                    touched.insert(File { work_tree, path }, None);
                }
            }
        }
        Moment::AfterTool { .. } if looks_after(event) => {
            for changed in changed_by_this_call(event, hand)? {
                if changed.is_most_likely_its() {
                    let at = Some(changed.at);
                    let (work_tree, path) = (changed.work_tree, changed.path);
                    let last = touched.entry(File { work_tree, path }).or_default();
                    *last = at.max(*last);
                }
            }
        }
        _ => {}
    }
    Ok(touched)
}

fn change_at(note: &Note, file: &File) -> Option<Timestamp> {
    note.last_likely_change_of(&file.work_tree, &file.path)
        .map(|changed| changed.at)
}

fn pairs_of(touched: &BTreeMap<File, Option<Timestamp>>, others: &[Note]) -> Vec<Pair> {
    let mut pairs = Vec::new();
    for (file, own_change_at) in touched {
        for other in others {
            if let Some(other_changed_at) = change_at(other, file) {
                pairs.push(Pair {
                    file: file.clone(),
                    other: other.session.clone(),
                    other_changed_at,
                    own_change_at: *own_change_at,
                });
            }
        }
    }
    pairs
}

fn still_uncommitted(pairs: Vec<Pair>) -> anyhow::Result<Vec<Pair>> {
    let mut by_tree: BTreeMap<PathBuf, Vec<Pair>> = BTreeMap::new();
    for pair in pairs {
        let of_the_tree = by_tree.entry(pair.file.work_tree.clone()).or_default();
        of_the_tree.push(pair);
    }
    let mut still = Vec::new();
    for (top, pairs) in by_tree {
        let first_change = pairs.iter().map(Pair::first_change_at).min();
        let tree = WorkTree::around(&top).filter(|tree| tree.folder() == top);
        let (Some(tree), Some(first_change)) = (tree, first_change) else {
            continue;
        };
        let files: BTreeSet<&Path> = pairs.iter().map(|pair| pair.file.path.as_path()).collect();
        let uncommitted: Vec<StillUncommitted> = uncommitted_among(&tree, &files, first_change)?;
        still.extend(pairs.into_iter().filter(|pair| {
            let mut uncommitted = uncommitted.iter();
            uncommitted.any(|file| file.holds(&pair.file.path, pair.first_change_at()))
        }));
    }
    Ok(still)
}

fn name_of(file: &File, here: Option<&WorkTree>) -> String {
    let is_here = here.is_some_and(|here| here.folder() == file.work_tree);
    let shown = if is_here {
        file.path.clone()
    } else {
        file.work_tree.join(&file.path)
    };
    shown.display().to_string()
}

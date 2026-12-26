use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use lane::{SUBMIT_TOOL, Submitted, served_name};
use serde::{Deserialize, Serialize};
use together::{Changed, Notes, Session, Whose};
use wf::first_look::WorkTree;
use wf::hook::{Event, Moment};

use super::{By, Called, Heard, Judged, paths, that_may_apply, those_called_for};
use crate::guide::Guide;
use crate::personal::ForSession;

pub const KEY: &str = "finished";
const FORM: &str = "finished = { changed = [\"web/**\"], untouched = [\"mobile/**\"] }";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finished {
    pub changed: Vec<String>,
    pub untouched: Vec<String>,
}

pub fn read(written: toml::Value, faults: &mut Vec<String>) -> Option<Finished> {
    let read = written.try_into::<Finished>().ok();
    let Some(finished) = read.filter(|it| !it.changed.is_empty() && !it.untouched.is_empty())
    else {
        faults.push(format!(
            "its {KEY} is not two lists of globs with something in each: write {FORM}"
        ));
        return None;
    };
    for (list, globs) in [
        ("changed", &finished.changed),
        ("untouched", &finished.untouched),
    ] {
        let wrong = globs.iter().filter_map(|glob| paths::fault(glob));
        faults.extend(wrong.map(|why| format!("in {list} of {KEY}, {why}")));
    }
    Some(finished)
}

pub fn is_the_moment(event: &Event) -> bool {
    match &event.moment {
        Moment::Stops { held_before, .. } => !held_before && event.step.is_none(),
        Moment::BeforeTool(call) => {
            call.tool == served_name(SUBMIT_TOOL)
                && call.input["outcome"] == Submitted::Done.stored()
        }
        _ => false,
    }
}

pub fn called_for(event: &Event, state_dir: &Path) -> anyhow::Result<Vec<Called>> {
    if !is_the_moment(event) {
        return Ok(Vec::new());
    }
    let Some(note) = Notes::in_state(state_dir).of(&Session::of(event))? else {
        return Ok(Vec::new());
    };
    let Some(own) = paths::own_tree().filter(|_| !note.changed.is_empty()) else {
        return Ok(Vec::new());
    };
    let mut by_top: BTreeMap<&Path, Vec<&Changed>> = BTreeMap::new();
    for changed in &note.changed {
        by_top.entry(&changed.work_tree).or_default().push(changed);
    }
    let by_tree: Vec<(WorkTree, Vec<&Changed>)> = by_top
        .into_iter()
        .filter_map(|(top, changed)| Some((WorkTree::around(top)?, changed)))
        .filter(|(tree, _)| tree.repository == own.repository)
        .collect();
    Ok(called_for_by_what_was_changed(
        &by_tree,
        &ForSession::at(event.step),
    ))
}

fn called_for_by_what_was_changed(
    by_tree: &[(WorkTree, Vec<&Changed>)],
    own: &ForSession,
) -> Vec<Called> {
    let everywhere: Vec<PathBuf> = by_tree
        .iter()
        .flat_map(|(_, changed)| changed)
        .map(|changed| changed.path.clone())
        .collect();
    let mut called = Vec::new();
    for (tree, changed) in by_tree {
        let its: Vec<PathBuf> = changed
            .iter()
            .filter(|changed| !matches!(changed.whose, Whose::OneOf(_)))
            .map(|changed| changed.path.clone())
            .collect();
        let guides = that_may_apply(own, tree.folder(), its.iter().map(PathBuf::as_path));
        let heard = Heard::Finish {
            changed: its,
            everywhere: everywhere.clone(),
        };
        called.extend(those_called_for(guides, |guide| judge(guide, &heard)));
    }
    called
}

pub fn judge(guide: &Guide, heard: &Heard) -> Judged {
    let (
        Some(finished),
        Heard::Finish {
            changed,
            everywhere,
        },
    ) = (&guide.finished, heard)
    else {
        return Judged::HasNoSuchCue;
    };
    let distance_to = paths::distance_to(guide.folder(), &finished.changed);
    let is_counterpart = paths::matching(guide.folder(), &finished.untouched);
    let its = changed.iter().map(PathBuf::as_path);
    let Some((distance, path)) = paths::closest(its, distance_to) else {
        return Judged::DoesNot(format!(
            "no file under {} was changed",
            finished.changed.join(", ")
        ));
    };
    match everywhere.iter().find(|path| is_counterpart(path)) {
        Some(touched) => Judged::DoesNot(format!("{} was changed too", touched.display())),
        None => Judged::Calls {
            by: By::Finish(path.to_path_buf()),
            distance,
        },
    }
}

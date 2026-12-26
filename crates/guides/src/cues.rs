pub mod commands;
pub mod failed;
pub mod finished;
pub mod paths;
pub mod ran;
pub mod reads;
pub mod uses;
pub mod words;

use std::cmp::Reverse;
use std::path::{Path, PathBuf};

use wf::first_look::WorkTree;
use wf::hook::{Event, Moment};

use crate::checkout;
use crate::guide::Guide;
use crate::personal::ForSession;

pub use self::commands::Started;
pub use self::reads::Read;
pub use self::uses::Files;
pub use self::words::Typed;

pub struct Kind {
    pub key: &'static str,
    pub fault: fn(&str) -> Option<String>,
    pub may_call: fn(&Event) -> bool,
    pub called_for: fn(&Event) -> anyhow::Result<Vec<Called>>,
    pub reaches_a_lane: bool,
    pub is_called_for_by_edits: bool,
    pub is_called_for_by_commands_of_a_lane: bool,
    pub judge: fn(&Guide, &Heard) -> Judged,
}

pub enum Heard {
    Edit {
        path: PathBuf,
        files: Files,
    },
    Command {
        text: String,
        changes: Vec<PathBuf>,
        ignored: Vec<PathBuf>,
        started: Vec<Started>,
        read: Vec<Read>,
        files: Files,
    },
    Read(Read),
    Request(Typed),
    Finish {
        changed: Vec<PathBuf>,
        everywhere: Vec<PathBuf>,
    },
}

pub enum Judged {
    HasNoSuchCue,
    Calls { by: By, distance: Distance },
    DoesNot(String),
}

pub struct Called {
    pub guide: Guide,
    pub by: By,
    pub distance: Distance,
    pub told: Told,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Distance {
    pub parts_left_open: usize,
    pub said_of_those: Reverse<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Told {
    ClosestFirst,
    AfterThoseInTheOrderCalled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum By {
    Path(PathBuf),
    Finish(PathBuf),
    Words(String),
    Command(String),
    Read(PathBuf),
    Question,
    Failure(String),
    Uses {
        package: String,
        version_is_not_known: bool,
    },
}

pub const KINDS: &[Kind] = &[
    paths::KIND,
    words::KIND,
    commands::KIND,
    reads::KIND,
    uses::KIND,
];

impl Called {
    pub fn as_told(&self) -> String {
        let guide = self.guide.as_told();
        match &self.by {
            By::Uses {
                package,
                version_is_not_known: true,
            } => format!("{guide}\n\n{}", uses::note_on(package)),
            _ => guide,
        }
    }
}

pub fn judge(guide: &Guide, heard: &Heard) -> Judged {
    let of_kinds = KINDS.iter().map(|kind| (kind.judge)(guide, heard));
    let mut reasons = Vec::new();
    for judged in of_kinds.chain([finished::judge(guide, heard)]) {
        match judged {
            calls @ Judged::Calls { .. } => return calls,
            Judged::DoesNot(why) => reasons.push(why),
            Judged::HasNoSuchCue => {}
        }
    }
    if reasons.is_empty() {
        return Judged::HasNoSuchCue;
    }
    Judged::DoesNot(reasons.join("; "))
}

pub fn can_be_judged(guide: &Guide) -> bool {
    guide.finished.is_some() || guide.every_cue().next().is_some()
}

pub fn reaches_a_lane(guide: &Guide) -> bool {
    guide.finished.is_some() || has_a_cue_of(guide, |kind| kind.reaches_a_lane)
}

pub fn an_edit_may_call(guide: &Guide) -> bool {
    guide.finished.is_some() || has_a_cue_of(guide, |kind| kind.is_called_for_by_edits)
}

pub fn a_command_of_a_lane_may_call(guide: &Guide) -> bool {
    guide.finished.is_some() || has_a_cue_of(guide, |kind| kind.is_called_for_by_commands_of_a_lane)
}

fn has_a_cue_of(guide: &Guide, is_wanted: impl Fn(&Kind) -> bool) -> bool {
    KINDS
        .iter()
        .any(|kind| is_wanted(kind) && !guide.called_for_by(kind.key).is_empty())
}

fn those_called_for(
    guides: impl IntoIterator<Item = Guide>,
    judge: impl Fn(&Guide) -> Judged,
) -> Vec<Called> {
    guides
        .into_iter()
        .filter_map(|guide| match judge(&guide) {
            Judged::Calls { by, distance } => Some(Called {
                guide,
                by,
                distance,
                told: Told::ClosestFirst,
            }),
            Judged::HasNoSuchCue | Judged::DoesNot(_) => None,
        })
        .collect()
}

fn is_a_prompt_of_a_lane(event: &Event) -> bool {
    matches!(event.moment, Moment::PromptSent { .. })
        && (event.step.is_some() || std::env::var_os(lane::WF_UNIT).is_some())
}

pub fn may_call(event: &Event) -> bool {
    !is_a_prompt_of_a_lane(event) && KINDS.iter().any(|kind| (kind.may_call)(event))
}

pub fn called_for(event: &Event) -> anyhow::Result<Vec<Called>> {
    if is_a_prompt_of_a_lane(event) {
        return Ok(Vec::new());
    }
    called_for_in_an_opened_session(event)
}

pub fn called_for_in_an_opened_session(event: &Event) -> anyhow::Result<Vec<Called>> {
    let mut called = Vec::new();
    for kind in KINDS {
        called.extend((kind.called_for)(event)?);
    }
    Ok(called)
}

pub fn that_stop(event: &Event, may_stop_edits: &[&str]) -> Vec<Called> {
    let mut called = commands::called_for_before_it_runs(event);
    called.extend(paths::called_for_before_it_is_made(event));
    called.retain(|called| called.guide.stops_a_call(may_stop_edits));
    called
}

pub fn called_for_by_changes(event: &Event, top: &Path, changed: &[&Path]) -> Vec<Called> {
    paths::called_for_by_changes(event, top, changed)
}

fn that_may_apply<'p>(
    own: &ForSession,
    top: &Path,
    paths: impl IntoIterator<Item = &'p Path>,
) -> Vec<Guide> {
    let mut guides = checkout::above(top, paths);
    if let Some(tree) = WorkTree::around(top) {
        guides.extend(own.beside(&tree));
    }
    guides
}

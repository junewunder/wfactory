pub mod failed;
pub mod finished;
pub mod paths;
pub mod words;

use std::path::{Path, PathBuf};

use wf::hook::{Event, Moment};

use crate::guide::Guide;

pub use self::words::Typed;

pub struct Kind {
    pub key: &'static str,
    pub fault: fn(&str) -> Option<String>,
    pub may_call: fn(&Event) -> bool,
    pub called_for: fn(&Event) -> anyhow::Result<Vec<Called>>,
    pub reaches_a_lane: bool,
    pub is_called_for_by_edits: bool,
    pub judge: fn(&Guide, &Heard) -> Judged,
}

pub enum Heard {
    Edit(PathBuf),
    Command {
        text: String,
        changes: Vec<PathBuf>,
        ignored: Vec<PathBuf>,
    },
    Request(Typed),
    Finish {
        changed: Vec<PathBuf>,
        everywhere: Vec<PathBuf>,
    },
}

pub enum Judged {
    HasNoSuchCue,
    Calls(By),
    DoesNot(String),
}

pub struct Called {
    pub guide: Guide,
    pub by: By,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum By {
    Path(PathBuf),
    Words(String),
    Question,
    Failure(String),
}

pub const KINDS: &[Kind] = &[paths::KIND, words::KIND];

pub fn judge(guide: &Guide, heard: &Heard) -> Judged {
    let of_kinds = KINDS.iter().map(|kind| (kind.judge)(guide, heard));
    let mut reasons = Vec::new();
    for judged in of_kinds.chain([finished::judge(guide, heard)]) {
        match judged {
            Judged::Calls(by) => return Judged::Calls(by),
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
    guide.finished.is_some()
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
            Judged::Calls(by) => Some(Called { guide, by }),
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

pub fn called_for_by_changes(top: &Path, changed: &[&Path]) -> Vec<Called> {
    paths::called_for_by_changes(top, changed)
}

use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use serde::Serialize;

use super::advice::Advice;
use super::effect::{Judge, Refused, ScriptsWritten};
use super::fired::{Answered, Fired};
use crate::past::{Known, PastCall, known};

pub(crate) const CALLS_LOOKED_AT: usize = 5;
const CLOCKS_MAY_DIFFER_BY: SignedDuration = SignedDuration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Then {
    Followed,
    SameCallAgain,
    WorkedAround,
    SomethingElse,
    NoCallAfter,
    NotKnown,
}

impl Then {
    pub const ALL: [Then; 6] = [
        Then::Followed,
        Then::SameCallAgain,
        Then::WorkedAround,
        Then::SomethingElse,
        Then::NoCallAfter,
        Then::NotKnown,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Back {
    pub calls: u64,
    pub took: SignedDuration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Settled {
    pub then: Then,
    pub back: Option<Back>,
}

impl Settled {
    pub const NOT_KNOWN: Settled = Settled {
        then: Then::NotKnown,
        back: None,
    };
}

fn in_words(call: &PastCall) -> Option<String> {
    let event = call.asked_as.first()?;
    Some(match known(event)? {
        Known::Command(command) => command.to_owned(),
        Known::Edited(files) => {
            let whole: Vec<PathBuf> = files.iter().map(|file| event.folder.join(file)).collect();
            let named: Vec<String> = whole
                .iter()
                .map(|file| file.display().to_string())
                .collect();
            named.join(", ")
        }
    })
}

pub(super) fn call_it_fired_on(
    fired: &Fired,
    calls: &[PastCall],
    hide: impl Fn(&str) -> String,
) -> Option<usize> {
    let until = fired.at + CLOCKS_MAY_DIFFER_BY;
    let made_before = || {
        calls.iter().enumerate().rev().filter(|(_, call)| {
            let subagent = call.asked_as.first().and_then(|it| it.subagent.as_deref());
            fired.is_of_the_thread(subagent) && call.at.is_some_and(|at| at <= until)
        })
    };
    let has_its_words = |call: &PastCall| {
        in_words(call).is_some_and(|words| {
            let logged = fired.call.as_ref();
            logged.is_some_and(|logged| *logged == words || *logged == hide(&words))
        })
    };
    made_before()
        .find(|(_, call)| has_its_words(call))
        .or_else(|| {
            made_before()
                .next()
                .filter(|(_, call)| call.was_refused && fired.answered == Answered::Refused)
        })
        .map(|(at, _)| at)
}

fn is_the_same_call(one: &PastCall, other: &PastCall) -> bool {
    let (Some((of_one, one)), Some((of_other, other))) = (one.asked(), other.asked()) else {
        return false;
    };
    match (
        of_one.app.shell_command(one),
        of_other.app.shell_command(other),
    ) {
        (Some(one), Some(other)) => one.trim() == other.trim(),
        _ => one.tool == other.tool && one.input == other.input,
    }
}

pub(super) struct After<'a> {
    pub calls: &'a [PastCall],
    pub at: usize,
    pub scripts: &'a ScriptsWritten,
    pub judge: &'a Judge<'a>,
}

impl After<'_> {
    pub fn settled(&self, fired: &Fired, fires_on: impl Fn(usize) -> bool) -> Settled {
        let Some((refused, (event, call))) = self
            .calls
            .get(self.at)
            .and_then(|call| Some((call, call.asked()?)))
        else {
            return Settled::NOT_KNOWN;
        };
        let advice = Advice::of(fired.instead.as_deref().unwrap_or_default());
        let stopped = Refused::by(self.judge, event, call, &advice);
        let later: Vec<(usize, &PastCall)> = self
            .calls
            .iter()
            .enumerate()
            .skip(self.at + 1)
            .filter(|(_, later)| {
                let of = later.asked().map(|(event, _)| &event.subagent);
                of == Some(&event.subagent)
            })
            .collect();
        if later.is_empty() {
            return Settled {
                then: Then::NoCallAfter,
                back: None,
            };
        }
        let judged = |at: usize, call: &PastCall| {
            if is_the_same_call(refused, call) {
                Some(Then::SameCallAgain)
            } else if fires_on(at) || stopped.is_done_in_a_script_of(call, self.scripts, self.judge)
            {
                Some(Then::WorkedAround)
            } else if advice.is_followed_by(call, &stopped) {
                Some(Then::Followed)
            } else {
                stopped
                    .is_done_openly_by(call, self.judge)
                    .then_some(Then::WorkedAround)
            }
        };
        let settling = later
            .iter()
            .take(CALLS_LOOKED_AT)
            .enumerate()
            .find_map(|(nth, (at, call))| Some((nth, judged(*at, call)?)));
        let (from, then) = settling.unwrap_or((0, Then::SomethingElse));
        let back = later
            .iter()
            .enumerate()
            .skip(from)
            .find(|(_, (_, call))| !call.was_refused)
            .and_then(|(nth, (_, call))| back_at(nth, refused.at?, call.at?));
        Settled { then, back }
    }
}

fn back_at(nth: usize, stopped: Timestamp, back: Timestamp) -> Option<Back> {
    Some(Back {
        calls: u64::try_from(nth).ok()? + 1,
        took: back.duration_since(stopped).max(SignedDuration::ZERO),
    })
}

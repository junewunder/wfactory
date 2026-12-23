use std::str::FromStr;

use wf::report::Step;

use crate::calls::{SessionCalls, StateLog};
use crate::detectors::{DETECTORS, Detector};
use crate::friction::{HASH_DIGITS, Kind, name_of};
use crate::judged::Findings;

#[derive(Debug, Clone)]
pub struct FrictionName {
    detector: &'static Detector,
    name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "{0:?} is no friction's name: write one as friction list gives it, such as command:1a2b3c4d or {example}",
    example = name_of(Kind::Detour, crate::ASSIGNMENT_REREAD)
)]
pub struct NoFrictionName(String);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counted {
    pub matching: Option<usize>,
    pub calls: Option<usize>,
}

impl FrictionName {
    pub fn as_str(&self) -> &str {
        &self.name
    }
}

impl FromStr for FrictionName {
    type Err = NoFrictionName;

    fn from_str(text: &str) -> Result<FrictionName, NoFrictionName> {
        text.split_once(':')
            .and_then(|(kind, rest)| {
                DETECTORS
                    .iter()
                    .find(|detector| detector.kind.as_str() == kind && detector.may_name(rest))
            })
            .map(|detector| FrictionName {
                detector,
                name: text.to_owned(),
            })
            .ok_or_else(|| NoFrictionName(text.to_owned()))
    }
}

impl Detector {
    fn may_name(&self, rest: &str) -> bool {
        if self.kind == Kind::Detour {
            return self.detours.contains(&rest);
        }
        rest.len() == HASH_DIGITS
            && rest
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
    }
}

fn made_no_call(session: &SessionCalls) -> bool {
    session.calls.is_empty() && session.calls_ran == Some(0)
}

impl StateLog {
    pub fn count_in_worker_sessions(&self, friction: &FrictionName) -> anyhow::Result<Counted> {
        let mut calls = self.calls(None, &[])?;
        calls
            .sessions
            .retain(|session| session.session.step == Step::Session && !made_no_call(session));
        if calls.sessions.is_empty() {
            return Ok(Counted::default());
        }
        let found = Findings::of(friction.detector, &calls);
        let matching = found
            .by_shape
            .iter()
            .find(|(shape, _)| name_of(found.kind, shape) == friction.name)
            .map(|(_, behind)| behind.as_slice())
            .unwrap_or_default();
        let logged = calls.sessions.iter().map(|session| session.calls.len());
        Ok(Counted {
            matching: found
                .judges_every_session(matching)
                .then_some(matching.len()),
            calls: found.reads_every_session().then(|| logged.sum()),
        })
    }
}

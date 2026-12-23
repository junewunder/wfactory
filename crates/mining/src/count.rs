use std::collections::BTreeSet;
use std::str::FromStr;

use wf::report::Step;

use crate::calls::{Call, Calls, SessionCalls, StateLog};
use crate::detectors::{DETECTORS, Detector};
use crate::friction::{HASH_DIGITS, Kind, name_of};
use crate::judged::Findings;

const JOBS_OF_STARTED_WORKER_SESSIONS: &str = "
WITH RECURSIVE around(job, span) AS (
  SELECT json_extract(fields, '$.job'), span FROM event WHERE name = 'worker.selected'
  UNION ALL
  SELECT around.job, span.parent FROM around JOIN span ON span.id = around.span
)
SELECT DISTINCT around.job
FROM around JOIN span ON span.id = around.span
WHERE span.name = 'step' AND json_extract(span.fields, '$.kind') = 'session'";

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

    pub(crate) fn sessions_do(&self) -> &'static str {
        self.detector.sessions_do
    }

    pub(crate) fn findings<'a>(&self, calls: &'a Calls) -> Findings<'a> {
        Findings::of(self.detector, calls)
    }

    pub(crate) fn shape_in<'f, 'a>(
        &self,
        found: &'f Findings<'a>,
    ) -> Option<(&'f str, &'f [&'a Call])> {
        found
            .by_shape
            .iter()
            .find(|(shape, _)| name_of(found.kind, shape) == self.name)
            .map(|(shape, behind)| (shape.as_str(), behind.as_slice()))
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

pub(crate) fn made_no_call(session: &SessionCalls) -> bool {
    session.calls.is_empty() && session.calls_ran == Some(0)
}

impl StateLog {
    pub fn count_in_worker_sessions(&self, friction: &FrictionName) -> anyhow::Result<Counted> {
        let mut calls = self.calls(None, &[])?;
        if !self.every_started_worker_session_is_in(&calls)? {
            return Ok(Counted::default());
        }
        calls
            .sessions
            .retain(|session| session.session.step == Step::Session && !made_no_call(session));
        if calls.sessions.is_empty() {
            return Ok(Counted::default());
        }
        let found = friction.findings(&calls);
        let matching = friction
            .shape_in(&found)
            .map(|(_, behind)| behind)
            .unwrap_or_default();
        let logged = calls.sessions.iter().map(|session| session.calls.len());
        Ok(Counted {
            matching: found.judges_every_call(matching).then_some(matching.len()),
            calls: found.has_every_call().then(|| logged.sum()),
        })
    }

    fn every_started_worker_session_is_in(&self, calls: &Calls) -> anyhow::Result<bool> {
        let logged: BTreeSet<i64> = calls
            .sessions
            .iter()
            .filter(|session| session.session.step == Step::Session)
            .filter_map(|session| session.session.key.job())
            .collect();
        let started = self.reader.query(JOBS_OF_STARTED_WORKER_SESSIONS)?;
        Ok(started
            .rows
            .iter()
            .flatten()
            .all(|job| job.as_i64().is_some_and(|job| logged.contains(&job))))
    }
}

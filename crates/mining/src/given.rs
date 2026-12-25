use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::Context;
use serde_json::Value;
use wf::report::Step;

use crate::calls::{Calls, Session, StateLog};
use crate::count::{FrictionName, made_no_call};
use crate::offers::{StepRow, Steps, once_each};

pub(crate) const MICROS_IN_A_MILLI: i64 = 1000;

const FINGERPRINTS_OLDEST_FIRST: &str = "
SELECT json_extract(fields, '$.unit'), json_extract(fields, '$.attempt'), at,
  json_extract(fields, '$.fingerprint'), json_extract(fields, '$.fingerprints_by_effort')
FROM event WHERE name = 'arm.given' ORDER BY at, id";

const EFFORTS_SET_OLDEST_FIRST: &str = "
SELECT json_extract(fields, '$.effect'), json_extract(fields, '$.effort_set')
FROM event WHERE name = 'worker.selected' ORDER BY at, id";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fingerprints {
    with_no_effort_set: Option<String>,
    by_effort: Option<BTreeMap<String, String>>,
}

impl Fingerprints {
    pub fn logged(fingerprint: &Value, by_effort: &Value) -> Fingerprints {
        Fingerprints {
            with_no_effort_set: fingerprint.as_str().map(String::from),
            by_effort: by_effort
                .as_str()
                .and_then(|logged| serde_json::from_str(logged).ok()),
        }
    }

    pub fn of_a_session_at(&self, effort_set: Option<&str>) -> Option<&str> {
        match (effort_set, &self.by_effort) {
            (Some(effort), Some(by_effort)) => by_effort.get(effort).map(String::as_str),
            (None, _) | (_, None) => self.with_no_effort_set.as_deref(),
        }
    }
}

struct Given {
    at_millis: i64,
    fingerprints: Fingerprints,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Attempt {
    unit: i64,
    attempt: i64,
}

pub struct ArmsGiven {
    steps: Steps,
    oldest_first: HashMap<Attempt, Vec<Given>>,
    effort_set_by_effect: HashMap<i64, Option<String>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionsGiven {
    pub started: usize,
    pub judged: usize,
    pub matching: usize,
}

impl StateLog {
    pub fn arms_given(&self) -> anyhow::Result<ArmsGiven> {
        let mut oldest_first: HashMap<Attempt, Vec<Given>> = HashMap::new();
        for row in self.reader.query(FINGERPRINTS_OLDEST_FIRST)?.rows {
            let [unit, attempt, at, fingerprint, by_effort] = row.as_slice() else {
                anyhow::bail!("the log gave an arm with {} columns, not 5", row.len());
            };
            let (Some(unit), Some(attempt)) = (unit.as_i64(), attempt.as_i64()) else {
                continue;
            };
            let at = at.as_i64().context("the time of an event is no integer")?;
            oldest_first
                .entry(Attempt { unit, attempt })
                .or_default()
                .push(Given {
                    at_millis: at.div_euclid(MICROS_IN_A_MILLI),
                    fingerprints: Fingerprints::logged(fingerprint, by_effort),
                });
        }
        let mut effort_set_by_effect = HashMap::new();
        for row in self.reader.query(EFFORTS_SET_OLDEST_FIRST)?.rows {
            let [effect, effort_set] = row.as_slice() else {
                anyhow::bail!("the log gave a worker with {} columns, not 2", row.len());
            };
            if let Some(effect) = effect.as_i64() {
                effort_set_by_effect.insert(effect, effort_set.as_str().map(String::from));
            }
        }
        Ok(ArmsGiven {
            steps: self.steps()?,
            oldest_first,
            effort_set_by_effect,
        })
    }
}

impl ArmsGiven {
    fn fingerprint_of(&self, step: &StepRow) -> Option<&str> {
        let attempt = Attempt {
            unit: step.unit,
            attempt: step.attempt,
        };
        let given = &self
            .oldest_first
            .get(&attempt)?
            .iter()
            .rfind(|given| given.at_millis <= step.started_at_millis)?
            .fingerprints;
        let started_at = self.effort_set_by_effect.get(&step.effect);
        let waits_to_start = started_at.is_none() && !step.has_ended;
        if waits_to_start && given.by_effort.is_some() {
            return None;
        }
        given.of_a_session_at(started_at.and_then(Option::as_deref))
    }

    pub fn sessions_started(&self, fingerprint: &str) -> usize {
        self.steps
            .by_effect
            .values()
            .filter(|step| step.step == Step::Session)
            .filter(|step| self.fingerprint_of(step) == Some(fingerprint))
            .count()
    }

    pub fn sessions_with(
        &self,
        friction: &FrictionName,
        calls: &Calls,
        fingerprints: [&str; 2],
    ) -> [SessionsGiven; 2] {
        let found = friction.findings(calls);
        let with_it: BTreeSet<Session> = friction
            .shape_in(&found)
            .map(|(_, behind)| behind.iter().map(|call| call.session).collect())
            .unwrap_or_default();
        let not_judged = found.not_judged(&with_it);
        let mut sides = fingerprints.map(|fingerprint| SessionsGiven {
            started: self.sessions_started(fingerprint),
            ..SessionsGiven::default()
        });
        for logged in once_each(&calls.sessions) {
            let session = logged.session;
            if session.step != Step::Session
                || made_no_call(logged)
                || not_judged.contains_key(&session)
            {
                continue;
            }
            let given = self
                .steps
                .that_ran(session.key, session.step, logged.effect)
                .and_then(|step| self.fingerprint_of(step));
            for (side, _) in sides
                .iter_mut()
                .zip(fingerprints)
                .filter(|(_, fingerprint)| given == Some(*fingerprint))
            {
                side.judged += 1;
                side.matching += usize::from(with_it.contains(&session));
            }
        }
        sides
    }
}

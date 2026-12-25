use std::collections::{BTreeSet, HashMap};

use anyhow::Context;
use wf::report::Step;

use crate::calls::{Calls, Session, StateLog};
use crate::count::{FrictionName, made_no_call};
use crate::offers::{StepRow, Steps, once_each};

pub(crate) const MICROS_IN_A_MILLI: i64 = 1000;

const FINGERPRINTS_OLDEST_FIRST: &str = "
SELECT json_extract(fields, '$.unit'), json_extract(fields, '$.attempt'), at,
  json_extract(fields, '$.fingerprint')
FROM event WHERE name = 'arm.given' ORDER BY at, id";

struct Given {
    at_millis: i64,
    fingerprint: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Attempt {
    unit: i64,
    attempt: i64,
}

pub struct ArmsGiven {
    steps: Steps,
    oldest_first: HashMap<Attempt, Vec<Given>>,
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
            let [unit, attempt, at, fingerprint] = row.as_slice() else {
                anyhow::bail!("the log gave an arm with {} columns, not 4", row.len());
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
                    fingerprint: fingerprint.as_str().map(String::from),
                });
        }
        Ok(ArmsGiven {
            steps: self.steps()?,
            oldest_first,
        })
    }
}

impl ArmsGiven {
    fn in_force_at_the_start_of(&self, step: &StepRow) -> Option<&str> {
        let attempt = Attempt {
            unit: step.unit,
            attempt: step.attempt,
        };
        self.oldest_first
            .get(&attempt)?
            .iter()
            .rfind(|given| given.at_millis <= step.started_at_millis)?
            .fingerprint
            .as_deref()
    }

    pub fn sessions_started(&self, fingerprint: &str) -> usize {
        self.steps
            .by_effect
            .values()
            .filter(|step| step.step == Step::Session)
            .filter(|step| self.in_force_at_the_start_of(step) == Some(fingerprint))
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
                .and_then(|step| self.in_force_at_the_start_of(step));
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

use std::collections::{HashMap, HashSet};

use anyhow::Context;
use jiff::SignedDuration;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wf::report::{SessionKey, Step};

use crate::calls::{Calls, Session, SessionCalls, StateLog};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LoggedSession {
    #[serde(flatten)]
    pub key: SessionKey,
    pub effect: Option<i64>,
    pub step: Step,
    pub build: Option<String>,
    pub offer: Offer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Offer {
    Unknown,
    Known(Offered),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Offered {
    pub checks: Vec<NamedCommand>,
    pub jobs: Vec<NamedCommand>,
    pub inputs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedCommand {
    pub name: String,
    pub command: Vec<String>,
}

#[derive(Deserialize)]
struct InputName {
    name: String,
}

const STILL_OFFERED_WITHIN: SignedDuration = SignedDuration::from_hours(7 * 24);

const STEPS_WITHOUT_THEIR_PROMPTS: &str = "
SELECT id, unit, attempt, kind, build, started_at,
  CASE WHEN json_valid(result) THEN json_extract(result, '$.job') END,
  CASE WHEN json_valid(input) THEN json_extract(input, '$.may_run') END,
  CASE WHEN json_valid(input) THEN json_extract(input, '$.may_start') END,
  CASE WHEN json_valid(input) THEN json_extract(input, '$.read_first') END,
  json_valid(input), result IS NOT NULL
FROM state.effect WHERE kind IN ('session', 'review')";

pub(crate) struct StepRow {
    pub effect: i64,
    pub unit: i64,
    pub attempt: i64,
    pub step: Step,
    pub started_at_millis: i64,
    pub has_ended: bool,
    job: Option<i64>,
    build: Option<String>,
    offer: Offer,
}

impl StepRow {
    pub fn offer(&self) -> &Offer {
        &self.offer
    }
}

#[derive(Default)]
pub(crate) struct Steps {
    pub by_effect: HashMap<i64, StepRow>,
    effect_by_job: HashMap<i64, i64>,
}

fn session_id(
    step: Step,
    key: SessionKey,
    effect: Option<i64>,
) -> Option<(Step, SessionKey, Option<i64>)> {
    (key.job().is_some() || effect.is_some()).then_some((
        step,
        key,
        effect.filter(|_| key.job().is_none()),
    ))
}

pub(crate) fn once_each(sessions: &[SessionCalls]) -> impl Iterator<Item = &SessionCalls> {
    let mut seen = HashSet::new();
    sessions.iter().filter(move |logged| {
        let Session { key, step, .. } = logged.session;
        session_id(step, key, logged.effect).is_none_or(|id| seen.insert(id))
    })
}

impl Offered {
    pub fn and(mut self, other: Offered) -> Offered {
        fn add<T: PartialEq>(to: &mut Vec<T>, more: Vec<T>) {
            for one in more {
                if !to.contains(&one) {
                    to.push(one);
                }
            }
        }
        add(&mut self.checks, other.checks);
        add(&mut self.jobs, other.jobs);
        add(&mut self.inputs, other.inputs);
        self
    }
}

impl Calls {
    pub fn offered_lately(&self) -> Offered {
        let offers = || {
            self.sessions.iter().filter_map(|session| {
                Some((session.last_at_micros, self.offers.get(&session.session)?))
            })
        };
        let newest = offers().map(|(at, _)| at).max().unwrap_or_default();
        let lately = i64::try_from(STILL_OFFERED_WITHIN.as_micros()).unwrap_or(i64::MAX);
        offers()
            .filter(|(at, _)| newest.saturating_sub(*at) <= lately)
            .fold(Offered::default(), |all, (_, offered)| {
                all.and(offered.clone())
            })
    }

    pub fn each_session_once(mut self) -> Calls {
        self.sessions = once_each(&self.sessions).cloned().collect();
        self
    }
}

impl StateLog {
    pub fn each_session_once(&self) -> anyhow::Result<Calls> {
        Ok(self.calls(None, &[])?.each_session_once())
    }

    pub fn logged_sessions(&self, since_micros: Option<i64>) -> anyhow::Result<Vec<LoggedSession>> {
        let steps = self.steps()?;
        let mut ended = Vec::new();
        for step in [Step::Session, Step::Review] {
            let rows = self.reader.events(&logdb::Filter {
                name: Some(step.ended_event().to_owned()),
                since_micros,
                limit: u32::MAX,
                ..logdb::Filter::default()
            })?;
            ended.extend(rows.into_iter().map(|row| (row.id, step, row.fields)));
        }
        ended.sort_by_key(|(id, ..)| *id);
        let mut seen = HashSet::new();
        let mut sessions = Vec::new();
        for (_, step, fields) in ended {
            let Some(key) = wf::report::session_of(&fields) else {
                continue;
            };
            let reviewer_never_ran = step == Step::Review && key.job().is_none();
            if reviewer_never_ran {
                continue;
            }
            let effect = fields["effect"].as_i64();
            if session_id(step, key, effect).is_some_and(|id| !seen.insert(id)) {
                continue;
            }
            let ran = steps.that_ran(key, step, effect);
            sessions.push(LoggedSession {
                key,
                effect,
                step,
                build: ran.and_then(|ran| ran.build.clone()),
                offer: ran.map_or(Offer::Unknown, |ran| ran.offer.clone()),
            });
        }
        Ok(sessions)
    }

    pub(crate) fn known_offers(
        &self,
        sessions: &[SessionCalls],
    ) -> anyhow::Result<HashMap<Session, Offered>> {
        let steps = self.steps()?;
        Ok(sessions
            .iter()
            .filter_map(|logged| {
                let Session { key, step, .. } = logged.session;
                match &steps.that_ran(key, step, logged.effect)?.offer {
                    Offer::Known(offered) => Some((logged.session, offered.clone())),
                    Offer::Unknown => None,
                }
            })
            .collect())
    }

    pub(crate) fn known_builds(
        &self,
        sessions: &[SessionCalls],
    ) -> anyhow::Result<HashMap<Session, String>> {
        let steps = self.steps()?;
        Ok(sessions
            .iter()
            .filter_map(|logged| {
                let Session { key, step, .. } = logged.session;
                let ran = steps.that_ran(key, step, logged.effect)?;
                Some((logged.session, ran.build.clone()?))
            })
            .collect())
    }

    pub(crate) fn steps(&self) -> anyhow::Result<Steps> {
        let mut steps = Steps::default();
        for row in self.reader.query(STEPS_WITHOUT_THEIR_PROMPTS)?.rows {
            let [
                effect,
                unit,
                attempt,
                kind,
                build,
                started_at,
                job,
                checks,
                jobs,
                inputs,
                readable,
                has_ended,
            ] = row.as_slice()
            else {
                anyhow::bail!("the journal gave a step with {} columns, not 12", row.len());
            };
            let integer = |value: &Value| {
                value
                    .as_i64()
                    .context("a journal id or time is not an integer")
            };
            let effect = integer(effect)?;
            let step = match kind.as_str() {
                Some("review") => Step::Review,
                _ => Step::Session,
            };
            let job = job.as_i64();
            if let Some(job) = job {
                steps.effect_by_job.insert(job, effect);
            }
            let offered = (readable.as_i64() == Some(1))
                .then(|| offered(step, checks, jobs, inputs))
                .flatten();
            steps.by_effect.insert(
                effect,
                StepRow {
                    effect,
                    unit: integer(unit)?,
                    attempt: integer(attempt)?,
                    step,
                    started_at_millis: integer(started_at)?,
                    has_ended: integer(has_ended)? == 1,
                    job,
                    build: build.as_str().map(String::from),
                    offer: offered.map_or(Offer::Unknown, Offer::Known),
                },
            );
        }
        Ok(steps)
    }
}

impl Steps {
    pub(crate) fn that_ran(
        &self,
        key: SessionKey,
        step: Step,
        effect: Option<i64>,
    ) -> Option<&StepRow> {
        let by_job = key.job().and_then(|job| self.effect_by_job.get(&job));
        let by_effect = || {
            let row = self.by_effect.get(&effect?)?;
            row.job.is_none().then_some(row)
        };
        by_job
            .and_then(|effect| self.by_effect.get(effect))
            .or_else(by_effect)
            .filter(|row| {
                (Some(row.unit), Some(row.attempt), row.step) == (key.unit(), key.attempt(), step)
            })
    }
}

fn offered(step: Step, checks: &Value, jobs: &Value, inputs: &Value) -> Option<Offered> {
    let checks = match step {
        Step::Session => serde_json::from_str(checks.as_str()?).ok()?,
        Step::Review => Vec::new(),
    };
    let inputs: Vec<InputName> = listed_unless_empty(inputs)?;
    Some(Offered {
        checks,
        jobs: listed_unless_empty(jobs)?,
        inputs: inputs.into_iter().map(|input| input.name).collect(),
    })
}

fn listed_unless_empty<T: serde::de::DeserializeOwned>(column: &Value) -> Option<Vec<T>> {
    match column {
        Value::Null => Some(Vec::new()),
        listed => serde_json::from_str(listed.as_str()?).ok(),
    }
}

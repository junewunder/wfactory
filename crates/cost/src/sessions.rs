use std::collections::HashMap;

use anyhow::Context;
use serde_json::Value;
use tracker::UnitId;

use crate::figures::{Figures, Usage};

const SESSION_STEP: &str = "session";
const REVIEW_STEP: &str = "review";
const CHECK_STEP: &str = "check";
const SESSION_ENDED: &str = "session.ended";
const REVIEW_ENDED: &str = "review.ended";
const TOKENS_ARE_PARTIAL: &str = "tokens_are_partial";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Implementation,
    Repair,
    Review,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Session {
    pub unit: i64,
    pub attempt: i64,
    pub step: Step,
    pub usage: Usage,
    pub started_at: i64,
    pub ended_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct StepId {
    unit: i64,
    attempt: i64,
    effect: i64,
}

#[derive(Debug, Clone, Copy)]
struct Ended {
    ran: bool,
    partial: bool,
    input_tokens: Option<u64>,
    cached_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

impl Ended {
    fn reported_all(&self) -> bool {
        !self.partial
            && self.input_tokens.is_some()
            && self.cached_input_tokens.is_some()
            && self.output_tokens.is_some()
    }

    fn usage(ended: Option<&Ended>) -> Usage {
        Usage {
            sessions: 1,
            usage_unknown: u64::from(!ended.is_some_and(Ended::reported_all)),
            input_tokens: ended.and_then(|ended| ended.input_tokens),
            cached_input_tokens: ended.and_then(|ended| ended.cached_input_tokens),
            output_tokens: ended.and_then(|ended| ended.output_tokens),
        }
    }
}

fn calls_for_repair(kind: &str) -> bool {
    kind == CHECK_STEP
        || kind == REVIEW_STEP
        || kind
            .strip_prefix(tracker::PULL_REQUEST_STEP)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('_'))
}

fn ended(reader: &logdb::Reader, only: Option<UnitId>) -> anyhow::Result<HashMap<StepId, Ended>> {
    let mut ended: HashMap<StepId, Ended> = HashMap::new();
    for name in [SESSION_ENDED, REVIEW_ENDED] {
        let rows = reader.events(&logdb::Filter {
            name: Some(name.to_owned()),
            unit: only.map(|unit| unit.0),
            limit: u32::MAX,
            ..logdb::Filter::default()
        })?;
        for row in rows {
            let integer = |field: &str| row.fields[field].as_i64();
            let (Some(unit), Some(attempt), Some(effect)) =
                (integer("unit"), integer("attempt"), integer("effect"))
            else {
                continue;
            };
            let step = StepId {
                unit,
                attempt,
                effect,
            };
            let tokens = |field: &str| row.fields[field].as_u64();
            let found = Ended {
                ran: name == SESSION_ENDED || integer("job").is_some(),
                partial: row.fields[TOKENS_ARE_PARTIAL].as_bool() == Some(true),
                input_tokens: tokens("input_tokens"),
                cached_input_tokens: tokens("cached_input_tokens"),
                output_tokens: tokens("output_tokens"),
            };
            if found.reported_all() || !ended.get(&step).is_some_and(Ended::reported_all) {
                ended.insert(step, found);
            }
        }
    }
    Ok(ended)
}

pub fn logged_usage(reader: &logdb::Reader) -> anyhow::Result<Usage> {
    let mut total = Usage::default();
    for ended in ended(reader, None)?.values().filter(|ended| ended.ran) {
        total += Ended::usage(Some(ended));
    }
    Ok(total)
}

pub(crate) fn read(reader: &logdb::Reader, only: Option<UnitId>) -> anyhow::Result<Vec<Session>> {
    let filter = only
        .map(|unit| format!("WHERE unit = {unit}"))
        .unwrap_or_default();
    let journal = reader.query(&format!(
        "SELECT id, unit, attempt, kind, started_at, ended_at FROM state.effect {filter} ORDER BY unit, attempt, seq",
    ))?;
    let ended = ended(reader, only)?;
    let mut sessions = Vec::new();
    let mut attempt_to_repair = None;
    for row in &journal.rows {
        let [effect, unit, attempt, kind, started_at, ended_at] = row.as_slice() else {
            anyhow::bail!("the journal gave a step with {} columns, not 6", row.len());
        };
        let integer = |value: &Value| {
            value
                .as_i64()
                .context("a journal id or time is not an integer")
        };
        let step = StepId {
            unit: integer(unit)?,
            attempt: integer(attempt)?,
            effect: integer(effect)?,
        };
        let kind = kind.as_str().context("a journal kind is not text")?;
        let repairs = attempt_to_repair == Some((step.unit, step.attempt));
        if calls_for_repair(kind) {
            attempt_to_repair = Some((step.unit, step.attempt));
        }
        let ended = ended.get(&step);
        if !matches!(kind, SESSION_STEP | REVIEW_STEP) || ended.is_some_and(|ended| !ended.ran) {
            continue;
        }
        sessions.push(Session {
            unit: step.unit,
            attempt: step.attempt,
            step: match kind {
                REVIEW_STEP => Step::Review,
                _ if repairs => Step::Repair,
                _ => Step::Implementation,
            },
            usage: Ended::usage(ended),
            started_at: integer(started_at)?,
            ended_at: ended_at.as_i64(),
        });
    }
    Ok(sessions)
}

pub(crate) fn by_unit(
    reader: &logdb::Reader,
    only: Option<UnitId>,
) -> anyhow::Result<HashMap<i64, Figures>> {
    let mut units: HashMap<i64, Figures> = HashMap::new();
    for session in read(reader, only)? {
        let figures = units.entry(session.unit).or_default();
        figures.total += session.usage;
        *match session.step {
            Step::Implementation => &mut figures.implementation,
            Step::Repair => &mut figures.repair,
            Step::Review => &mut figures.review,
        } += session.usage;
    }
    Ok(units)
}

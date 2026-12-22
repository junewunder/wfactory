use std::collections::HashMap;

use anyhow::Context;
use serde_json::Value;

use crate::figures::{Figures, Usage};

const SESSION_STEP: &str = "session";
const REVIEW_STEP: &str = "review";
const CHECK_STEP: &str = "check";
const SESSION_ENDED: &str = "session.ended";
const REVIEW_ENDED: &str = "review.ended";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct StepId {
    unit: i64,
    attempt: i64,
    effect: i64,
}

#[derive(Debug, Clone, Copy)]
struct Ended {
    ran: bool,
    input_tokens: Option<u64>,
    cached_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

impl Ended {
    fn reported_all(&self) -> bool {
        self.input_tokens.is_some()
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

fn ended(reader: &logdb::Reader) -> anyhow::Result<HashMap<StepId, Ended>> {
    let mut ended: HashMap<StepId, Ended> = HashMap::new();
    for name in [SESSION_ENDED, REVIEW_ENDED] {
        let rows = reader.events(&logdb::Filter {
            name: Some(name.to_owned()),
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

pub(crate) fn by_unit(reader: &logdb::Reader) -> anyhow::Result<HashMap<i64, Figures>> {
    let journal = reader
        .query("SELECT id, unit, attempt, kind FROM state.effect ORDER BY unit, attempt, seq")?;
    let ended = ended(reader)?;
    let mut units: HashMap<i64, Figures> = HashMap::new();
    let mut attempt_to_repair = None;
    for row in &journal.rows {
        let [effect, unit, attempt, kind] = row.as_slice() else {
            anyhow::bail!("the journal gave a step with {} columns, not 4", row.len());
        };
        let integer = |value: &Value| value.as_i64().context("a journal id is not an integer");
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
        let usage = Ended::usage(ended);
        let figures = units.entry(step.unit).or_default();
        figures.total += usage;
        *match kind {
            REVIEW_STEP => &mut figures.review,
            _ if repairs => &mut figures.repair,
            _ => &mut figures.implementation,
        } += usage;
    }
    Ok(units)
}

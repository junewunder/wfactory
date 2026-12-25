use std::collections::BTreeSet;
use std::path::PathBuf;

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::Value;
use tracker::{AT_BASE_STEP, GATE_BASE_STEP, UnitId};

use crate::Error;
use crate::check::{CHECK_STEP, MAY_CHANGE_CHECK};
use crate::review::REVIEW_STEP;
use crate::session::SESSION_STEP;

const WHY_CHARS: usize = 200;

const STEPS_OF_ATTEMPT: &str = "
SELECT effect.attempt, effect.seq, effect.kind, effect.result,
  COALESCE(json_extract(effect.result, '$.check'), json_extract(effect.input, '$.name')),
  json_extract(effect.input, '$.commit'),
  CASE effect.kind
    WHEN ?5 THEN NULLIF(json_extract(effect.result, '$.base'), json_extract(effect.input, '$.commit'))
    WHEN ?6 THEN json_extract(effect.input, '$.commit')
  END
FROM effect JOIN unit ON unit.id = effect.unit
WHERE effect.unit = ?1 AND effect.attempt = COALESCE(?7, unit.attempt) AND effect.kind IN (?2, ?3, ?4, ?5, ?6)
ORDER BY effect.seq";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Session,
    Review,
    Check,
}

impl StepKind {
    fn of(kind: &str) -> Option<StepKind> {
        match kind {
            SESSION_STEP => Some(StepKind::Session),
            REVIEW_STEP => Some(StepKind::Review),
            CHECK_STEP => Some(StepKind::Check),
            _ => None,
        }
    }

    pub(crate) fn ending_field(self) -> &'static str {
        match self {
            StepKind::Session => "said",
            StepKind::Review => "reviewed",
            StepKind::Check => "verdict",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepOutput {
    pub path: PathBuf,
    pub gone: bool,
}

impl StepOutput {
    fn at(path: PathBuf) -> StepOutput {
        StepOutput {
            gone: path.try_exists().is_ok_and(|exists| !exists),
            path,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AttemptStep {
    pub kind: StepKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub at_base: bool,
    pub ended: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub reused: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    pub output: Option<StepOutput>,
}

impl std::fmt::Display for AttemptStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.kind {
            StepKind::Session => f.write_str("session")?,
            StepKind::Review => f.write_str("review")?,
            StepKind::Check => write!(f, "check {}", self.check.as_deref().unwrap_or_default())?,
        }
        if self.at_base {
            f.write_str(" at the base")?;
        }
        match &self.ended {
            Some(ended) => write!(f, ": {}", ended.replace('_', " "))?,
            None => f.write_str(": no end recorded")?,
        }
        if self.reused {
            f.write_str(", reused from an earlier run")?;
        }
        if let Some(why) = &self.why {
            write!(f, " ({})", on_one_line(why))?;
        }
        match &self.output {
            Some(StepOutput { path, gone: false }) => write!(f, ", output {}", path.display()),
            Some(StepOutput { path, gone: true }) => {
                write!(f, ", output {} is gone", path.display())
            }
            None => f.write_str(", no output file"),
        }
    }
}

pub(crate) fn on_one_line(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(WHY_CHARS) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

pub(crate) struct Recorded {
    pub(crate) seq: u32,
    pub(crate) kind: StepKind,
    pub(crate) check: Option<String>,
    pub(crate) at_base: bool,
    tag: String,
    result: Value,
}

impl Recorded {
    fn text(&self, field: &str) -> Option<&str> {
        self.result.get(field).and_then(Value::as_str)
    }

    pub(crate) fn ended(&self) -> Option<&str> {
        self.text(self.kind.ending_field())
    }

    pub(crate) fn reused(&self) -> bool {
        earlier_step(&self.result).is_some() || earlier_run(&self.result).is_some()
    }

    fn step(self, conn: &Connection) -> Result<AttemptStep, Error> {
        let why = ["why", "question", "how", "findings"]
            .into_iter()
            .find_map(|field| self.text(field));
        Ok(AttemptStep {
            output: output_of(conn, &self.result, &self.tag)?,
            ended: self.ended().map(String::from),
            reused: self.reused(),
            why: why.map(String::from),
            kind: self.kind,
            at_base: self.at_base,
            check: self.check,
        })
    }
}

fn earlier_step(result: &Value) -> Option<i64> {
    result.get("reused_from").and_then(Value::as_i64)
}

fn earlier_run(result: &Value) -> Option<i64> {
    result.get("reused_session_run").and_then(Value::as_i64)
}

pub(crate) struct JobThatRan {
    pub(crate) job: Option<i64>,
    pub(crate) earlier: bool,
}

pub(crate) fn job_that_ran(conn: &Connection, result: &Value) -> Result<JobThatRan, Error> {
    let mut ran = result.clone();
    if let Some(step) = earlier_step(result) {
        let earlier: Option<Option<String>> = conn
            .query_row(
                "SELECT result FROM effect WHERE id = ?1",
                params![step],
                |row| row.get(0),
            )
            .optional()?;
        ran = parsed(earlier.flatten().as_deref());
    }
    Ok(JobThatRan {
        job: earlier_run(&ran).or_else(|| ran.get("job").and_then(Value::as_i64)),
        earlier: earlier_step(result).is_some() || earlier_run(result).is_some(),
    })
}

pub(crate) fn output_of(
    conn: &Connection,
    result: &Value,
    tag: &str,
) -> Result<Option<StepOutput>, Error> {
    let job = job_that_ran(conn, result)?.job;
    let path: Option<Option<String>> = conn
        .query_row(
            "SELECT json_extract(spec, '$.output') FROM job
             WHERE id = ?1 OR (?1 IS NULL AND tag = ?2)",
            params![job, tag],
            |row| row.get(0),
        )
        .optional()?;
    Ok(path.flatten().map(|path| StepOutput::at(path.into())))
}

pub(crate) fn parsed(result: Option<&str>) -> Value {
    result
        .and_then(|result| serde_json::from_str(result).ok())
        .unwrap_or_default()
}

pub(crate) fn recorded(
    conn: &Connection,
    unit: UnitId,
    attempt: Option<u32>,
) -> Result<Vec<Recorded>, Error> {
    let mut query = conn.prepare(STEPS_OF_ATTEMPT)?;
    let mut rows = query.query(params![
        unit.0,
        SESSION_STEP,
        REVIEW_STEP,
        CHECK_STEP,
        GATE_BASE_STEP,
        AT_BASE_STEP,
        attempt
    ])?;
    let mut steps = Vec::new();
    let mut base_to_run: Option<String> = None;
    while let Some(row) = rows.next()? {
        let kind: String = row.get(2)?;
        let commit: Option<String> = row.get(5)?;
        let Some(kind) = StepKind::of(&kind) else {
            base_to_run = row.get(6)?;
            continue;
        };
        let is_check = kind == StepKind::Check;
        let named: Option<String> = row.get(4)?;
        steps.push(Recorded {
            seq: row.get(1)?,
            kind,
            check: is_check.then(|| named.unwrap_or_else(|| String::from(MAY_CHANGE_CHECK))),
            at_base: is_check && base_to_run.take().is_some_and(|base| Some(base) == commit),
            tag: crate::step_tag(unit, row.get(0)?, row.get(1)?),
            result: parsed(row.get::<_, Option<String>>(3)?.as_deref()),
        });
    }
    Ok(steps)
}

pub fn last_attempt_steps(conn: &Connection, unit: UnitId) -> Result<Vec<AttemptStep>, Error> {
    recorded(conn, unit, None)?
        .into_iter()
        .map(|step| step.step(conn))
        .collect()
}

pub fn last_failed_check(conn: &Connection, unit: UnitId) -> Result<Option<AttemptStep>, Error> {
    let mut passed_later = BTreeSet::new();
    for step in recorded(conn, unit, None)?.into_iter().rev() {
        if step.kind != StepKind::Check || step.at_base {
            continue;
        }
        match step.ended() {
            Some("pass") => {
                passed_later.insert(step.check);
            }
            Some("fail" | "no_verdict") if !passed_later.contains(&step.check) => {
                return step.step(conn).map(Some);
            }
            _ => {}
        }
    }
    Ok(None)
}

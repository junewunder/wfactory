use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};
use serde_json::Value;
use tracker::UnitId;

use crate::Error;
use crate::attempt_steps::{StepKind, StepOutput, output_of, parsed};
use crate::in_flight_sessions::worker_given;
use crate::review::REVIEW_STEP;
use crate::session::{OWNERS_SESSION, SESSION_STEP, WorkerChoice, sent_prompt_path};

const DEFAULT_PROVIDER: &str = "claude";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ending {
    pub outcome: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PastSession {
    pub unit: UnitId,
    pub attempt: u32,
    pub step: u32,
    pub kind: StepKind,
    pub worker: WorkerChoice,
    pub provider: String,
    pub by_the_owners_session: bool,
    pub prompt: PathBuf,
    pub output: Option<StepOutput>,
    pub submitted: Option<Ending>,
    pub recorded: Option<Ending>,
}

fn recorded_ending(kind: StepKind, result: &Value) -> Option<Ending> {
    let outcome = result[kind.ending_field()].as_str()?.to_owned();
    let text = ["report", "why", "question", "how", "findings"]
        .into_iter()
        .find_map(|field| result[field].as_str());
    Some(Ending {
        outcome,
        text: text.unwrap_or_default().to_owned(),
    })
}

pub fn sessions_ran(
    conn: &Connection,
    state_dir: &Path,
    unit: UnitId,
) -> Result<Vec<PastSession>, Error> {
    let mut query = conn.prepare(
        "SELECT effect.attempt, effect.seq, effect.kind, effect.input, effect.result,
           submission.outcome, submission.report, effect.id
         FROM effect LEFT JOIN submission ON submission.effect = effect.id
         WHERE effect.unit = ?1 AND effect.kind IN (?2, ?3)
         ORDER BY effect.attempt, effect.seq",
    )?;
    let mut rows = query.query(params![unit.0, SESSION_STEP, REVIEW_STEP])?;
    let mut sessions = Vec::new();
    while let Some(row) = rows.next()? {
        let (attempt, step) = (row.get(0)?, row.get(1)?);
        let step_kind: String = row.get(2)?;
        let kind = match step_kind.as_str() {
            SESSION_STEP => StepKind::Session,
            _ => StepKind::Review,
        };
        let input: String = row.get(3)?;
        let result = parsed(row.get::<_, Option<String>>(4)?.as_deref());
        let submitted = row
            .get::<_, Option<String>>(5)?
            .zip(row.get(6)?)
            .map(|(outcome, text)| Ending { outcome, text });
        let by_the_owners_session = result["owner"]["provider"] == OWNERS_SESSION;
        let asked = parsed(Some(&input));
        let provider = result["owner"]["provider"]
            .as_str()
            .filter(|_| !by_the_owners_session)
            .or_else(|| asked["provider"].as_str())
            .unwrap_or(DEFAULT_PROVIDER)
            .to_owned();
        sessions.push(PastSession {
            unit,
            attempt,
            step,
            kind,
            worker: worker_given(conn, row.get(7)?, &step_kind, &input)?.unwrap_or_default(),
            provider,
            by_the_owners_session,
            prompt: sent_prompt_path(state_dir, unit, attempt, step),
            output: output_of(conn, &result, &crate::step_tag(unit, attempt, step))?,
            submitted,
            recorded: recorded_ending(kind, &result),
        });
    }
    Ok(sessions)
}

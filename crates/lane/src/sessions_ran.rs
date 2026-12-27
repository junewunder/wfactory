use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};
use serde_json::Value;
use tracker::UnitId;

use crate::Error;
use crate::attempt_steps::{StepKind, StepOutput, output_of, parsed};
use crate::in_flight_sessions::{RunsAt, worker_given};
use crate::review::REVIEW_STEP;
use crate::session::{OWNERS_SESSION, SESSION_STEP, WorkerChoice, sent_prompt_path};

pub(crate) const DEFAULT_PROVIDER: &str = "claude";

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
    pub runs_at: Option<RunsAt>,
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

fn say_what_differs_next(
    conn: &Connection,
    unit: UnitId,
    sessions: &mut [PastSession],
    effects: &[i64],
) -> Result<(), Error> {
    let started = sessions.iter().rfind(|ran| ran.output.is_some());
    let Some(last) = started.map(|ran| (ran.attempt, ran.step)) else {
        return Ok(());
    };
    for (ran, effect) in sessions.iter_mut().zip(effects) {
        let runs = ran.attempt == last.0 && ran.recorded.is_none();
        if runs || (ran.attempt, ran.step) == last {
            ran.runs_at = RunsAt::of(conn, unit, *effect)?;
        }
    }
    Ok(())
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
    let (mut sessions, mut effects) = (Vec::new(), Vec::new());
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
        let effect = row.get(7)?;
        effects.push(effect);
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
            worker: worker_given(conn, effect, &step_kind, &input)?.unwrap_or_default(),
            provider,
            by_the_owners_session,
            prompt: sent_prompt_path(state_dir, unit, attempt, step),
            output: output_of(conn, &result, &crate::step_tag(unit, attempt, step))?,
            submitted,
            recorded: recorded_ending(kind, &result),
            runs_at: tracker::started_at(conn, effect)?.map(RunsAt::as_it_started),
        });
    }
    say_what_differs_next(conn, unit, &mut sessions, &effects)?;
    Ok(sessions)
}

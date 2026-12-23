use jobs::{JobId, load_job, stopped_past_limit};
use rusqlite::{Connection, OptionalExtension, named_params, params};
use store::Store;
use wf::anyhow::{Context, Result};
use wf::{Factory, Hand, SignedDuration, UnitId};

use crate::GATE_TIME_LIMIT;
use crate::landings::{self, Landing};

const NAME: &str = "gate-time";
const EVERY: SignedDuration = SignedDuration::from_mins(10);
const BOUND: SignedDuration = SignedDuration::from_secs(GATE_TIME_LIMIT.as_secs() * 2 / 3);
const RUNS: usize = 5;
const LANDED_LOOKED_AT: u32 = 10;

pub fn register(factory: Factory) -> Factory {
    factory.every(NAME, EVERY, |hand| {
        within_the_bound(hand).map_err(|error| format!("{error:#}"))
    })
}

fn within_the_bound(hand: &mut Hand<'_>) -> Result<()> {
    let store = Store::open_to_read(&hand.state_dir().join(wf::DATABASE_FILE))?;
    let snapshot = store.sql()?.unchecked_transaction()?;
    let runs = latest(&snapshot)?;
    let Some(median) = median(&runs).filter(|median| runs.len() == RUNS && *median > BOUND) else {
        return Ok(());
    };
    let landed = landings::latest(&snapshot, LANDED_LOOKED_AT)?;
    wf::anyhow::bail!(over_the_bound(median, &landed))
}

fn over_the_bound(median: SignedDuration, landed: &[Landing]) -> String {
    let slowest = landed
        .iter()
        .filter_map(|change| Some((change.gate_time()?, change)))
        .max_by_key(|(took, _)| *took)
        .map_or_else(
            || String::from("no recently landed change has a gate time"),
            |(took, change)| {
                format!(
                    "the slowest recently landed change is {}, at {}",
                    change.name(),
                    in_words(took)
                )
            },
        );
    format!(
        "the last {RUNS} gate runs took a median of {}, over the bound of {}, and a gate is stopped at {}: {slowest}. Make the gate faster before units fail on its time limit",
        in_words(median),
        in_words(BOUND),
        in_words(GATE_TIME_LIMIT)
    )
}

pub fn in_words(took: SignedDuration) -> String {
    format!("{:#}", SignedDuration::from_secs(took.as_secs()))
}

pub fn median(times: &[SignedDuration]) -> Option<SignedDuration> {
    let mut sorted = times.to_vec();
    sorted.sort_unstable();
    let upper = *sorted.get(sorted.len() / 2)?;
    if sorted.len() % 2 == 1 {
        return Some(upper);
    }
    let lower = *sorted.get(sorted.len() / 2 - 1)?;
    Some(lower + (upper - lower) / 2)
}

pub fn of_the_pass_on(
    conn: &Connection,
    unit: UnitId,
    head: &str,
    before: i64,
) -> Result<Option<SignedDuration>> {
    let step: Option<i64> = conn
        .query_row(
            "SELECT effect FROM check_run
             WHERE unit = ?1 AND check_name = ?2 AND commit_id = ?3 AND verdict = 'pass' AND effect < ?4
             ORDER BY effect DESC LIMIT 1",
            params![unit.0, crate::check().name, head, before],
            |row| row.get(0),
        )
        .optional()?;
    match step.map(|step| GateRun::behind(conn, step)).transpose()? {
        Some(Some(run)) => run.took(conn),
        _ => Ok(None),
    }
}

fn latest(conn: &Connection) -> Result<Vec<SignedDuration>> {
    let commands = [crate::check().command, crate::stack_gate().command];
    let mut query = conn.prepare(
        "SELECT job.id, NULL, job.ended_at AS ended_at FROM job
         WHERE job.ended_at IS NOT NULL
           AND json_extract(job.spec, '$.command') IN (SELECT value FROM json_each(:commands))
         UNION ALL
         SELECT NULL, step.id, step.ended_at FROM check_run JOIN effect AS step ON step.id = check_run.effect
         WHERE check_run.check_name = :gate
           AND check_run.reused_from IS NULL AND check_run.reused_session_run IS NULL
           AND NOT EXISTS (SELECT 1 FROM job WHERE job.id = json_extract(step.result, '$.job'))
         ORDER BY ended_at DESC",
    )?;
    let mut rows = query.query(named_params! {
        ":commands": serde_json::to_string(&commands)?,
        ":gate": crate::check().name,
    })?;
    let mut times = Vec::new();
    while times.len() < RUNS
        && let Some(row) = rows.next()?
    {
        let run = match row.get::<_, Option<i64>>(0)? {
            Some(job) => GateRun::Job(JobId(job)),
            None => GateRun::StepWithoutJob(row.get(1)?),
        };
        times.extend(run.took(conn)?);
    }
    Ok(times)
}

#[derive(Debug, Clone, Copy)]
enum GateRun {
    Job(JobId),
    StepWithoutJob(i64),
}

impl GateRun {
    fn behind(conn: &Connection, step: i64) -> Result<Option<GateRun>> {
        let (job, reused_from, reused_session_run): (Option<i64>, Option<i64>, Option<i64>) = conn
            .query_row(
                "SELECT (SELECT id FROM job
                           WHERE id = coalesce(json_extract(effect.result, '$.job'), check_run.reused_session_run)),
                        check_run.reused_from, check_run.reused_session_run
                 FROM check_run JOIN effect ON effect.id = check_run.effect
                 WHERE check_run.effect = ?1",
                [step],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?
            .with_context(|| format!("the gate step {step} is not a finished check"))?;
        match (job, reused_from, reused_session_run) {
            (Some(job), _, _) => Ok(Some(GateRun::Job(JobId(job)))),
            (None, Some(earlier), _) if earlier < step => GateRun::behind(conn, earlier),
            (None, None, None) => Ok(Some(GateRun::StepWithoutJob(step))),
            _ => Ok(None),
        }
    }

    fn took(self, conn: &Connection) -> Result<Option<SignedDuration>> {
        match self {
            GateRun::Job(id) => job_took(conn, id),
            GateRun::StepWithoutJob(step) => step_took(conn, step),
        }
    }
}

fn job_took(conn: &Connection, id: JobId) -> Result<Option<SignedDuration>> {
    if let Some(limit) = stopped_past_limit(conn, id)? {
        return Ok(Some(limit));
    }
    let job = load_job(conn, id)?;
    let passed = job.ending.is_some_and(|ending| ending.succeeded());
    Ok(job
        .ended_at
        .filter(|_| passed)
        .map(|ended| ended.duration_since(job.launched_at)))
}

fn step_took(conn: &Connection, step: i64) -> Result<Option<SignedDuration>> {
    let (verdict, why, limit, ran): (String, Option<String>, Option<String>, i64) = conn.query_row(
        "SELECT json_extract(step.result, '$.verdict'), json_extract(step.result, '$.why'),
                json_extract(step.input, '$.time_limit'),
                step.ended_at - step.started_at - coalesce((
                    SELECT sum(min(coalesce(ended_at, step.ended_at), step.ended_at) - max(started_at, step.started_at))
                    FROM lane_wait
                    WHERE unit = step.unit AND attempt = step.attempt
                      AND started_at < step.ended_at AND coalesce(ended_at, step.ended_at) > step.started_at
                ), 0)
         FROM effect AS step WHERE step.id = ?1",
        [step],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    let limit = limit.map_or(Ok(GATE_TIME_LIMIT), |limit| {
        limit
            .parse()
            .with_context(|| format!("the gate step {step} has the time limit {limit:?}"))
    })?;
    let past_limit = why.is_some_and(|why| why.starts_with(&lane::past_its_limit(limit)));
    Ok(match verdict.as_str() {
        "pass" => Some(SignedDuration::from_millis(ran.max(0))),
        "fail" if past_limit => Some(limit),
        _ => None,
    })
}

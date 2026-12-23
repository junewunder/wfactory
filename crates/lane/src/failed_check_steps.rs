use jiff::Timestamp;
use rusqlite::{Connection, params};
use tracker::{GATE_BASE_STEP, UnitId};

use crate::Error;
use crate::check::{CheckRecord, Judged};

const FAILED: &str = "
WITH step AS (
  SELECT id, unit, attempt, kind, input, result, ended_at,
    LAG(CASE kind WHEN ?1 THEN json_extract(result, '$.base') END)
      OVER (PARTITION BY unit, attempt ORDER BY seq) AS base_to_run
  FROM effect WHERE kind IN ('check', ?1)
)
SELECT step.id, step.unit, unit.title, step.attempt, check_run.check_name, step.result, step.ended_at
FROM step JOIN check_run ON check_run.effect = step.id JOIN unit ON unit.id = step.unit
WHERE check_run.verdict = 'fail'
  AND (step.base_to_run IS NULL OR step.base_to_run IS NOT check_run.commit_id)
ORDER BY step.id";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedCheckStep {
    pub step: i64,
    pub unit: UnitId,
    pub unit_title: String,
    pub attempt: i64,
    pub check: String,
    pub exit: Option<i32>,
    pub why: String,
    pub output_tail: String,
    pub failures: Vec<String>,
    pub ended_at: Timestamp,
}

pub fn failed_check_steps(store: &Connection) -> Result<Vec<FailedCheckStep>, Error> {
    let mut query = store.prepare(FAILED)?;
    let mut rows = query.query(params![GATE_BASE_STEP])?;
    let mut failed = Vec::new();
    while let Some(row) = rows.next()? {
        let step = row.get(0)?;
        let result: String = row.get(5)?;
        let ended_at_ms: i64 = row.get(6)?;
        let corrupt = |column, value: String| Error::Corrupt {
            effect: step,
            column,
            value,
        };
        let Ok(record) = serde_json::from_str::<CheckRecord>(&result) else {
            return Err(corrupt("result", result));
        };
        let Judged::Fail { exit, why } = record.judged else {
            return Err(corrupt("result", result));
        };
        failed.push(FailedCheckStep {
            step,
            unit: UnitId(row.get(1)?),
            unit_title: row.get(2)?,
            attempt: row.get(3)?,
            check: row.get(4)?,
            exit,
            why,
            output_tail: record.output_tail.unwrap_or_default(),
            failures: record.failures.unwrap_or_default(),
            ended_at: Timestamp::from_millisecond(ended_at_ms)
                .map_err(|_| corrupt("ended_at", ended_at_ms.to_string()))?,
        });
    }
    Ok(failed)
}

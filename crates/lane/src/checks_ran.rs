use std::path::PathBuf;

use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use tracker::UnitId;

use crate::Error;
use crate::attempt_steps::{job_that_ran, parsed};
use crate::check::CHECK_STEP;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckRan {
    pub check: String,
    pub command: Vec<String>,
    pub passed: bool,
    pub run: Option<RanAs>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RanAs {
    pub job: i64,
    pub ended_at: Option<Timestamp>,
    pub earlier: bool,
    pub output: PathBuf,
}

pub fn checks_ran(
    conn: &Connection,
    unit: UnitId,
    attempt: u32,
    commit: &str,
) -> Result<Vec<CheckRan>, Error> {
    let steps: Vec<(u32, String, String, String)> = conn
        .prepare(
            "SELECT seq, json_extract(input, '$.name'), json_extract(input, '$.command'), result
             FROM effect
             WHERE unit = ?1 AND attempt = ?2 AND kind = ?3 AND result IS NOT NULL
               AND json_extract(input, '$.commit') = ?4
               AND json_extract(input, '$.command') IS NOT NULL
             ORDER BY seq",
        )?
        .query_map(params![unit.0, attempt, CHECK_STEP, commit], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<Result<_, _>>()?;
    let mut ran: Vec<CheckRan> = Vec::new();
    for (seq, check, command, result) in steps {
        let result = parsed(Some(&result));
        let ran_it = job_that_ran(conn, &result)?;
        let (job, tag) = (ran_it.job, crate::step_tag(unit, attempt, seq));
        let run = conn
            .query_row(
                "SELECT id, ended_at, json_extract(spec, '$.output') FROM job
                 WHERE id = ?1 OR (?1 IS NULL AND tag = ?2)",
                params![job, tag],
                |row| {
                    let ended_at: Option<i64> = row.get(1)?;
                    Ok(RanAs {
                        job: row.get(0)?,
                        ended_at: ended_at.and_then(|at| Timestamp::from_millisecond(at).ok()),
                        earlier: ran_it.earlier,
                        output: PathBuf::from(row.get::<_, String>(2)?),
                    })
                },
            )
            .optional()?;
        let latest = CheckRan {
            check,
            command: serde_json::from_str(&command)?,
            passed: result["verdict"] == "pass",
            run,
        };
        ran.retain(|one| (&one.check, &one.command) != (&latest.check, &latest.command));
        ran.push(latest);
    }
    Ok(ran)
}

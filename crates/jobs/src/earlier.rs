use std::ops::ControlFlow;

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::{Ending, Error, Expected, Job, JobId, JobRow, Jobs, earlier_runs};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CountedAt {
    #[serde(flatten)]
    pub expected: Expected,
    pub looked_at: Vec<JobId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunBefore {
    pub command: Vec<String>,
    pub held_peak: Option<u64>,
    pub peak_with_files: Option<u64>,
    pub succeeded: bool,
}

const LONGEST_COMMAND_READ: u32 = 4096;

pub fn latest_runs_naming(
    conn: &Connection,
    programs: &[&str],
    mut look: impl FnMut(RunBefore) -> ControlFlow<()>,
) -> Result<(), Error> {
    let mut statement = conn.prepare_cached(
        "SELECT command, ending FROM (
           SELECT id, ended_at, ending, json_extract(spec, '$.command') AS command
           FROM job WHERE ending IS NOT NULL)
         WHERE length(command) <= ?2
           AND EXISTS (SELECT 1 FROM json_each(?1) AS program WHERE instr(command, program.value) > 0)
           AND COALESCE(json_extract(ending, '$.memory_held_peak'), json_extract(ending, '$.memory_peak')) IS NOT NULL
         ORDER BY ended_at DESC, id DESC",
    )?;
    let programs = serde_json::Value::from(programs.to_vec()).to_string();
    let rows = statement.query_map(params![programs, LONGEST_COMMAND_READ], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (command, ending) = row?;
        let (Ok(command), Ok(ending)) = (
            serde_json::from_str(&command),
            serde_json::from_str::<Ending>(&ending),
        ) else {
            continue;
        };
        let run = RunBefore {
            command,
            held_peak: ending.memory_held_peak,
            peak_with_files: ending.memory_peak,
            succeeded: ending.succeeded(),
        };
        if look(run).is_break() {
            break;
        }
    }
    Ok(())
}

impl Jobs<'_> {
    pub fn counted_at(&self, command: &[String]) -> Result<Option<CountedAt>, Error> {
        let earlier = earlier_runs(self.store.sql()?, command)?;
        Ok(earlier.peak.map(|peak| CountedAt {
            expected: Expected::of_earlier_runs(peak),
            looked_at: earlier.looked_at,
        }))
    }

    pub fn latest_first_beginning_with(&self, words: &[String]) -> Result<Vec<Job>, Error> {
        let Some(program) = words.first() else {
            return Ok(Vec::new());
        };
        let rows: Vec<JobRow> = self
            .store
            .sql()?
            .prepare(&format!(
                "SELECT {columns} FROM job
                 WHERE json_extract(spec, '$.command[0]') = ?1
                   AND json_array_length(spec, '$.command') >= ?2
                 ORDER BY launched_at DESC, id DESC",
                columns = crate::JOB_COLUMNS
            ))?
            .query_map(
                params![program, i64::try_from(words.len()).unwrap_or(i64::MAX)],
                JobRow::read,
            )?
            .collect::<Result<_, _>>()?;
        let mut found = Vec::new();
        for row in rows {
            let job = row.into_job()?;
            if job.spec.command.starts_with(words) {
                found.push(job);
            }
        }
        Ok(found)
    }
}

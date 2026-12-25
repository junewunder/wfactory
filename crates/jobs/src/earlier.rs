use rusqlite::{Connection, params};
use serde::Serialize;

use crate::{Error, Expected, Job, JobId, JobRow, Jobs, earlier_runs};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CountedAt {
    #[serde(flatten)]
    pub expected: Expected,
    pub looked_at: Vec<JobId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeakBefore {
    pub command: Vec<String>,
    pub bytes: u64,
}

const LONGEST_COMMAND_READ: u32 = 4096;

pub fn latest_peaks_naming(
    conn: &Connection,
    program: &str,
    most: u32,
) -> Result<Vec<PeakBefore>, Error> {
    let mut statement = conn.prepare_cached(
        "SELECT command, peak FROM (
           SELECT id, ended_at, json_extract(spec, '$.command') AS command,
             COALESCE(json_extract(ending, '$.memory_held_peak'), json_extract(ending, '$.memory_peak')) AS peak
           FROM job WHERE ending IS NOT NULL)
         WHERE peak IS NOT NULL AND length(command) <= ?2 AND instr(command, ?1) > 0
         ORDER BY ended_at DESC, id DESC LIMIT ?3",
    )?;
    let rows = statement.query_map(params![program, LONGEST_COMMAND_READ, most], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    let mut found = Vec::new();
    for row in rows {
        let (command, peak) = row?;
        if let Ok(command) = serde_json::from_str(&command) {
            found.push(PeakBefore {
                command,
                bytes: u64::try_from(peak).unwrap_or(0),
            });
        }
    }
    Ok(found)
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

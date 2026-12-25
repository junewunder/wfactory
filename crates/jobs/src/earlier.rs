use rusqlite::params;
use serde::Serialize;

use crate::{Error, Expected, Job, JobId, JobRow, Jobs, earlier_runs};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CountedAt {
    #[serde(flatten)]
    pub expected: Expected,
    pub looked_at: Vec<JobId>,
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

use std::collections::BTreeMap;
use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use jobs::JobId;
use rusqlite::{Connection, params};

use crate::{Error, Tracker};

pub const OVER_AS_LONG_AS_SEEN_WITHIN: SignedDuration = SignedDuration::from_hours(24);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetOutput {
    pub job: JobId,
    pub path: PathBuf,
}

impl Tracker<'_> {
    pub fn outputs_not_read_for_budgets(
        &self,
        begins: &[Vec<String>],
        ended_since: Timestamp,
    ) -> Result<Vec<BudgetOutput>, Error> {
        let rows: Vec<(i64, String, String)> = self
            .store
            .sql()?
            .prepare(
                "SELECT id, json_extract(spec, '$.command'), json_extract(spec, '$.output') FROM job
                 WHERE json_extract(ending, '$.how') = 'exited' AND ended_at >= ?1
                   AND json_extract(spec, '$.command') IS NOT NULL
                   AND json_extract(spec, '$.output') IS NOT NULL
                   AND NOT EXISTS (SELECT 1 FROM budget_output_read WHERE job = job.id)
                 ORDER BY ended_at, id",
            )?
            .query_map(params![ended_since.as_millisecond()], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?
            .collect::<Result<_, _>>()?;
        let mut found = Vec::new();
        for (job, command, path) in rows {
            let command: Vec<String> = serde_json::from_str(&command)?;
            if begins.iter().any(|begin| command.starts_with(begin)) {
                found.push(BudgetOutput {
                    job: JobId(job),
                    path: PathBuf::from(path),
                });
            }
        }
        Ok(found)
    }

    pub fn keep_files_over_budget(
        &mut self,
        job: JobId,
        files: &BTreeMap<String, String>,
        now: Timestamp,
    ) -> Result<bool, Error> {
        let change = self.begin()?;
        let first_read = change.sql().execute(
            "INSERT OR IGNORE INTO budget_output_read (job, at) VALUES (?1, ?2)",
            params![job.0, now.as_millisecond()],
        )? == 1;
        if !first_read {
            return Ok(false);
        }
        for (file, says) in files {
            change.sql().execute(
                "INSERT INTO branch_over_budget (job, file, says) VALUES (?1, ?2, ?3)",
                params![job.0, file, says],
            )?;
        }
        change.commit()?;
        for (file, says) in files {
            tracing::info!(
                name: "branch.over_budget",
                file,
                says,
                job = job.0,
                "branch.over_budget"
            );
        }
        Ok(true)
    }
}

pub(crate) struct ToldOverBudget {
    pub(crate) file: String,
    pub(crate) says: String,
    pub(crate) job: JobId,
    pub(crate) at: Timestamp,
}

pub(crate) fn told_over_budget(conn: &Connection) -> Result<Vec<ToldOverBudget>, Error> {
    let rows: Vec<(String, String, i64, i64)> = conn
        .prepare(
            "SELECT file, says, job, at FROM branch_over_budget
             JOIN budget_output_read USING (job)
             ORDER BY at, job, file",
        )?
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<Result<_, _>>()?;
    let mut last_seen: BTreeMap<String, Timestamp> = BTreeMap::new();
    let mut told = Vec::new();
    for (file, says, job, value) in rows {
        let at = Timestamp::from_millisecond(value).map_err(|_| Error::CorruptTime {
            table: "budget_output_read",
            column: "at",
            value,
        })?;
        let still_over = last_seen
            .insert(file.clone(), at)
            .is_some_and(|seen| at.duration_since(seen) < OVER_AS_LONG_AS_SEEN_WITHIN);
        if !still_over {
            told.push(ToldOverBudget {
                file,
                says,
                job: JobId(job),
                at,
            });
        }
    }
    Ok(told)
}

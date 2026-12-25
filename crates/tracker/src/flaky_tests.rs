use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use jobs::JobId;
use rusqlite::{Connection, params};
use serde::Serialize;

use crate::{Error, Tracker, UnitId};

pub const TOLD_AGAIN_AFTER: SignedDuration = SignedDuration::from_hours(24);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassingOutput {
    pub job: JobId,
    pub tag: Option<String>,
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FlakyTest {
    pub test: String,
    pub times: u32,
    pub last_at: Timestamp,
    pub last_job: JobId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_unit: Option<UnitId>,
}

impl Tracker<'_> {
    pub fn passing_outputs_not_read(
        &self,
        commands: &[Vec<String>],
    ) -> Result<Vec<PassingOutput>, Error> {
        let commands = serde_json::to_string(commands)?;
        Ok(self
            .store
            .sql()?
            .prepare_cached(
                "SELECT id, tag, json_extract(spec, '$.output') FROM job
                 WHERE json_extract(ending, '$.how') = 'exited' AND json_extract(ending, '$.code') = 0
                   AND ended_at IS NOT NULL
                   AND json_extract(spec, '$.command') IN (SELECT value FROM json_each(?1))
                   AND NOT EXISTS (SELECT 1 FROM flaky_output_read WHERE job = job.id)
                 ORDER BY id",
            )?
            .query_map(params![commands], |row| {
                Ok(PassingOutput {
                    job: JobId(row.get(0)?),
                    tag: row.get(1)?,
                    path: PathBuf::from(row.get::<_, String>(2)?),
                })
            })?
            .collect::<Result<_, _>>()?)
    }

    pub fn keep_flaky_tests(
        &mut self,
        job: JobId,
        unit: Option<UnitId>,
        tests: &BTreeSet<String>,
        now: Timestamp,
    ) -> Result<bool, Error> {
        let change = self.begin()?;
        let first_read = change.sql().execute(
            "INSERT OR IGNORE INTO flaky_output_read (job, unit, at) VALUES (?1, ?2, ?3)",
            params![job.0, unit.map(|unit| unit.0), now.as_millisecond()],
        )? == 1;
        if !first_read {
            return Ok(false);
        }
        for test in tests {
            change.sql().execute(
                "INSERT INTO flaky_test (job, test) VALUES (?1, ?2)",
                params![job.0, test],
            )?;
        }
        change.commit()?;
        for test in tests {
            tracing::info!(
                name: "test.flaky",
                test,
                unit = unit.map(|unit| unit.0),
                job = job.0,
                "test.flaky"
            );
        }
        Ok(true)
    }

    pub fn flaky_tests(&self) -> Result<Vec<FlakyTest>, Error> {
        let mut by_name: BTreeMap<String, FlakyTest> = BTreeMap::new();
        let rows: Vec<(String, i64, Option<i64>, i64)> = self
            .store
            .sql()?
            .prepare_cached(
                "SELECT flaky_test.test, job.id, flaky_output_read.unit, job.ended_at
                 FROM flaky_test
                 JOIN flaky_output_read ON flaky_output_read.job = flaky_test.job
                 JOIN job ON job.id = flaky_test.job
                 ORDER BY job.ended_at, job.id",
            )?
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?
            .collect::<Result<_, _>>()?;
        for (test, job, unit, ended_at) in rows {
            let times = by_name.get(&test).map_or(0, |known| known.times) + 1;
            by_name.insert(
                test.clone(),
                FlakyTest {
                    test,
                    times,
                    last_at: time("job", "ended_at", ended_at)?,
                    last_job: JobId(job),
                    last_unit: unit.map(UnitId),
                },
            );
        }
        let mut found: Vec<FlakyTest> = by_name.into_values().collect();
        found.sort_by_key(|known| std::cmp::Reverse((known.times, known.last_at)));
        Ok(found)
    }
}

pub(crate) struct ToldFlaky {
    pub(crate) test: String,
    pub(crate) job: JobId,
    pub(crate) unit: Option<(UnitId, String)>,
    pub(crate) at: Timestamp,
}

type ReadRow = (String, i64, Option<i64>, Option<String>, i64);

pub(crate) fn told_flaky(conn: &Connection) -> Result<Vec<ToldFlaky>, Error> {
    let rows: Vec<ReadRow> = conn
        .prepare_cached(
            "SELECT flaky_test.test, flaky_test.job, unit.id, unit.title, flaky_output_read.at
             FROM flaky_test
             JOIN flaky_output_read ON flaky_output_read.job = flaky_test.job
             LEFT JOIN unit ON unit.id = flaky_output_read.unit
             ORDER BY flaky_output_read.at, flaky_test.job, flaky_test.test",
        )?
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    let mut last_told: BTreeMap<String, Timestamp> = BTreeMap::new();
    let mut told = Vec::new();
    for (test, job, unit, title, at) in rows {
        let at = time("flaky_output_read", "at", at)?;
        if last_told
            .get(&test)
            .is_some_and(|last| at.duration_since(*last) < TOLD_AGAIN_AFTER)
        {
            continue;
        }
        last_told.insert(test.clone(), at);
        told.push(ToldFlaky {
            test,
            job: JobId(job),
            unit: unit.map(UnitId).zip(title),
            at,
        });
    }
    Ok(told)
}

fn time(table: &'static str, column: &'static str, value: i64) -> Result<Timestamp, Error> {
    Timestamp::from_millisecond(value).map_err(|_| Error::CorruptTime {
        table,
        column,
        value,
    })
}

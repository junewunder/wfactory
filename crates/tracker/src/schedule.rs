use jiff::{SignedDuration, Timestamp};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use store::Store;

use crate::Error;
use crate::ahead::ahead_of;

pub const SCHEDULE_NAME_RULE: &str = "a scheduled function's name is lowercase letters, digits and dashes, starting with a letter or digit, such as file-unwritten";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Every<'a> {
    pub name: &'a str,
    pub interval: SignedDuration,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScheduleRow {
    pub name: String,
    pub run: u32,
    pub holder: String,
    pub started_at: Timestamp,
    pub ended_run: Option<u32>,
    pub ended_at: Option<Timestamp>,
    pub error: Option<String>,
}

impl ScheduleRow {
    pub fn running(&self) -> bool {
        self.ended_run != Some(self.run)
    }

    fn this_run_ended_at(&self) -> Option<Timestamp> {
        self.ended_at.filter(|_| !self.running())
    }

    fn dated_ahead(&self, now: Timestamp) -> Option<Timestamp> {
        [Some(self.started_at), self.this_run_ended_at()]
            .into_iter()
            .flatten()
            .filter(|at| ahead_of(*at, now))
            .max()
    }

    pub fn due(&self, interval: SignedDuration, now: Timestamp) -> bool {
        let passed_since =
            |at: Timestamp| at.checked_add(interval).is_ok_and(|due_at| due_at <= now);
        self.dated_ahead(now).is_some()
            || (passed_since(self.started_at) && self.this_run_ended_at().is_none_or(passed_since))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TakenRun {
    pub name: String,
    pub run: u32,
}

pub struct Schedule<'store> {
    store: &'store mut Store,
}

impl<'store> Schedule<'store> {
    pub fn new(store: &'store mut Store) -> Schedule<'store> {
        Schedule { store }
    }

    pub fn take_due(
        &mut self,
        functions: &[Every<'_>],
        holder: &str,
        now: Timestamp,
    ) -> Result<Option<TakenRun>, Error> {
        let change = self.store.change()?;
        let mut due: Vec<(Option<Timestamp>, &str, Option<Timestamp>)> = Vec::new();
        for every in functions {
            match row(change.sql(), every.name)? {
                None => due.push((None, every.name, None)),
                Some(found) if found.due(every.interval, now) => {
                    let ahead = found.dated_ahead(now);
                    let waiting_since = ahead.is_none().then_some(found.started_at);
                    due.push((waiting_since, every.name, ahead));
                }
                Some(_) => {}
            }
        }
        due.sort();
        let Some(&(_, name, ahead)) = due.first() else {
            return Ok(None);
        };
        let taken = start(change.sql(), name, holder, now)?;
        change.commit()?;
        log_ahead(&taken, ahead, now);
        log_taken(&taken, holder);
        Ok(Some(taken))
    }

    pub fn take_now(
        &mut self,
        every: Every<'_>,
        holder: &str,
        now: Timestamp,
    ) -> Result<TakenRun, Error> {
        let change = self.store.change()?;
        let found = row(change.sql(), every.name)?;
        let ahead = found.as_ref().and_then(|found| found.dated_ahead(now));
        if let Some(found) = found
            && found.running()
            && !found.due(every.interval, now)
        {
            return Err(Error::ScheduleRunning {
                name: found.name,
                holder: found.holder,
                since: found.started_at,
            });
        }
        let taken = start(change.sql(), every.name, holder, now)?;
        change.commit()?;
        log_ahead(&taken, ahead, now);
        log_taken(&taken, holder);
        Ok(taken)
    }

    pub fn end(
        &mut self,
        taken: &TakenRun,
        error: Option<&str>,
        now: Timestamp,
    ) -> Result<bool, Error> {
        let change = self.store.change()?;
        let ended = change.sql().execute(
            "UPDATE schedule SET ended_run = run, ended_at = ?3, error = ?4
             WHERE name = ?1 AND run = ?2 AND (ended_run IS NULL OR ended_run < run)",
            params![taken.name, taken.run, now.as_millisecond(), error],
        )? == 1;
        change.commit()?;
        match (ended, error) {
            (false, _) => tracing::warn!(
                name: "schedule.end_dropped",
                function = taken.name,
                run = taken.run,
                error,
                "schedule.end_dropped: the run had already ended or was taken again"
            ),
            (true, None) => tracing::info!(
                name: "schedule.ended",
                function = taken.name,
                run = taken.run,
                "schedule.ended"
            ),
            (true, Some(error)) => tracing::warn!(
                name: "schedule.failed",
                function = taken.name,
                run = taken.run,
                error,
                "schedule.failed"
            ),
        }
        Ok(ended)
    }

    pub fn row(&self, name: &str) -> Result<Option<ScheduleRow>, Error> {
        row(self.store.sql()?, name)
    }

    pub fn list(&self) -> Result<Vec<ScheduleRow>, Error> {
        self.store
            .sql()?
            .prepare_cached(&format!("{SELECT_ROW} ORDER BY name"))?
            .query_map([], read_row)?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .collect()
    }
}

pub fn is_schedule_name(name: &str) -> bool {
    crate::types::is_plain_name(name)
}

const SELECT_ROW: &str =
    "SELECT name, run, holder, started_at, ended_run, ended_at, error FROM schedule";

fn row(conn: &Connection, name: &str) -> Result<Option<ScheduleRow>, Error> {
    conn.query_row(
        &format!("{SELECT_ROW} WHERE name = ?1"),
        params![name],
        read_row,
    )
    .optional()?
    .transpose()
}

fn start(conn: &Connection, name: &str, holder: &str, now: Timestamp) -> Result<TakenRun, Error> {
    if !is_schedule_name(name) {
        return Err(Error::BadScheduleName(name.to_owned()));
    }
    let run: i64 = conn.query_row(
        "INSERT INTO schedule (name, run, holder, started_at) VALUES (?1, 1, ?2, ?3)
         ON CONFLICT (name) DO UPDATE SET run = run + 1, holder = excluded.holder, started_at = excluded.started_at
         RETURNING run",
        params![name, holder, now.as_millisecond()],
        |found| found.get(0),
    )?;
    Ok(TakenRun {
        name: name.to_owned(),
        run: corrupt_count(name, "run", run)?,
    })
}

fn log_ahead(taken: &TakenRun, ahead: Option<Timestamp>, now: Timestamp) {
    if let Some(dated) = ahead {
        tracing::warn!(
            name: "schedule.dated_ahead",
            function = taken.name,
            run = taken.run,
            %dated,
            %now,
            "schedule.dated_ahead: the run before was dated ahead of the clock, so the function counted as due"
        );
    }
}

fn log_taken(taken: &TakenRun, holder: &str) {
    tracing::info!(
        name: "schedule.taken",
        function = taken.name,
        run = taken.run,
        holder,
        "schedule.taken"
    );
}

type RawRow = Result<ScheduleRow, Error>;

fn read_row(found: &Row<'_>) -> rusqlite::Result<RawRow> {
    let name: String = found.get(0)?;
    let run: i64 = found.get(1)?;
    let holder: String = found.get(2)?;
    let started_at: i64 = found.get(3)?;
    let ended_run: Option<i64> = found.get(4)?;
    let ended_at: Option<i64> = found.get(5)?;
    let error: Option<String> = found.get(6)?;
    Ok((|| {
        Ok(ScheduleRow {
            run: corrupt_count(&name, "run", run)?,
            holder,
            started_at: corrupt_time(&name, "started_at", started_at)?,
            ended_run: ended_run
                .map(|value| corrupt_count(&name, "ended_run", value))
                .transpose()?,
            ended_at: ended_at
                .map(|value| corrupt_time(&name, "ended_at", value))
                .transpose()?,
            error,
            name,
        })
    })())
}

fn corrupt_count(name: &str, column: &'static str, value: i64) -> Result<u32, Error> {
    u32::try_from(value).map_err(|_| Error::CorruptSchedule {
        name: name.to_owned(),
        column,
        value: value.to_string(),
    })
}

fn corrupt_time(name: &str, column: &'static str, ms: i64) -> Result<Timestamp, Error> {
    Timestamp::from_millisecond(ms).map_err(|_| Error::CorruptSchedule {
        name: name.to_owned(),
        column,
        value: ms.to_string(),
    })
}

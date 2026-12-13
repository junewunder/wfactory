use jiff::Timestamp;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use machines::unit::State;

use crate::{Cx, Error, Stop};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InFlight {
    pub effect: i64,
    pub seq: u32,
    pub resuming: bool,
}

enum Recorded<T> {
    Replayed(T),
    InFlight(i64),
    Nothing,
}

struct Row {
    id: i64,
    kind: String,
    input: String,
    result: Option<String>,
}

impl Cx<'_> {
    pub(crate) fn step<T, F>(
        &mut self,
        kind: &'static str,
        input: &impl Serialize,
        work: F,
    ) -> Result<T, Stop>
    where
        T: Serialize + DeserializeOwned,
        F: FnOnce(&mut Self, InFlight) -> Result<T, Stop>,
    {
        if let Some(on) = &self.suspended {
            return Err(Stop::Suspended { on: on.clone() });
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        let input = serde_json::to_value(input).map_err(Error::from)?;
        let span = tracing::info_span!(
            "step",
            unit = self.unit.id.0,
            attempt = self.attempt,
            seq,
            kind
        );
        let _entered = span.enter();
        let in_flight = match self.recorded(seq, kind, &input)? {
            Recorded::Replayed(value) => return Ok(value),
            Recorded::InFlight(effect) => InFlight {
                effect,
                seq,
                resuming: true,
            },
            Recorded::Nothing => InFlight {
                effect: self.begin(seq, kind, &input)?,
                seq,
                resuming: false,
            },
        };
        let started = self.clock.now();
        tracing::info!(
            name: "step.started",
            unit = self.unit.id.0,
            attempt = self.attempt,
            seq,
            kind,
            effect = in_flight.effect,
            resuming = in_flight.resuming,
            "step.started"
        );
        let result = work(self, in_flight)?;
        let ended = self.clock.now();
        self.end(in_flight.effect, &result, ended)?;
        tracing::info!(
            name: "step.finished",
            unit = self.unit.id.0,
            attempt = self.attempt,
            seq,
            kind,
            effect = in_flight.effect,
            ms = ended.duration_since(started).as_millis(),
            "step.finished"
        );
        Ok(result)
    }

    pub(crate) fn step_in_store<T, F>(
        &mut self,
        kind: &'static str,
        input: &impl Serialize,
        work: F,
    ) -> Result<T, Stop>
    where
        T: Serialize + DeserializeOwned,
        F: FnOnce(&rusqlite::Connection, Timestamp) -> Result<T, Stop>,
    {
        if let Some(on) = &self.suspended {
            return Err(Stop::Suspended { on: on.clone() });
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        let input = serde_json::to_value(input).map_err(Error::from)?;
        let span = tracing::info_span!(
            "step",
            unit = self.unit.id.0,
            attempt = self.attempt,
            seq,
            kind
        );
        let _entered = span.enter();
        let in_flight = match self.recorded(seq, kind, &input)? {
            Recorded::Replayed(value) => return Ok(value),
            Recorded::InFlight(effect) => Some(effect),
            Recorded::Nothing => None,
        };
        let now = self.clock.now();
        let (fence, unit, attempt) = (self.fence, self.unit.id, self.attempt);
        let change = self.store.change().map_err(Error::from)?;
        refuse_unless_live(fence, change.sql(), unit, attempt)?;
        let effect = match in_flight {
            Some(effect) => effect,
            None => insert_effect(change.sql(), unit, attempt, seq, kind, &input, now)?,
        };
        tracing::info!(
            name: "step.started",
            unit = unit.0,
            attempt,
            seq,
            kind,
            effect,
            resuming = in_flight.is_some(),
            "step.started"
        );
        let result = work(change.sql(), now)?;
        let written = serde_json::to_string(&result).map_err(Error::from)?;
        change
            .sql()
            .execute(
                "UPDATE effect SET result = ?1, ended_at = ?2 WHERE id = ?3",
                params![written, now.as_millisecond(), effect],
            )
            .map_err(Error::from)?;
        change.commit().map_err(Error::from)?;
        tracing::info!(
            name: "step.finished",
            unit = unit.0,
            attempt,
            seq,
            kind,
            effect,
            "step.finished"
        );
        Ok(result)
    }

    pub(crate) fn next_step_is(
        &self,
        kind: &str,
        input: &impl Serialize,
    ) -> Result<Option<bool>, Stop> {
        let Some(row) = self.find(self.next_seq)? else {
            return Ok(None);
        };
        let input = serde_json::to_value(input).map_err(Error::from)?;
        let recorded: Value = serde_json::from_str(&row.input).map_err(|_| Error::Corrupt {
            effect: row.id,
            column: "input",
            value: row.input.clone(),
        })?;
        Ok(Some(row.kind == kind && recorded == input))
    }

    fn recorded<T: DeserializeOwned>(
        &self,
        seq: u32,
        kind: &str,
        input: &Value,
    ) -> Result<Recorded<T>, Stop> {
        let Some(row) = self.find(seq)? else {
            return Ok(Recorded::Nothing);
        };
        let recorded: Value = serde_json::from_str(&row.input).map_err(|_| Error::Corrupt {
            effect: row.id,
            column: "input",
            value: row.input.clone(),
        })?;
        if row.kind != kind || &recorded != input {
            return Err(Stop::Diverged {
                seq,
                journal: format!("{} {}", row.kind, row.input),
                program: format!("{kind} {input}"),
            });
        }
        let Some(result) = row.result else {
            return Ok(Recorded::InFlight(row.id));
        };
        let value = serde_json::from_str(&result).map_err(|_| Error::Corrupt {
            effect: row.id,
            column: "result",
            value: result.clone(),
        })?;
        tracing::debug!(
            name: "step.replayed",
            unit = self.unit.id.0,
            attempt = self.attempt,
            seq,
            kind,
            "step.replayed"
        );
        Ok(Recorded::Replayed(value))
    }

    fn find(&self, seq: u32) -> Result<Option<Row>, Error> {
        Ok(self
            .store
            .sql()?
            .query_row(
                "SELECT id, kind, input, result FROM effect WHERE unit = ?1 AND attempt = ?2 AND seq = ?3",
                params![self.unit.id.0, self.attempt, seq],
                |row| {
                    Ok(Row {
                        id: row.get(0)?,
                        kind: row.get(1)?,
                        input: row.get(2)?,
                        result: row.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    fn begin(&mut self, seq: u32, kind: &str, input: &Value) -> Result<i64, Stop> {
        let now = self.clock.now();
        let (fence, unit, attempt) = (self.fence, self.unit.id, self.attempt);
        let change = self.store.change().map_err(Error::from)?;
        refuse_unless_live(fence, change.sql(), unit, attempt)?;
        let id = insert_effect(change.sql(), unit, attempt, seq, kind, input, now)?;
        change.commit().map_err(Error::from)?;
        Ok(id)
    }

    fn end(
        &mut self,
        effect: i64,
        result: &impl Serialize,
        now: jiff::Timestamp,
    ) -> Result<(), Stop> {
        let result = serde_json::to_string(result).map_err(Error::from)?;
        let (fence, unit, attempt) = (self.fence, self.unit.id, self.attempt);
        let change = self.store.change().map_err(Error::from)?;
        crate::fenced(fence, change.sql(), unit, attempt)?;
        change
            .sql()
            .execute(
                "UPDATE effect SET result = ?1, ended_at = ?2 WHERE id = ?3",
                params![result, now.as_millisecond(), effect],
            )
            .map_err(Error::from)?;
        change.commit().map_err(Error::from)?;
        Ok(())
    }
}

fn insert_effect(
    conn: &rusqlite::Connection,
    unit: tracker::UnitId,
    attempt: u32,
    seq: u32,
    kind: &str,
    input: &Value,
    now: Timestamp,
) -> Result<i64, Error> {
    conn.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            unit.0,
            attempt,
            seq,
            kind,
            input.to_string(),
            now.as_millisecond()
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

fn refuse_unless_live(
    fence: crate::Fence,
    conn: &rusqlite::Connection,
    unit: tracker::UnitId,
    attempt: u32,
) -> Result<(), Stop> {
    if crate::fenced(fence, conn, unit, attempt)?.state == State::Recalling {
        return Err(Stop::Recalled);
    }
    if fence == crate::Fence::Claim
        && let Some(why) = tracker::not_counted(conn, unit, attempt).map_err(Error::from)?
    {
        return Err(Stop::CalledOff { why });
    }
    Ok(())
}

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
    build: Option<String>,
}

impl Row {
    fn began_by(&self) -> String {
        match self.build.as_deref().and_then(os::Build::parse) {
            Some(build) => format!("build {build}"),
            None => String::from(BUILD_NOT_NAMED),
        }
    }
}

pub const BUILD_NOT_NAMED: &str = "a build from before steps named the build that began them";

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
            None => insert_effect(
                change.sql(),
                &Began {
                    unit,
                    attempt,
                    seq,
                    kind,
                    build: &self.settings.build,
                },
                &input,
                now,
            )?,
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

    fn recorded<T: DeserializeOwned>(
        &mut self,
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
        let this_build = row.build.as_deref() == Some(self.settings.build.hex());
        let replays = row.kind == kind
            && if this_build {
                &recorded == input
            } else {
                asks_at_least(input, &recorded)
            };
        if !replays {
            let journal = format!("{} {}", row.kind, row.input);
            let program = format!("{kind} {input}");
            return Err(if this_build {
                Stop::Diverged {
                    seq,
                    journal,
                    program,
                }
            } else {
                self.handed_back_by_another_build(seq, &row, journal, program)?
            });
        }
        let Some(result) = row.result.as_deref() else {
            return Ok(Recorded::InFlight(row.id));
        };
        let value = match serde_json::from_str(result) {
            Ok(value) => value,
            Err(_) if this_build => {
                return Err(Error::Corrupt {
                    effect: row.id,
                    column: "result",
                    value: result.to_owned(),
                }
                .into());
            }
            Err(error) => {
                let journal = format!("{} {} with the result {result}", row.kind, row.input);
                let program = format!("a result it can read: {error}");
                return Err(self.handed_back_by_another_build(seq, &row, journal, program)?);
            }
        };
        tracing::debug!(
            name: "step.replayed",
            unit = self.unit.id.0,
            attempt = self.attempt,
            seq,
            kind,
            this_build,
            "step.replayed"
        );
        Ok(Recorded::Replayed(value))
    }

    fn handed_back_by_another_build(
        &mut self,
        seq: u32,
        row: &Row,
        journal: String,
        program: String,
    ) -> Result<Stop, Stop> {
        let stop = Stop::FromAnotherBuild {
            seq,
            began_by: row.began_by(),
            build: self.settings.build.clone(),
            journal,
            program,
        };
        if self.fence == crate::Fence::Claim {
            tracker::Runs::new(self.store)
                .do_not_count(
                    self.unit.id,
                    self.attempt,
                    &stop.to_string(),
                    self.clock.now(),
                )
                .map_err(Error::from)?;
        }
        Ok(stop)
    }

    fn find(&self, seq: u32) -> Result<Option<Row>, Error> {
        Ok(self
            .store
            .sql()?
            .query_row(
                "SELECT id, kind, input, result, build FROM effect WHERE unit = ?1 AND attempt = ?2 AND seq = ?3",
                params![self.unit.id.0, self.attempt, seq],
                |row| {
                    Ok(Row {
                        id: row.get(0)?,
                        kind: row.get(1)?,
                        input: row.get(2)?,
                        result: row.get(3)?,
                        build: row.get(4)?,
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
        let id = insert_effect(
            change.sql(),
            &Began {
                unit,
                attempt,
                seq,
                kind,
                build: &self.settings.build,
            },
            input,
            now,
        )?;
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

struct Began<'a> {
    unit: tracker::UnitId,
    attempt: u32,
    seq: u32,
    kind: &'a str,
    build: &'a os::Build,
}

fn insert_effect(
    conn: &rusqlite::Connection,
    began: &Began<'_>,
    input: &Value,
    now: Timestamp,
) -> Result<i64, Error> {
    conn.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at, build) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            began.unit.0,
            began.attempt,
            began.seq,
            began.kind,
            input.to_string(),
            now.as_millisecond(),
            began.build.hex()
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

fn asks_at_least(program: &Value, journal: &Value) -> bool {
    match (program, journal) {
        (Value::Object(program), Value::Object(journal)) => journal.iter().all(|(key, asked)| {
            program
                .get(key)
                .is_some_and(|asks| asks_at_least(asks, asked))
        }),
        (Value::Array(program), Value::Array(journal)) => {
            program.len() == journal.len()
                && program
                    .iter()
                    .zip(journal)
                    .all(|(asks, asked)| asks_at_least(asks, asked))
        }
        (program, journal) => program == journal,
    }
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::asks_at_least;

    #[test]
    fn a_program_may_ask_a_key_the_journal_lacks_at_any_depth() {
        let journal = json!({"prompt": "fix it", "may_run": [{"name": "tests"}]});
        let program = json!({
            "prompt": "fix it",
            "may_run": [{"name": "tests", "slots": ["gpu"]}],
            "silent_after": 600
        });
        assert!(asks_at_least(&program, &journal));
        assert!(
            !asks_at_least(&journal, &program),
            "a key the program dropped"
        );
    }

    #[test]
    fn a_changed_value_another_length_or_another_shape_does_not_replay() {
        let journal = json!({"prompt": "fix it", "may_run": [{"name": "tests"}], "limit": 600});
        for program in [
            json!({"prompt": "fix it now", "may_run": [{"name": "tests"}], "limit": 600}),
            json!({"prompt": "fix it", "may_run": [], "limit": 600}),
            json!({"prompt": "fix it", "may_run": [{"name": "tests"}, {"name": "lint"}], "limit": 600}),
            json!({"prompt": "fix it", "may_run": {"name": "tests"}, "limit": 600}),
            json!({"prompt": "fix it", "may_run": [{"name": "tests"}], "limit": 600.5}),
            json!({"prompt": "fix it", "may_run": [{"name": "tests"}], "limit": null}),
        ] {
            assert!(!asks_at_least(&program, &journal), "{program}");
        }
    }
}

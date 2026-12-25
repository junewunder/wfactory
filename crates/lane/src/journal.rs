use jiff::Timestamp;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use machines::unit::State;

use crate::divergence::{Divergence, bounded, divergence};
use crate::kept_input::{Difference, Kept, listed};
use crate::review::REVIEW_STEP;
use crate::session::SESSION_STEP;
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
        began_by_in_words(self.build.as_deref())
    }
}

pub(crate) fn began_by_in_words(build: Option<&str>) -> String {
    match build.and_then(os::Build::parse) {
        Some(build) => format!("wf build {build}"),
        None => String::from(BUILD_NOT_NAMED),
    }
}

pub const BUILD_NOT_NAMED: &str = "a wf build from before steps named the wf build that began them";

pub const ONLY_MAY_RUN_DIFFERS: &str = ". Only the session's may_run differs, as it does when the program lists its checks from a work tree the session has written to since: list them with cx.observe, whose replay answers with the listing it journaled";

fn diverged_hint(journaled: &str, asked: &str, recorded: &Value, input: &Value) -> String {
    let without_may_run = |value: &Value| {
        value.as_object().map(|fields| {
            let mut fields = fields.clone();
            fields.remove("may_run");
            fields
        })
    };
    let only_may_run_differs = journaled == SESSION_STEP
        && asked == SESSION_STEP
        && recorded.get("may_run") != input.get("may_run")
        && without_may_run(recorded) == without_may_run(input);
    if only_may_run_differs {
        String::from(ONLY_MAY_RUN_DIFFERS)
    } else {
        String::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "the unit has used {started} sessions and reviews since it was added or last requeued, and its factory allows {ceiling}: split the issue into smaller ones, or requeue the unit to allow {ceiling} more"
)]
pub struct SessionsUsedUp {
    pub started: u32,
    pub ceiling: u32,
}

const CONTINUES: &str = "continues";

fn sessions_used_up(
    conn: &rusqlite::Connection,
    unit: tracker::UnitId,
    kind: &str,
    input: &Value,
    ceiling: Option<u32>,
) -> Result<Option<SessionsUsedUp>, Error> {
    let counts = match kind {
        SESSION_STEP => true,
        REVIEW_STEP => input.get(CONTINUES).is_none(),
        _ => false,
    };
    let Some(ceiling) = ceiling.filter(|_| counts) else {
        return Ok(None);
    };
    let started = tracker::sessions_since_requeue(conn, unit)?;
    Ok((started >= ceiling).then_some(SessionsUsedUp { started, ceiling }))
}

#[derive(Debug, Clone)]
pub(crate) struct HandedBack {
    seq: u32,
    began_by: String,
    build: os::Build,
    journal: String,
    program: String,
}

impl HandedBack {
    pub(crate) fn seq(&self) -> u32 {
        self.seq
    }

    pub(crate) fn stop(&self) -> Stop {
        Stop::FromAnotherBuild {
            seq: self.seq,
            began_by: self.began_by.clone(),
            build: self.build.clone(),
            journal: self.journal.clone(),
            program: self.program.clone(),
        }
    }
}

impl Cx<'_> {
    pub(crate) fn unless_stopped(&self) -> Result<(), Stop> {
        if let Some(on) = &self.suspended {
            return Err(Stop::Suspended { on: on.clone() });
        }
        if let Some(back) = &self.handed_back {
            return Err(back.stop());
        }
        if let Some(used_up) = self.sessions_used_up {
            return Err(Stop::SessionsUsedUp(used_up));
        }
        if let Some(reached) = &self.previewed {
            return Err(reached.stop());
        }
        Ok(())
    }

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
        self.unless_stopped()?;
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
        let recorded = self.recorded(seq, kind, &input)?;
        self.unless_previewing(seq, kind, &recorded)?;
        let in_flight = match recorded {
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
        self.unless_stopped()?;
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
        let recorded = self.recorded(seq, kind, &input)?;
        self.unless_previewing(seq, kind, &recorded)?;
        let in_flight = match recorded {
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
                    build: &self.settings.build.build().map_err(Error::from)?,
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

    pub(crate) fn as_begun_by_another_build<T>(
        &mut self,
        kind: &'static str,
        asked: T,
    ) -> Result<T, Stop>
    where
        T: Serialize + DeserializeOwned + Kept,
    {
        self.unless_stopped()?;
        let seq = self.next_seq;
        let Some(row) = self.find(seq)? else {
            return Ok(asked);
        };
        let build = self.settings.build.build().map_err(Error::from)?;
        if row.kind != kind || row.build.as_deref() == Some(build.hex()) {
            return Ok(asked);
        }
        if row.result.is_none() && self.found_by_tag(seq)?.is_none() {
            return Ok(asked);
        }
        let written: Value = serde_json::from_str(&row.input).map_err(|_| Error::Corrupt {
            effect: row.id,
            column: "input",
            value: row.input.clone(),
        })?;
        let asks = serde_json::to_value(&asked).map_err(Error::from)?;
        if written == asks {
            return Ok(asked);
        }
        let difference = Difference::between(&written, &asks);
        let Ok(begun) = serde_json::from_value::<T>(written.clone()) else {
            return Ok(asked);
        };
        let reread = serde_json::to_value(&begun).map_err(Error::from)?;
        if reread != written || !difference.leaves_the_work_as_it_was::<T>() {
            return Ok(asked);
        }
        if row.result.is_none() {
            self.kept_begun_input = Some(seq);
        }
        if !self.previewing {
            tracing::info!(
                name: "step.kept_begun_input",
                unit = self.unit.id.0,
                attempt = self.attempt,
                seq,
                kind,
                effect = row.id,
                began_by = row.began_by(),
                added = listed(difference.added()),
                changed = listed(difference.changed()),
                "step.kept_begun_input"
            );
        }
        Ok(begun)
    }

    pub(crate) fn legacy_worker_finished(&self) -> Result<Option<bool>, Error> {
        Ok(self
            .store
            .sql()?
            .query_row(
                "SELECT result IS NOT NULL FROM effect WHERE unit=?1 AND attempt=?2 AND seq=?3
                AND kind IN ('session','review') AND session_start IS NULL
                AND json_valid(input) AND json_type(input,'$.provider') IS NULL",
                params![self.unit.id.0, self.attempt, self.next_seq],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub(crate) fn next_session_begun(&mut self) -> Result<Option<i64>, Stop> {
        let Some(row) = self
            .find(self.next_seq)?
            .filter(|row| row.kind == crate::session::SESSION_STEP)
        else {
            return Ok(None);
        };
        let has_begun = row.result.is_some() || self.found_by_tag(self.next_seq)?.is_some();
        Ok(has_begun.then_some(row.id))
    }

    pub(crate) fn next_session_was_an_owners(&self) -> Result<bool, Error> {
        Ok(self.store.sql()?.query_row(
            "SELECT EXISTS (SELECT 1 FROM effect WHERE unit = ?1 AND attempt = ?2 AND seq = ?3
             AND kind = ?4 AND json_valid(result)
             AND json_extract(result, '$.owner.provider') = ?5)",
            params![
                self.unit.id.0,
                self.attempt,
                self.next_seq,
                crate::session::SESSION_STEP,
                crate::session::OWNERS_SESSION
            ],
            |row| row.get(0),
        )?)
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

    pub(crate) fn next_step_kind(&self) -> Result<Option<String>, Error> {
        Ok(self.find(self.next_seq)?.map(|row| row.kind))
    }

    fn unless_previewing<T>(
        &mut self,
        seq: u32,
        kind: &str,
        recorded: &Recorded<T>,
    ) -> Result<(), Stop> {
        if !self.previewing {
            return Ok(());
        }
        let begun = match recorded {
            Recorded::Replayed(_) => return Ok(()),
            Recorded::InFlight(_) => true,
            Recorded::Nothing => false,
        };
        Err(self.preview_reached(seq, kind, begun, false))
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
        let build = self.settings.build.build().map_err(Error::from)?;
        let this_build = row.build.as_deref() == Some(build.hex());
        if row.kind != kind || &recorded != input {
            let Divergence { journal, program } = divergence(&row.kind, &recorded, kind, input);
            return Err(if this_build {
                Stop::Diverged {
                    seq,
                    unit: self.unit.id,
                    attempt: self.attempt,
                    effect: row.id,
                    hint: diverged_hint(&row.kind, kind, &recorded, input),
                    journal,
                    program,
                }
            } else {
                self.handed_back_by_another_build(seq, &row, build, journal, program)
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
                let journal = format!(
                    "{} {} with the result {}",
                    row.kind,
                    bounded(&recorded),
                    bounded(&Value::from(result))
                );
                let program = format!("a result it can read: {error}");
                return Err(self.handed_back_by_another_build(seq, &row, build, journal, program));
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
        build: os::Build,
        journal: String,
        program: String,
    ) -> Stop {
        let back = HandedBack {
            seq,
            began_by: row.began_by(),
            build,
            journal,
            program,
        };
        let stop = back.stop();
        self.handed_back = Some(back);
        stop
    }

    pub(crate) fn journal_holds(&self, seq: u32) -> Result<bool, Error> {
        Ok(self.find(seq)?.is_some())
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
        if kind == tracker::PULL_REQUEST_LANDED_STEP {
            crate::fenced(fence, change.sql(), unit, attempt)?;
        } else {
            refuse_unless_live(fence, change.sql(), unit, attempt)?;
        }
        if let Some(used_up) =
            sessions_used_up(change.sql(), unit, kind, input, self.settings.max_sessions)?
        {
            self.sessions_used_up = Some(used_up);
            return Err(Stop::SessionsUsedUp(used_up));
        }
        let id = insert_effect(
            change.sql(),
            &Began {
                unit,
                attempt,
                seq,
                kind,
                build: &self.settings.build.build().map_err(Error::from)?,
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

pub(crate) fn read_journaled<T: DeserializeOwned>(
    effect: i64,
    column: &'static str,
    text: &str,
    began_by: Option<&str>,
    this: &os::ThisBuild,
) -> Result<Option<T>, Error> {
    let error = match serde_json::from_str(text) {
        Ok(value) => return Ok(Some(value)),
        Err(error) => error,
    };
    if began_by == Some(this.build()?.hex()) {
        return Err(Error::Corrupt {
            effect,
            column,
            value: text.to_owned(),
        });
    }
    tracing::warn!(
        name: "step.unread_from_another_build",
        effect,
        column,
        began_by,
        why = %error,
        "step.unread_from_another_build"
    );
    Ok(None)
}

pub(crate) fn refuse_unless_live(
    fence: crate::Fence,
    conn: &rusqlite::Connection,
    unit: tracker::UnitId,
    attempt: u32,
) -> Result<(), Stop> {
    if crate::fenced(fence, conn, unit, attempt)?.state == State::Recalling {
        return Err(Stop::Recalled);
    }
    if fence == crate::Fence::Claim {
        refuse_if_called_off(conn, unit, attempt)?;
    }
    Ok(())
}

fn refuse_if_called_off(
    conn: &rusqlite::Connection,
    unit: tracker::UnitId,
    attempt: u32,
) -> Result<(), Stop> {
    let asked = tracker::called_off(conn, unit, attempt).map_err(Error::from)?;
    let why = match asked {
        Some(why) => Some(why),
        None => tracker::not_counted(conn, unit, attempt).map_err(Error::from)?,
    };
    why.map_or(Ok(()), |why| Err(Stop::CalledOff { why }))
}

#[cfg(test)]
pub(crate) const INPUT_PINNED: &str = "a long step's journaled input changed for an ask with nothing optional set, so at the next rollout a session in flight keeps going only if the wf build after it reads the journaled input whole, and is handed back otherwise; a review in flight is handed back: leave a new field out when it has its default, with skip_serializing_if, so those attempts replay; or, if the change is meant, update the pinned text and know that the rollout hands back what is in flight";

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::INPUT_PINNED;
    use crate::review::ReviewStep;
    use crate::{Ask, ReviewAsk};

    #[test]
    fn a_session_and_a_review_with_nothing_optional_set_are_journaled_as_pinned() {
        let session = Ask {
            prompt: String::from("fix it"),
            time_limit: SignedDuration::from_mins(10),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            may_run: Vec::new(),
            may_start: Vec::new(),
            may_prove: Vec::new(),
            read_first: Vec::new(),
            worker: None,
            continues: None,
            silent_after: None,
        };
        assert_eq!(
            serde_json::to_string(&crate::session::Selected::new(
                session,
                &crate::ClaudeCode::new("test")
            ))
            .unwrap(),
            r#"{"prompt":"fix it","time_limit":"PT10M","memory_max":null,"may_run":[]}"#,
            "{INPUT_PINNED}"
        );
        let review = ReviewStep {
            ask: ReviewAsk {
                prompt: String::from("read it"),
                read_first: Vec::new(),
                time_limit: SignedDuration::from_mins(10),
                worker: None,
                asks_what_else: false,
                another_approach: None,
            },
            commit: String::from("abc"),
            continues: None,
        };
        assert_eq!(
            serde_json::to_string(&crate::session::Selected::new(
                review,
                &crate::ClaudeCode::new("test")
            ))
            .unwrap(),
            r#"{"prompt":"read it","time_limit":"PT10M","commit":"abc"}"#,
            "{INPUT_PINNED}"
        );
    }
}

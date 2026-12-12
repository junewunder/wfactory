#![deny(clippy::print_stdout, clippy::print_stderr)]

mod error;
mod schema;

use std::path::Path;
use std::time::Duration;

use jiff::Timestamp;
use machines::{Machine, step};
use rusqlite::{Connection, Row, Transaction, TransactionBehavior, params};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

pub use crate::error::Error;
#[cfg(feature = "stores-before-the-unit-rename")]
pub use crate::schema::create_before_the_unit_rename;
pub use crate::schema::{
    BRANCH_TAG_BYTES, BRANCH_TAG_KEY, STORE_ID_KEY, VERSION as SCHEMA_VERSION,
};

pub const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

pub struct Store {
    conn: Connection,
    id: Uuid,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Transition {
    pub id: i64,
    pub machine: String,
    pub subject: i64,
    pub at: Timestamp,
    pub from: String,
    pub event: String,
    pub to: String,
    pub actor: String,
    pub note: String,
    pub detail: Value,
}

struct Recorded {
    machine: &'static str,
    subject: i64,
    from: String,
    event: String,
    to: String,
    actor: String,
    note: String,
    detail: String,
}

#[must_use = "a change that is not committed is rolled back and never logged"]
pub struct Change<'store> {
    tx: Transaction<'store>,
    recorded: Vec<Recorded>,
}

impl Store {
    pub fn open(path: &Path, id_if_new: Uuid) -> Result<Store, Error> {
        let (conn, id) = schema::open(path, id_if_new)?;
        Ok(Store { conn, id })
    }

    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn sql(&self) -> &Connection {
        &self.conn
    }

    pub fn change(&mut self) -> Result<Change<'_>, Error> {
        Ok(Change {
            tx: self
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)?,
            recorded: Vec::new(),
        })
    }

    pub fn transitions(&self, machine: &str, subject: i64) -> Result<Vec<Transition>, Error> {
        self.conn
            .prepare(
                "SELECT id, machine, subject, at, from_state, event, to_state, actor, note, detail
                 FROM transition WHERE machine = ?1 AND subject = ?2 ORDER BY id",
            )?
            .query_map(params![machine, subject], TransitionRow::read)?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .map(TransitionRow::into_transition)
            .collect()
    }
}

impl Change<'_> {
    pub fn sql(&self) -> &Connection {
        &self.tx
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "one call carries every column of a transition row"
    )]
    pub fn transition<M: Machine>(
        &mut self,
        subject: i64,
        from: M,
        event: M::Event,
        actor: &str,
        note: &str,
        detail: Value,
        now: Timestamp,
    ) -> Result<M, Error> {
        let to = step(from, event)?;
        let detail = detail.to_string();
        self.tx.execute(
            "INSERT INTO transition (machine, subject, at, from_state, event, to_state, actor, note, detail)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                M::NAME,
                subject,
                now.as_millisecond(),
                from.to_string(),
                event.to_string(),
                to.to_string(),
                actor,
                note,
                detail
            ],
        )?;
        self.recorded.push(Recorded {
            machine: M::NAME,
            subject,
            from: from.to_string(),
            event: event.to_string(),
            to: to.to_string(),
            actor: actor.to_owned(),
            note: note.to_owned(),
            detail,
        });
        Ok(to)
    }

    pub fn commit(self) -> Result<(), Error> {
        self.tx.commit()?;
        for recorded in self.recorded {
            tracing::info!(
                name: "transition",
                machine = recorded.machine,
                id = recorded.subject,
                from = recorded.from,
                event = recorded.event,
                to = recorded.to,
                actor = recorded.actor,
                note = recorded.note,
                detail = recorded.detail,
                "transition"
            );
        }
        Ok(())
    }
}

struct TransitionRow {
    id: i64,
    machine: String,
    subject: i64,
    at: i64,
    from: String,
    event: String,
    to: String,
    actor: String,
    note: String,
    detail: String,
}

impl TransitionRow {
    fn read(row: &Row<'_>) -> rusqlite::Result<TransitionRow> {
        Ok(TransitionRow {
            id: row.get(0)?,
            machine: row.get(1)?,
            subject: row.get(2)?,
            at: row.get(3)?,
            from: row.get(4)?,
            event: row.get(5)?,
            to: row.get(6)?,
            actor: row.get(7)?,
            note: row.get(8)?,
            detail: row.get(9)?,
        })
    }

    fn into_transition(self) -> Result<Transition, Error> {
        let corrupt = |column: &'static str, value: String| Error::Corrupt {
            table: "transition",
            id: self.id,
            column,
            value,
        };
        let at =
            Timestamp::from_millisecond(self.at).map_err(|_| corrupt("at", self.at.to_string()))?;
        let detail = serde_json::from_str(&self.detail)
            .map_err(|_| corrupt("detail", self.detail.clone()))?;
        Ok(Transition {
            id: self.id,
            machine: self.machine,
            subject: self.subject,
            at,
            from: self.from,
            event: self.event,
            to: self.to,
            actor: self.actor,
            note: self.note,
            detail,
        })
    }
}

use machines::Illegal;
use machines::task::State;

use crate::TaskId;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("task {0}: no such task")]
    NoSuchTask(TaskId),
    #[error("a task needs a title that is not empty")]
    EmptyTitle,
    #[error(transparent)]
    Illegal(#[from] Illegal),
    #[error("task {id}: attempt {attempt} no longer holds it (now at attempt {current}, {state})")]
    Stale {
        id: TaskId,
        attempt: u32,
        current: u32,
        state: State,
    },
    #[error("task {id}: the lease of attempt {attempt} ran out at {until}")]
    LeaseLapsed {
        id: TaskId,
        attempt: u32,
        until: jiff::Timestamp,
    },
    #[error("task {id}: column {column} holds {value:?}, which is not a valid value")]
    Corrupt {
        id: TaskId,
        column: &'static str,
        value: String,
    },
    #[error("the lease length must be positive and fit in a timestamp, got {ttl}")]
    BadTtl { ttl: jiff::SignedDuration },
    #[error("task {id}: entering claimed by {event} needs a holder and a lease")]
    ClaimWithoutLease {
        id: TaskId,
        event: machines::task::Event,
    },
    #[error(
        "the state database is at schema version {found}, newer than this wf understands ({supported}): upgrade wf"
    )]
    SchemaTooNew { found: i64, supported: i64 },
    #[error("the state database is at schema version {found}, which no wf ever wrote")]
    SchemaUnknown { found: i64 },
    #[error("the state database: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

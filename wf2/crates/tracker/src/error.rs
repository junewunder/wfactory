use machines::Illegal;
use machines::task::State;

use crate::{CandidateId, TaskId};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("task {0}: no such task")]
    NoSuchTask(TaskId),
    #[error("a task needs a title that is not empty")]
    EmptyTitle,
    #[error("a task needs a kind that is not empty")]
    EmptyKind,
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
    #[error("task {id}: entering {state} by {event} needs a candidate")]
    LandingWithoutCandidate {
        id: TaskId,
        event: machines::task::Event,
        state: State,
    },
    #[error("task {id}: candidate {candidate} is no longer being landed (the task is {state})")]
    NotLanding {
        id: TaskId,
        candidate: CandidateId,
        state: State,
    },
    #[error("candidate {0}: no such candidate")]
    NoSuchCandidate(CandidateId),
    #[error(transparent)]
    Store(store::Error),
    #[error("the state database: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

impl From<store::Error> for Error {
    fn from(error: store::Error) -> Error {
        match error {
            store::Error::Illegal(illegal) => Error::Illegal(illegal),
            store::Error::Sqlite(sqlite) => Error::Sqlite(sqlite),
            other => Error::Store(other),
        }
    }
}

use machines::Illegal;
use machines::task::State;

use crate::{CandidateId, GATE_NAME_RULE, LABEL_NAME_RULE, On, SCHEDULE_NAME_RULE, TaskId};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("task {0}: no such task")]
    NoSuchTask(TaskId),
    #[error("a task needs a title that is not empty")]
    EmptyTitle,
    #[error("a task needs a kind that is not empty")]
    EmptyKind,
    #[error(
        "a task starts from a full commit id, 40 or 64 lowercase hex digits, and {0:?} is not one: resolve it in the checkout first"
    )]
    NotACommitId(String),
    #[error("a task's key names what it is about, such as mage/fireball, and cannot be empty")]
    EmptyKey,
    #[error("{0:?} is not a label name: {LABEL_NAME_RULE}")]
    BadLabelName(String),
    #[error(transparent)]
    Illegal(#[from] Illegal),
    #[error("task {id}: attempt {attempt} no longer holds it (now at attempt {current}, {state})")]
    Stale {
        id: TaskId,
        attempt: u32,
        current: u32,
        state: State,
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
    #[error("{0:?} is not a gate name: {GATE_NAME_RULE}")]
    BadGateName(String),
    #[error("a gate needs a title that is not empty")]
    EmptyGateTitle,
    #[error("a gate named {0} already exists: `tracker gate list` shows it")]
    GateExists(String),
    #[error(
        "no gate named {0}: `tracker gate list` shows the gates and `tracker gate add` adds one"
    )]
    NoSuchGate(String),
    #[error("passing a gate needs a note saying why it is passed")]
    EmptyPassNote,
    #[error("gate {name} was passed at {at}: {note}; a gate is passed once and stays passed")]
    AlreadyPassed {
        name: String,
        at: jiff::Timestamp,
        note: String,
    },
    #[error("gate {name}: column {column} holds {value:?}, which is not a valid value")]
    CorruptGate {
        name: String,
        column: &'static str,
        value: String,
    },
    #[error("task {id} {title:?} cannot need itself")]
    NeedsItself { id: TaskId, title: String },
    #[error(
        "task {id} {title:?} cannot need task {on} {on_title:?}: task {on} already needs task {id}, directly or through other tasks, so neither could ever start"
    )]
    NeedCycle {
        id: TaskId,
        title: String,
        on: TaskId,
        on_title: String,
    },
    #[error("task {id} already needs {on}")]
    AlreadyNeeds { id: TaskId, on: On },
    #[error("task {id} does not need {on}")]
    NoSuchNeed { id: TaskId, on: On },
    #[error("{0:?} is not a scheduled function's name: {SCHEDULE_NAME_RULE}")]
    BadScheduleName(String),
    #[error(
        "the scheduled function {name} is running in {holder} since {since}: it can be run again once that run ends or its interval has passed"
    )]
    ScheduleRunning {
        name: String,
        holder: String,
        since: jiff::Timestamp,
    },
    #[error(
        "scheduled function {name}: column {column} holds {value:?}, which is not a valid value"
    )]
    CorruptSchedule {
        name: String,
        column: &'static str,
        value: String,
    },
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

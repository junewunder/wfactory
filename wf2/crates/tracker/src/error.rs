use machines::Illegal;
use machines::task::State;

use crate::{
    CandidateId, LABEL_NAME_RULE, OPTION_KEY_RULE, On, QUESTION_NAME_RULE, QuestionId, QuestionRef,
    SCHEDULE_NAME_RULE, TaskId,
};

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
    #[error("run {0}: no such run")]
    NoSuchRun(crate::RunId),
    #[error("no run is open: start one with up --lanes N")]
    NoOpenRun,
    #[error("no run is open, so up needs --lanes N to start one")]
    FirstUpNeedsLanes,
    #[error("run {id}: column {column} holds {value:?}, which is not a valid value")]
    CorruptRun {
        id: crate::RunId,
        column: &'static str,
        value: String,
    },
    #[error("candidate {0}: no such candidate")]
    NoSuchCandidate(CandidateId),
    #[error("{0:?} is not a question name: {QUESTION_NAME_RULE}")]
    BadQuestionName(String),
    #[error("a question needs a title that is not empty")]
    EmptyQuestionTitle,
    #[error("a question named {0} already exists: `tracker question show {0}` shows it")]
    QuestionExists(String),
    #[error(
        "no question {0}: `tracker question list` shows the questions and `tracker question add` adds one"
    )]
    NoSuchQuestion(QuestionRef),
    #[error(
        "a question offers two or more options or none: the one option {0} leaves nothing to choose"
    )]
    OneOption(String),
    #[error("the question offers option {0} twice: each option has a key of its own")]
    RepeatedOption(String),
    #[error("{0:?} is not an option key: {OPTION_KEY_RULE}")]
    BadOptionKey(String),
    #[error("option {0}: both its label and what choosing it changes are needed")]
    IncompleteOption(String),
    #[error("the default {default} is not one of the question's options: {offered}")]
    DefaultNotOffered { default: String, offered: String },
    #[error("the default {0} needs options to choose from: add them with --option")]
    DefaultWithoutOptions(String),
    #[error("{0} a question needs a note saying why")]
    EmptyResolutionNote(&'static str),
    #[error("{question} {title:?} offers options: answer it with one of its keys: {offered}")]
    AnswerNeedsKey {
        question: QuestionRef,
        title: String,
        offered: String,
    },
    #[error("{question} {title:?} offers no option {key}: its keys are {offered}")]
    KeyNotOffered {
        question: QuestionRef,
        title: String,
        key: String,
        offered: String,
    },
    #[error("{question} {title:?} offers no options, so it is answered without a key, not {key}")]
    KeyWithoutOptions {
        question: QuestionRef,
        title: String,
        key: String,
    },
    #[error(
        "{question} {title:?} was already {first}; a question is answered or withdrawn once and never changed after"
    )]
    AlreadyResolved {
        question: QuestionRef,
        title: String,
        first: String,
    },
    #[error("question {id}: column {column} holds {value:?}, which is not a valid value")]
    CorruptQuestion {
        id: QuestionId,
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
    #[error(
        "check run of step {effect}: column {column} holds {value:?}, which is not a valid value"
    )]
    CorruptCheckRun {
        effect: i64,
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

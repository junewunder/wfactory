use std::fmt::Display;

use jiff::Timestamp;
use machines::task::{Event, State};
use serde::{Serialize, Serializer};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct TaskId(pub i64);

impl Display for TaskId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

fn as_text<T: Display, S: Serializer>(value: &T, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(value)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Task {
    pub id: TaskId,
    pub title: String,
    pub body: String,
    pub kind: String,
    #[serde(serialize_with = "as_text")]
    pub state: State,
    pub attempt: u32,
    pub holder: Option<String>,
    pub lease_until: Option<Timestamp>,
    pub created_at: Timestamp,
    pub refusals: u32,
    pub candidate: Option<CandidateId>,
    pub starts_from: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct CandidateId(pub i64);

impl Display for CandidateId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Candidate {
    pub id: CandidateId,
    pub task: TaskId,
    pub attempt: u32,
    pub commit: String,
    pub base: String,
    pub handed_at: Timestamp,
    pub checked: Value,
    pub checks: Value,
    pub refusal: Option<Value>,
    pub landed: Option<String>,
    pub put_backs: u32,
    pub steps_from: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HandOff {
    pub commit: String,
    pub base: String,
    pub checked: Value,
    pub checks: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Taken {
    pub task: Task,
    pub candidate: Candidate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Transition {
    pub id: i64,
    pub task: TaskId,
    pub at: Timestamp,
    #[serde(serialize_with = "as_text")]
    pub from: State,
    #[serde(serialize_with = "as_text")]
    pub event: Event,
    #[serde(serialize_with = "as_text")]
    pub to: State,
    pub attempt: u32,
    pub actor: String,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Claim {
    pub task: Task,
    pub attempt: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Wait {
    Empty,
    QueueFull,
    Blocked { in_flight: u32 },
}

impl Display for Wait {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Wait::Empty => write!(f, "nothing queued"),
            Wait::QueueFull => write!(
                f,
                "the landing queue is full: tasks wait until the lander takes some"
            ),
            Wait::Blocked { in_flight: 0 } => write!(
                f,
                "every queued task waits on a need that only the owner can meet now: pass its gate, or requeue, unpark or add the task it needs (tracker list shows what each waits on)"
            ),
            Wait::Blocked { in_flight } => write!(
                f,
                "every queued task waits on a need: {in_flight} tasks being worked or landed may meet some"
            ),
        }
    }
}

pub const GATE_PREFIX: &str = "gate:";
pub const GATE_NAME_RULE: &str =
    "a gate name is lowercase letters, digits and dashes, such as api-review";

pub fn is_gate_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum On {
    Task(TaskId),
    Gate(String),
}

impl Display for On {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            On::Task(id) => write!(f, "task {id}"),
            On::Gate(name) => write!(f, "{GATE_PREFIX}{name}"),
        }
    }
}

impl std::str::FromStr for On {
    type Err = String;

    fn from_str(text: &str) -> Result<On, String> {
        if let Some(name) = text.strip_prefix(GATE_PREFIX) {
            return if is_gate_name(name) {
                Ok(On::Gate(name.to_owned()))
            } else {
                Err(format!("{name:?} is not a gate name: {GATE_NAME_RULE}"))
            };
        }
        text.parse().map(|id| On::Task(TaskId(id))).map_err(|_| {
            format!(
                "{text:?} is neither a task id such as 4 nor a gate such as {GATE_PREFIX}api-review"
            )
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Needed {
    Task {
        id: TaskId,
        title: String,
        #[serde(serialize_with = "as_text")]
        state: State,
    },
    Gate {
        name: String,
        title: String,
        passed: bool,
    },
}

impl Needed {
    pub fn met(&self) -> bool {
        match self {
            Needed::Task { state, .. } => *state == State::Done,
            Needed::Gate { passed, .. } => *passed,
        }
    }

    pub fn on(&self) -> On {
        match self {
            Needed::Task { id, .. } => On::Task(*id),
            Needed::Gate { name, .. } => On::Gate(name.clone()),
        }
    }
}

impl Display for Needed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Needed::Task { id, title, state } => write!(f, "{title:?} (task {id}, {state})"),
            Needed::Gate {
                name,
                title,
                passed,
            } => {
                let passed = if *passed { "passed" } else { "not passed" };
                write!(f, "{title:?} ({GATE_PREFIX}{name}, {passed})")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Need {
    pub task: TaskId,
    pub on: Needed,
    pub met: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Passed {
    pub at: Timestamp,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Gate {
    pub name: String,
    pub title: String,
    pub created_at: Timestamp,
    pub passed: Option<Passed>,
    pub waiting: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewTask<'a> {
    pub title: &'a str,
    pub body: &'a str,
    pub kind: &'a str,
    pub needs: &'a [On],
    pub starts_from: Option<&'a str>,
}

pub fn is_commit_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64)
        && text
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

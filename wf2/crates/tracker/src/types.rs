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
}

impl Display for Wait {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Wait::Empty => write!(f, "nothing queued"),
            Wait::QueueFull => write!(
                f,
                "the landing queue is full: tasks wait until the lander takes some"
            ),
        }
    }
}

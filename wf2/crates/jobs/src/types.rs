use std::collections::BTreeMap;
use std::fmt::Display;
use std::path::PathBuf;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use machines::job::State;
use os::{JobName, Memory};
use serde::{Deserialize, Serialize, Serializer};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct JobId(pub i64);

impl Display for JobId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

fn as_text<T: Display, S: Serializer>(value: &T, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(value)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub command: Vec<String>,
    pub dir: PathBuf,
    pub env: BTreeMap<String, String>,
    pub output_dir: PathBuf,
    pub memory_max: Option<u64>,
    pub memory_needed: Option<u64>,
    pub stop_timeout: Duration,
    pub tag: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSpec {
    pub command: Vec<String>,
    pub dir: PathBuf,
    pub output: PathBuf,
    pub memory_max: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_needed: Option<u64>,
    pub stop_timeout: SignedDuration,
    pub env_names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "how", rename_all = "snake_case")]
pub enum Ended {
    Exited { code: i32 },
    Signaled { signal: i32 },
    OutOfMemory,
    Stopped,
    Lost { why: String },
}

impl Ended {
    pub fn how(&self) -> &'static str {
        match self {
            Ended::Exited { .. } => "exited",
            Ended::Signaled { .. } => "signaled",
            Ended::OutOfMemory => "out_of_memory",
            Ended::Stopped => "stopped",
            Ended::Lost { .. } => "lost",
        }
    }
}

impl Display for Ended {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Ended::Exited { code } => write!(f, "exit code {code}"),
            Ended::Signaled { signal } => write!(f, "signal {signal}"),
            Ended::OutOfMemory => write!(f, "out of memory"),
            Ended::Stopped => write!(f, "stopped"),
            Ended::Lost { why } => write!(f, "lost: {why}"),
        }
    }
}

impl From<os::How> for Ended {
    fn from(how: os::How) -> Ended {
        match how {
            os::How::Exited { code } => Ended::Exited { code },
            os::How::Signaled { signal } => Ended::Signaled { signal },
            os::How::OutOfMemory => Ended::OutOfMemory,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ending {
    #[serde(flatten)]
    pub ended: Ended,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_peak: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_ns: Option<u64>,
}

impl Ending {
    pub fn succeeded(&self) -> bool {
        self.ended == Ended::Exited { code: 0 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Job {
    pub id: JobId,
    pub name: JobName,
    pub tag: Option<String>,
    #[serde(serialize_with = "as_text")]
    pub state: State,
    pub spec: StoredSpec,
    pub launched_at: Timestamp,
    pub ended_at: Option<Timestamp>,
    pub ending: Option<Ending>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    pub launch_timeout: SignedDuration,
    pub memory_reserve: u64,
}

pub const DEFAULT_LAUNCH_TIMEOUT: SignedDuration = SignedDuration::from_secs(30);
pub const DEFAULT_MEMORY_RESERVE: u64 = 3 << 30;

impl Default for Policy {
    fn default() -> Policy {
        Policy {
            launch_timeout: DEFAULT_LAUNCH_TIMEOUT,
            memory_reserve: DEFAULT_MEMORY_RESERVE,
        }
    }
}

pub fn bytes_in_words(bytes: u64) -> String {
    const GIB: u64 = 1 << 30;
    const MIB: u64 = 1 << 20;
    if bytes >= GIB {
        format!("{}.{} GiB", bytes / GIB, (bytes % GIB) * 10 / GIB)
    } else {
        format!("{} MiB", bytes.div_ceil(MIB))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Promise {
    pub job: JobId,
    pub name: JobName,
    pub tag: Option<String>,
    pub needed: u64,
    pub held: Memory,
    pub yet_to_grow: u64,
}

impl Promise {
    pub fn of(job: &Job, needed: u64, held: Memory) -> Promise {
        let yet_to_grow = match held {
            Memory::Known { bytes } => needed.saturating_sub(bytes),
            Memory::Unknown { .. } => needed,
        };
        Promise {
            job: job.id,
            name: job.name.clone(),
            tag: job.tag.clone(),
            needed,
            held,
            yet_to_grow,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Room {
    pub available: Memory,
    pub reserve: u64,
    pub promised: Vec<Promise>,
}

impl Room {
    pub fn held_for_others(&self) -> u64 {
        self.promised
            .iter()
            .fold(0, |sum, promise| sum.saturating_add(promise.yet_to_grow))
    }

    pub fn left(&self) -> Option<u64> {
        self.available.known().map(|available| {
            available
                .saturating_sub(self.reserve)
                .saturating_sub(self.held_for_others())
        })
    }

    pub fn admits(&self, needed: u64) -> bool {
        self.left().is_some_and(|left| left >= needed)
    }

    pub fn promised_to(&self) -> Vec<JobId> {
        self.promised.iter().map(|promise| promise.job).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NoRoom {
    pub needed: u64,
    pub room: Room,
}

impl Display for NoRoom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let room = &self.room;
        let available = match &room.available {
            Memory::Known { bytes } => bytes_in_words(*bytes),
            Memory::Unknown { why } => format!("unknown ({why})"),
        };
        write!(
            f,
            "no room: it needs {} free, and {} is left to admit into: {available} available, less {} kept back for the rest of the machine, less {} that running jobs have yet to grow into",
            bytes_in_words(self.needed),
            room.left()
                .map_or_else(|| String::from("nothing"), bytes_in_words),
            bytes_in_words(room.reserve),
            bytes_in_words(room.held_for_others())
        )
    }
}

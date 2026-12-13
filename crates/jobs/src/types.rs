use std::collections::BTreeMap;
use std::fmt::Display;
use std::path::PathBuf;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use machines::job::State;
use os::{JobName, Memory, Sandbox};
use serde::{Deserialize, Serialize, Serializer};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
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
    pub slots: Vec<String>,
    pub stop_timeout: Duration,
    pub time_limit: Option<SignedDuration>,
    pub tag: Option<String>,
    pub sandbox: Option<Sandbox>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSpec {
    pub command: Vec<String>,
    pub dir: PathBuf,
    pub output: PathBuf,
    pub memory_max: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_needed: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slots: Vec<String>,
    pub stop_timeout: SignedDuration,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_limit: Option<SignedDuration>,
    pub env_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<Sandbox>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_sha256: Option<String>,
}

pub fn env_sha256(env: &BTreeMap<String, String>) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    for (name, value) in env {
        for part in [name, value] {
            hasher.update((part.len() as u64).to_le_bytes());
            hasher.update(part.as_bytes());
        }
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    pub launch_timeout: SignedDuration,
    pub memory_reserve: u64,
    pub slots: BTreeMap<String, u32>,
    pub machine_file: Option<PathBuf>,
}

pub const DEFAULT_LAUNCH_TIMEOUT: SignedDuration = SignedDuration::from_secs(30);
pub const DEFAULT_MEMORY_RESERVE: u64 = 3 << 30;

impl Default for Policy {
    fn default() -> Policy {
        Policy {
            launch_timeout: DEFAULT_LAUNCH_TIMEOUT,
            memory_reserve: DEFAULT_MEMORY_RESERVE,
            slots: BTreeMap::new(),
            machine_file: None,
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
    pub name: JobName,
    pub ours: Option<JobId>,
    pub tag: Option<String>,
    pub needed: u64,
    pub held: Memory,
    pub yet_to_grow: u64,
}

impl Promise {
    pub fn of(name: &JobName, needed: u64, held: Memory) -> Promise {
        let yet_to_grow = match held {
            Memory::Known { bytes } => needed.saturating_sub(bytes),
            Memory::Unknown { .. } => needed,
        };
        Promise {
            name: name.clone(),
            ours: None,
            tag: None,
            needed,
            held,
            yet_to_grow,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Slot {
    pub name: String,
    pub capacity: Option<u32>,
    pub held_by: Vec<JobName>,
}

impl Slot {
    pub fn has_room(&self) -> bool {
        self.capacity
            .is_none_or(|capacity| self.held_by.len() < capacity as usize)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Room {
    pub available: Memory,
    pub reserve: u64,
    pub promised: Vec<Promise>,
    pub slots: Vec<Slot>,
    pub unseen: Option<String>,
}

impl Room {
    pub fn held_for_others(&self) -> u64 {
        self.promised
            .iter()
            .fold(0, |sum, promise| sum.saturating_add(promise.yet_to_grow))
    }

    pub fn left(&self) -> Option<u64> {
        if self.unseen.is_some() {
            return None;
        }
        self.available.known().map(|available| {
            available
                .saturating_sub(self.reserve)
                .saturating_sub(self.held_for_others())
        })
    }

    pub fn admits(&self, needed: u64) -> bool {
        self.left().is_some_and(|left| left >= needed)
    }

    pub fn slot(&self, name: &str) -> Slot {
        self.slots
            .iter()
            .find(|slot| slot.name == name)
            .cloned()
            .unwrap_or_else(|| Slot {
                name: name.to_owned(),
                capacity: None,
                held_by: Vec::new(),
            })
    }

    pub fn full_slots(&self, wanted: &[String]) -> Vec<Slot> {
        wanted
            .iter()
            .map(|name| self.slot(name))
            .filter(|slot| !slot.has_room())
            .collect()
    }

    pub fn refuses(&self, needed: Option<u64>, slots: &[String]) -> bool {
        self.unseen.is_some()
            || needed.is_some_and(|needed| !self.admits(needed))
            || !self.full_slots(slots).is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NoRoom {
    pub needed: Option<u64>,
    pub slots: Vec<String>,
    pub room: Room,
}

impl Display for NoRoom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let room = &self.room;
        let mut reasons: Vec<String> = Vec::new();
        if let Some(unseen) = &room.unseen {
            reasons.push(format!(
                "the jobs running on this machine cannot be read: {unseen}"
            ));
        }
        if let Some(needed) = self.needed
            && (room.unseen.is_none() && !room.admits(needed))
        {
            let available = match &room.available {
                Memory::Known { bytes } => bytes_in_words(*bytes),
                Memory::Unknown { why } => format!("unknown ({why})"),
            };
            reasons.push(format!(
                "it needs {} free, and {} is left to admit into: {available} available, less {} kept back for the rest of the machine, less {} that running jobs have yet to grow into",
                bytes_in_words(needed),
                room.left()
                    .map_or_else(|| String::from("nothing"), bytes_in_words),
                bytes_in_words(room.reserve),
                bytes_in_words(room.held_for_others())
            ));
        }
        for slot in room.full_slots(&self.slots) {
            let holders: Vec<&str> = slot.held_by.iter().map(JobName::as_str).collect();
            if holders.is_empty() {
                reasons.push(format!(
                    "the slot {} has a capacity of 0 on this machine, so it admits nothing",
                    slot.name
                ));
                continue;
            }
            reasons.push(format!(
                "the slot {} is full: {} of {} taken, by {}",
                slot.name,
                slot.held_by.len(),
                slot.capacity.unwrap_or_default(),
                holders.join(", ")
            ));
        }
        write!(f, "no room: {}", reasons.join("; "))
    }
}

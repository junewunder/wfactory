use std::collections::BTreeMap;
use std::fmt::Display;
use std::path::PathBuf;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use machines::job::State;
use os::{JobName, Memory, Promised, Sandbox, Ticket};
use serde::{Deserialize, Serialize, Serializer};

use crate::line::Standing;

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
    pub merge_check: bool,
    pub stop_timeout: Duration,
    pub time_limit: Option<SignedDuration>,
    pub tag: Option<String>,
    pub sandbox: Option<Sandbox>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launched_by: Option<String>,
    pub command: Vec<String>,
    pub dir: PathBuf,
    pub output: PathBuf,
    pub memory_max: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_needed: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slots: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_weight: Option<u32>,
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
    pub memory_settle: SignedDuration,
    pub slots: BTreeMap<String, u32>,
    pub machine_file: Option<PathBuf>,
}

pub const DEFAULT_LAUNCH_TIMEOUT: SignedDuration = SignedDuration::from_secs(30);
const _: () = assert!(
    os::LAUNCH_LIMITS.total().as_millis() < DEFAULT_LAUNCH_TIMEOUT.as_millis().unsigned_abs(),
    "a job another process looks at is called lost after DEFAULT_LAUNCH_TIMEOUT, while its launch may still be on its second try: keep the total of os::LAUNCH_LIMITS below it"
);
pub const DEFAULT_MEMORY_RESERVE: u64 = 3 << 30;
pub const DEFAULT_MEMORY_SETTLE: SignedDuration = SignedDuration::from_mins(2);
pub const MARGIN_FLOOR: u64 = 512 << 20;
pub const EARLIER_RUNS: usize = 5;
pub const RETURNS_HELD: usize = 2;

impl Default for Policy {
    fn default() -> Policy {
        Policy {
            launch_timeout: DEFAULT_LAUNCH_TIMEOUT,
            memory_reserve: DEFAULT_MEMORY_RESERVE,
            memory_settle: DEFAULT_MEMORY_SETTLE,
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
#[serde(tag = "basis", rename_all = "snake_case")]
pub enum Basis {
    FirstRun,
    Unread { why: String },
    NoLaunchTime,
    Settling { until: Timestamp },
    EarlierRuns { peak: u64 },
    EarlierRunsFrom { minute: u32, most: u64 },
    InUse { in_use: u64, minute: u32, most: u64 },
    Shown { peak: u64 },
    ShownUnrecorded { peak: u64 },
}

impl Display for Basis {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Basis::FirstRun => write!(f, "no earlier run of its command, so its declared need"),
            Basis::Unread { why } => {
                write!(f, "its memory cannot be read, so its declared need: {why}")
            }
            Basis::NoLaunchTime => write!(
                f,
                "started by a wf that records no launch time, so its declared need"
            ),
            Basis::Settling { until } => write!(
                f,
                "settling until {}, so its declared need",
                until.strftime("%Y-%m-%d %H:%M:%S UTC")
            ),
            Basis::EarlierRuns { peak } => write!(
                f,
                "earlier runs of its command peaked at {}",
                bytes_in_words(*peak)
            ),
            Basis::EarlierRunsFrom { minute, most } => write!(
                f,
                "earlier runs of its command used at most {} from minute {minute} on",
                bytes_in_words(*most)
            ),
            Basis::InUse {
                in_use,
                minute,
                most: 0,
            } => write!(
                f,
                "it uses {} now, and no earlier run of its command lasted to minute {minute}",
                bytes_in_words(*in_use)
            ),
            Basis::InUse {
                in_use,
                minute,
                most,
            } => write!(
                f,
                "it uses {} now, more than the {} earlier runs of its command used at most from minute {minute} on",
                bytes_in_words(*in_use),
                bytes_in_words(*most)
            ),
            Basis::Shown { peak } => write!(f, "it has peaked at {}", bytes_in_words(*peak)),
            Basis::ShownUnrecorded { peak } => write!(
                f,
                "it has peaked at {}, and came with no record of when its command's earlier runs used memory, which wf keeps only for runs followed from launch to end",
                bytes_in_words(*peak)
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Expected {
    pub size: u64,
    pub margin: u64,
    #[serde(flatten)]
    pub basis: Basis,
}

pub fn margin_for(shown: u64) -> u64 {
    (shown / 2).max(MARGIN_FLOOR)
}

impl Expected {
    fn declared(needed: u64, basis: Basis) -> Expected {
        Expected {
            size: needed,
            margin: 0,
            basis,
        }
    }

    fn shown(shown: u64, basis: Basis) -> Expected {
        Expected {
            size: shown,
            margin: margin_for(shown),
            basis,
        }
    }

    pub fn incoming(needed: u64, earlier_peak: Option<u64>) -> Expected {
        match earlier_peak {
            None => Expected::declared(needed, Basis::FirstRun),
            Some(peak) => Expected::of_earlier_runs(peak),
        }
    }

    pub(crate) fn of_earlier_runs(peak: u64) -> Expected {
        Expected::shown(peak, Basis::EarlierRuns { peak })
    }

    pub fn running(
        needed: u64,
        service: &Promised,
        now: Timestamp,
        settle: SignedDuration,
    ) -> Expected {
        let current = match &service.held {
            Memory::Known { bytes } => *bytes,
            Memory::Unknown { why } => {
                return Expected::declared(needed, Basis::Unread { why: why.clone() });
            }
        };
        let Some(launched_at) = service.launched_at else {
            return Expected::declared(needed, Basis::NoLaunchTime);
        };
        let until = launched_at.checked_add(settle).unwrap_or(Timestamp::MAX);
        let peak = service.peak.unwrap_or(current).max(current);
        if now < until {
            return match service.earlier_peak {
                None => Expected::declared(needed, Basis::Settling { until }),
                Some(earlier) if earlier > peak => {
                    Expected::shown(earlier, Basis::EarlierRuns { peak: earlier })
                }
                Some(_) => Expected::shown(peak, Basis::Shown { peak }),
            };
        }
        match (&service.earlier_curve, service.earlier_peak) {
            (Some(curve), earlier) if peak <= earlier.unwrap_or_default().max(curve.peak()) => {
                let minute =
                    u32::try_from(now.duration_since(launched_at).as_mins()).unwrap_or(u32::MAX);
                let most = curve.most_from(minute);
                if most > 0 && most >= current {
                    Expected::shown(most, Basis::EarlierRunsFrom { minute, most })
                } else {
                    Expected::shown(
                        current,
                        Basis::InUse {
                            in_use: current,
                            minute,
                            most,
                        },
                    )
                }
            }
            (None, Some(_)) => Expected::shown(peak, Basis::ShownUnrecorded { peak }),
            _ => Expected::shown(peak, Basis::Shown { peak }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Promise {
    pub name: JobName,
    pub ours: Option<JobId>,
    pub tag: Option<String>,
    pub needed: u64,
    pub held: Memory,
    pub peak: Option<u64>,
    pub expected: Expected,
    pub settled: bool,
    pub held_back: u64,
    pub return_not_held: u64,
}

impl Promise {
    pub fn of(service: &Promised, needed: u64, now: Timestamp, settle: SignedDuration) -> Promise {
        let expected = Expected::running(needed, service, now, settle);
        let held_back = match service.held {
            Memory::Known { bytes } => expected.size.saturating_sub(bytes),
            Memory::Unknown { .. } => expected.size,
        };
        Promise {
            name: service.name.clone(),
            ours: None,
            tag: None,
            needed,
            held: service.held.clone(),
            peak: service.peak.or(service.held.known()),
            expected,
            settled: service.launched_at.is_some_and(|launched_at| {
                now >= launched_at.checked_add(settle).unwrap_or(Timestamp::MAX)
            }),
            held_back,
            return_not_held: 0,
        }
    }

    pub fn not_started(reserved: &Promised) -> Option<Promise> {
        let needed = reserved.memory_needed?;
        let expected = Expected::incoming(needed, reserved.earlier_peak);
        Some(Promise {
            name: reserved.name.clone(),
            ours: None,
            tag: None,
            needed,
            held: reserved.held.clone(),
            peak: None,
            held_back: expected.size,
            expected,
            settled: false,
            return_not_held: 0,
        })
    }

    pub(crate) fn to_one_in_line(ticket: &Ticket, expected: Expected) -> Promise {
        Promise {
            name: ticket.wait.clone(),
            ours: None,
            tag: None,
            needed: ticket.memory_needed.unwrap_or(expected.size),
            held: Memory::Known { bytes: 0 },
            peak: None,
            held_back: expected.size,
            expected,
            settled: false,
            return_not_held: 0,
        }
    }

    fn holds_a_return_to_its_own_peak(&self) -> bool {
        self.settled
            && matches!(
                self.expected.basis,
                Basis::Shown { .. } | Basis::ShownUnrecorded { .. }
            )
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
    pub disk: crate::DiskSpace,
    pub available: Memory,
    pub reserve: u64,
    pub promised: Vec<Promise>,
    pub used_by_undeclared: u64,
    pub slots: Vec<Slot>,
    pub line: Vec<Ticket>,
    pub unseen: Option<String>,
}

impl Room {
    pub fn holding_only_the_largest_returns(mut self) -> Room {
        let mut returning: Vec<&mut Promise> = self
            .promised
            .iter_mut()
            .filter(|promise| promise.holds_a_return_to_its_own_peak())
            .collect();
        returning.sort_by_key(|promise| std::cmp::Reverse(promise.held_back));
        for promise in returning.into_iter().skip(RETURNS_HELD) {
            promise.return_not_held = std::mem::take(&mut promise.held_back);
        }
        self
    }

    pub fn held_for_others(&self) -> u64 {
        self.promised
            .iter()
            .fold(0, |sum, promise| sum.saturating_add(promise.held_back))
    }

    pub fn margin_asked_by(&self) -> Option<&Promise> {
        self.promised
            .iter()
            .filter(|promise| promise.expected.margin > 0)
            .max_by_key(|promise| promise.expected.margin)
    }

    pub fn margin(&self) -> u64 {
        self.margin_asked_by()
            .map_or(0, |promise| promise.expected.margin)
    }

    pub fn left(&self) -> Option<u64> {
        self.left_with(0)
    }

    pub fn left_with(&self, incoming_margin: u64) -> Option<u64> {
        self.left_keeping(self.reserve, incoming_margin)
    }

    pub(crate) fn left_keeping(&self, reserve: u64, incoming_margin: u64) -> Option<u64> {
        if self.unseen.is_some() {
            return None;
        }
        self.available.known().map(|available| {
            available
                .saturating_sub(reserve)
                .saturating_sub(self.held_for_others())
                .saturating_sub(self.margin().max(incoming_margin))
        })
    }

    pub fn admits(&self, incoming: &Expected) -> bool {
        !self.refuses(Some(incoming), &[])
    }

    pub(crate) fn has_memory_for(&self, incoming: &Expected) -> bool {
        self.left_with(incoming.margin)
            .is_some_and(|left| left >= incoming.size)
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

    pub fn refuses(&self, incoming: Option<&Expected>, slots: &[String]) -> bool {
        self.disk.refuses()
            || self.unseen.is_some()
            || incoming.is_some_and(|incoming| !self.has_memory_for(incoming))
            || !self.full_slots(slots).is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NoRoom {
    pub needed: Option<u64>,
    pub expected: Option<Expected>,
    pub slots: Vec<String>,
    pub room: Room,
    pub standing: Standing,
    pub lock_busy: Option<String>,
}

impl NoRoom {
    pub(crate) fn lacks_memory(&self) -> Option<&Expected> {
        self.expected
            .as_ref()
            .filter(|_| self.needed.is_some() && self.lock_busy.is_none())
            .filter(|expected| !self.room.has_memory_for(expected))
    }

    pub(crate) fn waits_behind_memory_held_for_a_check(&self) -> bool {
        !self.standing.memory_held_for.is_empty()
    }

    fn wants_beside_held_memory(&self) -> String {
        match (&self.expected, self.needed) {
            (Some(expected), Some(_)) => {
                format!("it needs {} free", bytes_in_words(expected.size))
            }
            (Some(expected), None) => format!("it declares no memory, and {}", expected.basis),
            (None, _) => String::from(
                "it declares no memory, and no earlier run of its command tells how much it uses",
            ),
        }
    }

    fn ahead_for(&self, slot: &str) -> String {
        match self
            .standing
            .places
            .iter()
            .find(|place| place.slot == slot)
            .map_or(0, |place| place.place.saturating_sub(1))
        {
            0 => String::new(),
            1 => String::from(", and 1 command is ahead in line for it"),
            ahead => format!(", and {ahead} commands are ahead in line for it"),
        }
    }
}

impl Display for NoRoom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let room = &self.room;
        let mut reasons: Vec<String> = Vec::new();
        if room.disk.refuses() {
            reasons.push(room.disk.to_string());
        }
        if room.unseen.is_none()
            && let Some(expected) = self.lacks_memory()
        {
            let available = match &room.available {
                Memory::Known { bytes } => bytes_in_words(*bytes),
                Memory::Unknown { why } => format!("unknown ({why})"),
            };
            let wants = match self.needed {
                Some(declared) if declared != expected.size => format!(
                    "it declared {} and needs {} free, as {}",
                    bytes_in_words(declared),
                    bytes_in_words(expected.size),
                    expected.basis
                ),
                _ => format!("it needs {} free", bytes_in_words(expected.size)),
            };
            reasons.push(format!(
                "{wants}, and {} is left to admit into: {available} available, less {} kept back for the rest of the machine, less {} that running jobs hold back, less {} kept as the one margin for any job outgrowing what it has shown (wf job room shows what each holds back and why)",
                room.left_with(expected.margin)
                    .map_or_else(|| String::from("nothing"), bytes_in_words),
                bytes_in_words(room.reserve),
                bytes_in_words(room.held_for_others()),
                bytes_in_words(room.margin().max(expected.margin))
            ));
        }
        if self.waits_behind_memory_held_for_a_check() {
            let checks: Vec<String> = self
                .standing
                .memory_held_for
                .iter()
                .map(ToString::to_string)
                .collect();
            reasons.push(format!(
                "{}, and the next memory that comes free goes first to a merge check that waits for it: {}",
                self.wants_beside_held_memory(),
                checks.join(", ")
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
                "the slot {} is full: {} of {} taken, by {}{}",
                slot.name,
                slot.held_by.len(),
                slot.capacity.unwrap_or_default(),
                holders.join(", "),
                self.ahead_for(&slot.name)
            ));
        }
        if !self.standing.goes_first.is_empty() {
            let slots: Vec<&str> = self.standing.slots().collect();
            let first: Vec<&str> = self
                .standing
                .goes_first
                .iter()
                .map(JobName::as_str)
                .collect();
            reasons.push(format!(
                "the slot {} has a place, which goes first to what is ahead in line for it: {}",
                slots.join(", "),
                first.join(", ")
            ));
        }
        let no_room = (!reasons.is_empty()).then(|| format!("no room: {}", reasons.join("; ")));
        let busy = self
            .lock_busy
            .as_ref()
            .map(|why| format!("the machine's admission lock was busy: {why}"));
        let unread = room
            .unseen
            .as_ref()
            .map(|why| format!("the jobs running on this machine cannot be read: {why}"));
        let said: Vec<String> = no_room.into_iter().chain(busy).chain(unread).collect();
        f.write_str(&said.join("; "))
    }
}

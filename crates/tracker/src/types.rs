use std::fmt::Display;
use std::num::NonZeroU32;

use jiff::{SignedDuration, Timestamp};
use jobs::JobId;
use machines::unit::{Event, State};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;

use crate::{EarlierText, QueueCap};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UnitId(pub i64);

impl Display for UnitId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

pub(crate) fn as_text<T: Display, S: Serializer>(
    value: &T,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_str(value)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unit {
    pub id: UnitId,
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
    pub payload: Value,
    pub key: Option<String>,
    pub labels: Vec<String>,
    pub priority: i64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub requeued_at_work: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct QueuePlace {
    pub priority: i64,
    pub requeued_at_work: bool,
}

impl QueuePlace {
    pub fn at_priority(priority: i64) -> QueuePlace {
        QueuePlace {
            priority,
            requeued_at_work: false,
        }
    }
}

impl Unit {
    pub fn queue_place(&self) -> QueuePlace {
        QueuePlace {
            priority: self.priority,
            requeued_at_work: self.requeued_at_work,
        }
    }

    pub fn payload<T: DeserializeOwned>(&self) -> Result<T, PayloadMisfit> {
        serde_path_to_error::deserialize(&self.payload).map_err(|error| PayloadMisfit {
            unit: self.id,
            title: self.title.clone(),
            expected: std::any::type_name::<T>(),
            field: error.path().to_string(),
            why: error.into_inner().to_string(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "unit {unit} {title:?}: its payload does not fit {expected}: at {field}: {why}; the payload is fixed at add, so drop the unit and add it again with a payload that fits"
)]
pub struct PayloadMisfit {
    pub unit: UnitId,
    pub title: String,
    pub expected: &'static str,
    pub field: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ensured {
    Added(UnitId),
    Exists(Box<Unit>),
}

impl Ensured {
    pub fn id(&self) -> UnitId {
        match self {
            Ensured::Added(id) => *id,
            Ensured::Exists(unit) => unit.id,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LabelFilter {
    pub only: Vec<String>,
    pub not: Vec<String>,
}

impl LabelFilter {
    pub fn is_everything(&self) -> bool {
        self.only.is_empty() && self.not.is_empty()
    }
}

impl Display for LabelFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let only = self.only.iter().map(|label| format!("+{label}"));
        let not = self.not.iter().map(|label| format!("-{label}"));
        let all: Vec<String> = only.chain(not).collect();
        if all.is_empty() {
            write!(f, "every label")
        } else {
            write!(f, "{}", all.join(" "))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LabelChange {
    Add(String),
    Remove(String),
}

impl std::str::FromStr for LabelChange {
    type Err = String;

    fn from_str(text: &str) -> Result<LabelChange, String> {
        let (name, adding) = if let Some(name) = text.strip_prefix('+') {
            (name, true)
        } else if let Some(name) = text.strip_prefix('-') {
            (name, false)
        } else {
            return Err(format!(
                "{text:?} says neither +NAME to add a label nor -NAME to remove one"
            ));
        };
        let allowed = if adding {
            is_label_name(name)
        } else {
            is_plain_name(name)
        };
        if allowed && adding {
            Ok(LabelChange::Add(name.to_owned()))
        } else if allowed {
            Ok(LabelChange::Remove(name.to_owned()))
        } else {
            Err(format!("{name:?} is not a label name: {LABEL_NAME_RULE}"))
        }
    }
}

pub const LABEL_NAME_RULE: &str = "a label name is lowercase letters, digits and dashes, starting with a letter or digit, such as gpu or mage, and is not all, which up --only all uses for every label";
pub const EVERY_LABEL: &str = "all";

pub fn is_label_name(name: &str) -> bool {
    is_plain_name(name) && name != EVERY_LABEL
}

pub(crate) fn is_plain_name(name: &str) -> bool {
    is_lowercase_name(name) && !name.starts_with('-')
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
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
    pub unit: UnitId,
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
    pub broken_base: Option<String>,
    pub scope: Option<String>,
}

impl Candidate {
    pub fn put_backs_with_one_more(&self) -> u32 {
        self.put_backs.saturating_add(1)
    }

    pub fn sticks_at_one_more_put_back(&self, max_put_backs: u32) -> bool {
        self.put_backs_with_one_more() >= max_put_backs
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HandOff {
    pub commit: String,
    pub base: String,
    pub checked: Value,
    pub checks: Value,
    pub scope: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Taken {
    pub unit: Unit,
    pub candidate: Candidate,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    StoreLock,
    GithubRateLimit,
    AnotherBuild,
    ProviderLimit,
    ProviderUnreachable,
    ProviderSignIn,
    StopTime,
    Disk,
    Network,
    Harness,
    FixRounds,
    ConflictRounds,
    MovedBaseRounds,
    BaseKeptMoving,
    #[deprecated(note = "use Cause::NeedsOperator")]
    #[serde(rename = "needs_owner")]
    NeedsOwner,
    MissingCheckProgram {
        check: String,
        program: String,
    },
    Named(String),
    #[default]
    Unclassified,
}

impl Cause {
    #[expect(
        deprecated,
        non_upper_case_globals,
        reason = "keep the old variant importable by factories that import Cause::NeedsOwner directly"
    )]
    pub const NeedsOperator: Self = Self::NeedsOwner;

    pub fn brings_back() -> Cause {
        Cause::Named(String::from("would bring back a dropped commit"))
    }

    pub fn broken_base() -> Cause {
        Cause::Named(String::from("branch broken"))
    }

    pub fn is_machine_wide(&self) -> bool {
        match self {
            Cause::StoreLock
            | Cause::GithubRateLimit
            | Cause::AnotherBuild
            | Cause::ProviderLimit
            | Cause::ProviderSignIn
            | Cause::Disk
            | Cause::Network
            | Cause::MissingCheckProgram { .. } => true,
            Cause::ProviderUnreachable
            | Cause::StopTime
            | Cause::Harness
            | Cause::FixRounds
            | Cause::ConflictRounds
            | Cause::MovedBaseRounds
            | Cause::BaseKeptMoving
            | &Cause::NeedsOperator
            | Cause::Named(_)
            | Cause::Unclassified => false,
        }
    }
}

impl Display for Cause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Cause::StoreLock => "store lock",
            Cause::GithubRateLimit => "GitHub rate limit",
            Cause::AnotherBuild => "another build",
            Cause::ProviderLimit => "provider limit",
            Cause::ProviderUnreachable => "provider unreachable",
            Cause::ProviderSignIn => "provider sign-in",
            Cause::StopTime => "stop time",
            Cause::Disk => "disk",
            Cause::Network => "network",
            Cause::Harness => "harness",
            Cause::FixRounds => "fix rounds",
            Cause::ConflictRounds => "conflict rounds",
            Cause::MovedBaseRounds => "moved base rounds",
            Cause::BaseKeptMoving => "base kept moving",
            &Cause::NeedsOperator => "needs the operator",
            Cause::MissingCheckProgram { check, program } => {
                return write!(f, "missing program {program} of the check {check}");
            }
            Cause::Named(name) => name,
            Cause::Unclassified => "unclassified",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Transition {
    #[serde(flatten)]
    pub issue_people: Option<crate::IssuePeople>,
    pub cause: Cause,
    pub id: i64,
    pub unit: UnitId,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempts: Option<NonZeroU32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub was: Option<EarlierText>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Claim {
    pub unit: Unit,
    pub attempt: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct QueueHeld {
    pub open_pull_requests: u32,
    pub lander_candidates: u32,
}

impl QueueHeld {
    pub(crate) fn fills(self, cap: QueueCap) -> bool {
        self.open_pull_requests
            .saturating_add(self.lander_candidates)
            >= cap.number()
    }
}

impl Display for QueueHeld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let pull_requests = match self.open_pull_requests {
            0 => None,
            1 => Some(String::from("1 open pull request")),
            many => Some(format!("{many} open pull requests")),
        };
        let candidates = match self.lander_candidates {
            0 => None,
            1 => Some(String::from("1 candidate for the lander")),
            many => Some(format!("{many} candidates for the lander")),
        };
        let held: Vec<String> = pull_requests.into_iter().chain(candidates).collect();
        write!(f, "{}", held.join(" and "))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Wait {
    Empty,
    QueueFull {
        cap: QueueCap,
        held_by: QueueHeld,
    },
    QueueFullOnTheOwner {
        cap: QueueCap,
        held_by: QueueHeld,
        on_the_owner: Vec<String>,
        on_others: Vec<String>,
        unconfirmed: Vec<String>,
    },
    Blocked {
        in_flight: u32,
        open_questions: Vec<Asking>,
    },
    OnlyOtherLabels {
        queued: u32,
    },
    NothingFits {
        queued: u32,
    },
    UnderTheirLevel {
        queued: u32,
        why: String,
    },
    RunMoves {
        to: os::Build,
    },
    LeftRunning {
        waits: Vec<String>,
    },
    Waiting {
        moving: u32,
        on_the_owner: Vec<String>,
        on_others: Vec<String>,
        unconfirmed: Vec<String>,
    },
}

impl Wait {
    pub fn waits_on_others(&self) -> bool {
        match self {
            Wait::QueueFullOnTheOwner { on_others, .. } | Wait::Waiting { on_others, .. } => {
                !on_others.is_empty()
            }
            Wait::Blocked { open_questions, .. } => {
                open_questions.iter().any(|q| q.asked_of_other.is_some())
            }
            _ => false,
        }
    }

    pub fn only_the_owner_ends_it(&self) -> bool {
        !self.waits_on_others()
            && match self {
                Wait::QueueFullOnTheOwner { unconfirmed, .. }
                | Wait::Waiting {
                    moving: 0,
                    unconfirmed,
                    ..
                } => unconfirmed.is_empty(),
                Wait::Blocked { in_flight: 0, .. } => true,
                _ => false,
            }
    }
}

impl Display for Wait {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Wait::Empty => write!(f, "nothing queued"),
            Wait::QueueFull { cap, held_by } => {
                write!(f, "the landing queue is full at {cap}, held by {held_by}")
            }
            Wait::QueueFullOnTheOwner {
                cap,
                held_by,
                on_the_owner,
                on_others,
                unconfirmed,
            } => {
                write!(f, "the landing queue is full at {cap}, held by {held_by}")?;
                if !on_the_owner.is_empty() {
                    write!(f, ", and waits on you: {}", on_the_owner.join("; "))?;
                }
                if !on_others.is_empty() {
                    write!(f, ", and waits on others: {}", on_others.join("; "))?;
                }
                for line in unconfirmed {
                    write!(f, "; {line}")?;
                }
                Ok(())
            }
            Wait::Blocked {
                in_flight,
                open_questions,
            } => {
                let mut yours = Vec::new();
                let mut others = Vec::new();
                for question in open_questions {
                    if let Some(login) = &question.asked_of_other {
                        others.push(format!("{login} to answer {question}"));
                    } else {
                        yours.push(question.to_string());
                    }
                }
                f.write_str("every queued unit waits on a need")?;
                if *in_flight == 0 && others.is_empty() {
                    f.write_str(" that only a person can meet now: ")?;
                    if !yours.is_empty() {
                        write!(f, "answer or withdraw {}, or ", yours.join(", "))?;
                    }
                    return f.write_str("requeue, unpark or add the unit it needs, or ask someone who may merge to land that unit's pull request (tracker list shows what each waits on)");
                }
                if *in_flight > 0 {
                    write!(
                        f,
                        ": {in_flight} units being worked or landed may meet some"
                    )?;
                }
                if !yours.is_empty() {
                    write!(f, "; waits on you: answer or withdraw {}", yours.join(", "))?;
                }
                if !others.is_empty() {
                    write!(f, "; waits on others: {}", others.join(", "))?;
                }
                Ok(())
            }
            Wait::OnlyOtherLabels { queued } => write!(
                f,
                "{queued} queued units or listed issues, none with labels this lane takes: a lane with other --only or --not works them"
            ),
            Wait::Waiting {
                moving,
                on_the_owner,
                on_others,
                unconfirmed,
            } => {
                let lines = on_the_owner
                    .iter()
                    .chain(on_others)
                    .chain(unconfirmed)
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join("; ");
                f.write_str("nothing this lane takes is queued")?;
                if *moving > 0 {
                    write!(
                        f,
                        ": {moving} waiting units wait on work that can still finish without a person having to act"
                    )?;
                    if !lines.is_empty() {
                        write!(f, "; {lines}")?;
                    }
                } else if !lines.is_empty() {
                    write!(
                        f,
                        ", and everything left waits for a person to act: {lines} (tracker list marks each waiting unit only a person can move)"
                    )?;
                }
                Ok(())
            }
            Wait::LeftRunning { waits } => write!(
                f,
                "a queued unit this lane takes waits for a job its last attempt left running, and is claimed once the job ends, at its limit at the latest: {}",
                waits.join("; ")
            ),
            Wait::RunMoves { to } => write!(
                f,
                "the run moves to wf build {to}, and this process is of another: what it holds goes on, and the lanes and landers of that wf build take what is left"
            ),
            Wait::UnderTheirLevel { queued, why } => write!(
                f,
                "{queued} queued units or listed issues are passed over for their pause level: {why}. A lower level (settings set --pause-below, with --unit or --kind) lets them start"
            ),
            Wait::NothingFits { queued } => write!(
                f,
                "{queued} units are queued, none expected to finish before the run's stop time: a later stop time (up --until) lets them be claimed"
            ),
        }
    }
}

pub const QUESTION_PREFIX: &str = "q:";
pub const QUESTION_NAME_RULE: &str = "a question's name is lowercase letters, digits and dashes with at least one letter, starting with a letter or digit, such as api-review";
pub const OPTION_KEY_RULE: &str = "an option's key is lowercase letters, digits and dashes, starting with a letter or digit, such as keep";

fn is_lowercase_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

pub fn is_question_name(name: &str) -> bool {
    is_lowercase_name(name)
        && !name.starts_with('-')
        && name.chars().any(|c| c.is_ascii_lowercase())
}

pub fn is_option_key(key: &str) -> bool {
    is_lowercase_name(key) && !key.starts_with('-')
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct QuestionId(pub i64);

impl Display for QuestionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionRef {
    Id(QuestionId),
    Name(String),
}

impl Display for QuestionRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            QuestionRef::Id(id) => write!(f, "{QUESTION_PREFIX}{id}"),
            QuestionRef::Name(name) => write!(f, "{QUESTION_PREFIX}{name}"),
        }
    }
}

impl std::str::FromStr for QuestionRef {
    type Err = String;

    fn from_str(text: &str) -> Result<QuestionRef, String> {
        let bare = text.strip_prefix(QUESTION_PREFIX).unwrap_or(text);
        if !bare.is_empty()
            && bare.chars().all(|c| c.is_ascii_digit())
            && let Ok(id) = bare.parse::<i64>()
        {
            return Ok(QuestionRef::Id(QuestionId(id)));
        }
        if is_question_name(bare) {
            Ok(QuestionRef::Name(bare.to_owned()))
        } else {
            Err(format!(
                "{bare:?} is neither a question's id such as 4 nor its name: {QUESTION_NAME_RULE}"
            ))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum On {
    Unit(UnitId),
    Question(QuestionRef),
    Job(JobId),
    Probe { name: String, arg: String },
    Time(Timestamp),
}

impl On {
    #[deprecated(note = "use waits_on_the_operator")]
    pub fn waits_on_the_owner(&self) -> bool {
        self.waits_on_the_operator()
    }

    pub fn waits_on_the_operator(&self) -> bool {
        match self {
            On::Question(_) => true,
            On::Probe { name, .. } => crate::probes::waits_on_the_owner(name),
            On::Unit(_) | On::Job(_) | On::Time(_) => false,
        }
    }
}

pub const JOB_PREFIX: &str = "job:";
pub const PROBE_PREFIX: &str = "probe:";
pub const TIME_PREFIX: &str = "after:";
const GATE_PREFIX: &str = "gate:";
pub const PROBE_NAME_RULE: &str = "a probe's name is lowercase letters, digits and dashes, starting with a letter or digit, such as crate-published";
const PROBE_SHAPE: &str =
    "a probe is written probe:<name>:<argument>, such as probe:crate-published:foo@2.0";
const TIME_SHAPE: &str = "a time is written after:<time with its offset>, such as after:2026-12-10T02:00:00Z or after:2026-12-10T02:00:00+01:00";

pub fn is_probe_name(name: &str) -> bool {
    is_plain_name(name)
}

fn probe_from(text: &str) -> Result<On, String> {
    let (name, arg) = text
        .split_once(':')
        .ok_or_else(|| format!("{PROBE_PREFIX}{text} names no argument: {PROBE_SHAPE}"))?;
    if !is_probe_name(name) {
        return Err(format!("{name:?} is not a probe's name: {PROBE_NAME_RULE}"));
    }
    if arg.is_empty() {
        return Err(format!(
            "{PROBE_PREFIX}{text} gives the probe an empty argument: {PROBE_SHAPE}"
        ));
    }
    Ok(On::Probe {
        name: name.to_owned(),
        arg: arg.to_owned(),
    })
}

impl Display for On {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            On::Unit(id) => write!(f, "unit {id}"),
            On::Question(question) => write!(f, "{question}"),
            On::Job(id) => write!(f, "{JOB_PREFIX}{id}"),
            On::Probe { name, arg } => write!(f, "{PROBE_PREFIX}{name}:{arg}"),
            On::Time(at) => write!(f, "{TIME_PREFIX}{at}"),
        }
    }
}

pub fn is_spelled_as_no_unit(text: &str) -> bool {
    [
        QUESTION_PREFIX,
        JOB_PREFIX,
        PROBE_PREFIX,
        TIME_PREFIX,
        GATE_PREFIX,
    ]
    .iter()
    .any(|prefix| text.starts_with(prefix))
}

impl std::str::FromStr for On {
    type Err = String;

    fn from_str(text: &str) -> Result<On, String> {
        if text.starts_with(QUESTION_PREFIX) {
            return text.parse().map(On::Question);
        }
        if let Some(id) = text.strip_prefix(JOB_PREFIX) {
            return id.parse().map(|id| On::Job(JobId(id))).map_err(|_| {
                format!("{id:?} is not a job's id: write {JOB_PREFIX}N, such as {JOB_PREFIX}4")
            });
        }
        if let Some(probe) = text.strip_prefix(PROBE_PREFIX) {
            return probe_from(probe);
        }
        if let Some(at) = text.strip_prefix(TIME_PREFIX) {
            return at
                .parse::<Timestamp>()
                .map(On::Time)
                .map_err(|error| format!("{at:?} is not a time: {error}; {TIME_SHAPE}"));
        }
        if let Some(name) = text.strip_prefix(GATE_PREFIX) {
            return Err(format!(
                "gates are questions now: write {QUESTION_PREFIX}{name} for the gate {name}"
            ));
        }
        text.parse().map(|id| On::Unit(UnitId(id))).map_err(|_| {
            format!(
                "{text:?} is neither a unit id such as 4, a question such as {QUESTION_PREFIX}api-review or {QUESTION_PREFIX}7, a probe such as {PROBE_PREFIX}crate-published:foo@2.0 nor a time such as {TIME_PREFIX}2026-12-10T02:00:00Z"
            )
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolved {
    Answered,
    Withdrawn,
    Defaulted,
}

impl Display for Resolved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Resolved::Answered => write!(f, "answered"),
            Resolved::Withdrawn => write!(f, "withdrawn"),
            Resolved::Defaulted => write!(f, "defaulted"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Needed {
    Unit {
        id: UnitId,
        title: String,
        #[serde(serialize_with = "as_text")]
        state: State,
    },
    Question {
        id: QuestionId,
        name: Option<String>,
        title: String,
        resolved: Option<Resolved>,
        #[serde(skip_serializing_if = "Option::is_none")]
        asked_of_other: Option<String>,
    },
    Probe {
        name: String,
        arg: String,
        #[serde(flatten)]
        probed: Probed,
    },
    Time {
        at: Timestamp,
        passed: bool,
    },
}

impl Needed {
    pub fn met(&self) -> bool {
        match self {
            Needed::Unit { state, .. } => *state == State::Done,
            Needed::Question { resolved, .. } => resolved.is_some(),
            Needed::Probe { probed, .. } => probed.met(),
            Needed::Time { passed, .. } => *passed,
        }
    }

    pub fn on(&self) -> On {
        match self {
            Needed::Unit { id, .. } => On::Unit(*id),
            Needed::Question { id, name, .. } => On::Question(question_ref(*id, name.as_deref())),
            Needed::Probe { name, arg, .. } => On::Probe {
                name: name.clone(),
                arg: arg.clone(),
            },
            Needed::Time { at, .. } => On::Time(*at),
        }
    }

    pub fn is_on(&self, on: &On) -> bool {
        match (self, on) {
            (Needed::Question { id, .. }, On::Question(QuestionRef::Id(asked))) => id == asked,
            (Needed::Time { at, .. }, On::Time(asked)) => {
                at.as_millisecond() == asked.as_millisecond()
            }
            _ => self.on() == *on,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "probed", rename_all = "snake_case")]
pub enum Probed {
    NotYetChecked,
    NotYet {
        checked_at: Timestamp,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        why: String,
    },
    CouldNotTell {
        checked_at: Timestamp,
        error: String,
    },
    Met {
        met_at: Timestamp,
        detail: String,
    },
}

impl Probed {
    pub fn met(&self) -> bool {
        matches!(self, Probed::Met { .. })
    }
}

impl Display for Probed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Probed::NotYetChecked => write!(f, "not checked yet"),
            Probed::NotYet { checked_at, why } if why.is_empty() => {
                write!(f, "not met when checked at {checked_at}")
            }
            Probed::NotYet { checked_at, why } => {
                write!(f, "not met when checked at {checked_at}: {why}")
            }
            Probed::CouldNotTell { checked_at, error } => {
                write!(f, "could not tell when checked at {checked_at}: {error}")
            }
            Probed::Met { met_at, detail } if detail.is_empty() => write!(f, "met at {met_at}"),
            Probed::Met { met_at, detail } => write!(f, "met at {met_at}: {detail}"),
        }
    }
}

pub(crate) fn question_ref(id: QuestionId, name: Option<&str>) -> QuestionRef {
    name.map_or(QuestionRef::Id(id), |name| {
        QuestionRef::Name(name.to_owned())
    })
}

impl Display for Needed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Needed::Unit { id, title, state } => write!(f, "{title:?} (unit {id}, {state})"),
            Needed::Question {
                id,
                name,
                title,
                resolved,
                asked_of_other,
            } => {
                if let Some(login) = asked_of_other {
                    return write!(
                        f,
                        "others ({login}) to answer {title:?} ({})",
                        question_ref(*id, name.as_deref())
                    );
                }
                let resolved = resolved.map_or_else(|| String::from("open"), |r| r.to_string());
                write!(
                    f,
                    "{title:?} ({}, {resolved})",
                    question_ref(*id, name.as_deref())
                )
            }
            Needed::Probe { name, arg, probed } => {
                write!(f, "{PROBE_PREFIX}{name}:{arg} ({probed})")
            }
            Needed::Time { at, passed: true } => write!(f, "{TIME_PREFIX}{at} (passed)"),
            Needed::Time { at, passed: false } => write!(f, "{TIME_PREFIX}{at} (not yet)"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Need {
    pub unit: UnitId,
    pub on: Needed,
    pub met: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct QuestionOption {
    pub key: String,
    pub label: String,
    pub changes: String,
}

impl Display for QuestionOption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {:?}: {}", self.key, self.label, self.changes)
    }
}

impl std::str::FromStr for QuestionOption {
    type Err = String;

    fn from_str(text: &str) -> Result<QuestionOption, String> {
        let shape = "an option is written key=label::what choosing it changes, such as keep=\"Keep it\"::\"nothing moves\"";
        let (key, rest) = text
            .split_once('=')
            .ok_or_else(|| format!("{text:?} has no '=': {shape}"))?;
        let (label, changes) = rest
            .split_once("::")
            .ok_or_else(|| format!("{text:?} has no '::': {shape}"))?;
        if !is_option_key(key) {
            return Err(format!("{key:?} is not an option key: {OPTION_KEY_RULE}"));
        }
        if label.is_empty() || changes.is_empty() {
            return Err(format!(
                "option {key}: both its label and what choosing it changes are needed: {shape}"
            ));
        }
        Ok(QuestionOption {
            key: key.to_owned(),
            label: label.to_owned(),
            changes: changes.to_owned(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct AskedBy {
    pub unit: UnitId,
    pub attempt: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubReply {
    pub login: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Resolution {
    Answered {
        #[serde(skip_serializing_if = "Option::is_none")]
        github: Option<GithubReply>,
        at: Timestamp,
        chosen: Option<String>,
        note: String,
    },
    Withdrawn {
        at: Timestamp,
        note: String,
    },
    Defaulted {
        at: Timestamp,
        chosen: String,
        note: String,
    },
}

impl Resolution {
    pub fn resolved(&self) -> Resolved {
        match self {
            Resolution::Answered { .. } => Resolved::Answered,
            Resolution::Withdrawn { .. } => Resolved::Withdrawn,
            Resolution::Defaulted { .. } => Resolved::Defaulted,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TakesDefault {
    pub key: String,
    pub after: SignedDuration,
    pub waited: SignedDuration,
}

impl TakesDefault {
    pub fn left(&self) -> SignedDuration {
        self.after
            .saturating_sub(self.waited)
            .max(SignedDuration::ZERO)
    }
}

impl Display for TakesDefault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let left = self.left();
        let seconds = SignedDuration::from_secs(left.as_secs());
        write!(
            f,
            "takes its default {} if nobody answers for another {:#} of an open run",
            self.key,
            if seconds.is_zero() { left } else { seconds }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Question {
    pub id: QuestionId,
    pub name: Option<String>,
    pub title: String,
    pub detail: String,
    pub options: Vec<QuestionOption>,
    pub default: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub takes_default: Option<TakesDefault>,
    pub asked_by: Option<AskedBy>,
    pub created_at: Timestamp,
    pub resolution: Option<Resolution>,
    pub waiting: u32,
}

impl Question {
    pub fn reference(&self) -> QuestionRef {
        question_ref(self.id, self.name.as_deref())
    }

    pub fn option(&self, key: &str) -> Option<&QuestionOption> {
        self.options.iter().find(|option| option.key == key)
    }

    pub fn keys(&self) -> String {
        self.options
            .iter()
            .map(|option| option.key.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub fn resolution_text(&self) -> Option<String> {
        self.resolution.as_ref().map(|resolution| match resolution {
            Resolution::Answered {
                at,
                chosen: Some(key),
                note,
                ..
            } => match self.option(key) {
                Some(option) => format!("answered {key} ({:?}) at {at}: {note}", option.label),
                None => format!("answered {key} at {at}: {note}"),
            },
            Resolution::Answered {
                at,
                chosen: None,
                note,
                ..
            } => format!("answered at {at}: {note}"),
            Resolution::Withdrawn { at, note } => format!("withdrawn at {at}: {note}"),
            Resolution::Defaulted { at, chosen, note } => match self.option(chosen) {
                Some(option) => {
                    format!("defaulted to {chosen} ({:?}) at {at}: {note}", option.label)
                }
                None => format!("defaulted to {chosen} at {at}: {note}"),
            },
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewQuestion<'a> {
    pub title: &'a str,
    pub detail: &'a str,
    pub name: Option<&'a str>,
    pub options: &'a [QuestionOption],
    pub default: Option<&'a str>,
    pub default_after: Option<SignedDuration>,
    pub asked_by: Option<AskedBy>,
    pub blocks: &'a [UnitId],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Settled {
    pub question: Question,
    pub released: Vec<Unit>,
    pub stuck_askers: Vec<Unit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reply {
    Answered {
        #[serde(skip_serializing_if = "Option::is_none")]
        github: Option<GithubReply>,
        option: Option<QuestionOption>,
        note: String,
    },
    Withdrawn {
        note: String,
    },
    Defaulted {
        option: Option<QuestionOption>,
        note: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Answer {
    pub question: QuestionId,
    pub title: String,
    pub reply: Reply,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Asking {
    pub question: QuestionRef,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asked_of_other: Option<String>,
}

impl Display for Asking {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} ({})", self.title, self.question)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NewUnit<'a> {
    pub title: &'a str,
    pub body: &'a str,
    pub kind: &'a str,
    pub needs: &'a [On],
    pub starts_from: Option<&'a str>,
    pub payload: Option<&'a Value>,
    pub labels: &'a [String],
    pub priority: i64,
}

pub fn is_commit_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64)
        && text
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

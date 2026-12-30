use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use lane::{Clock, Member};
use machines::Machine;
use machines::unit::State;
use os::Os;
use serde::Serialize;
use store::Store;
use strum::IntoEnumIterator;
use tracker::{
    Above, Blocker, BrokenAt, Cursor, IssuePeople, LandedUnit, NewsItem, NewsKind, NotAsOf,
    OverseerWait, PlannedCommand, Run, RunId, Runs, TakesDefault, Tier, Tracker, Tried, UnitId,
    WaitGraph, WaitsOn,
};

use crate::awake::MaySleep;
use crate::guard::standing::Broken;
use crate::job::StepJob;
use crate::output::Render;

mod attended;
mod broken_guards;
mod faults;
mod globs_of_no_file;
mod held_back;
mod look;
mod looks;
mod no_lander;
mod not_written;
mod opened_sessions;
mod outside;
mod page;
mod planned;
mod queue;
mod sessions;

pub use attended::{AttendedLine, AttendsShown};
pub use faults::Fault;
pub use globs_of_no_file::{GlobOfNoFile, globs_that_match_no_file};
pub use look::Look;
pub use looks::{FailedLookLine, GithubSignIn, LandingQueueFull};
pub use no_lander::{NoLander, no_lander_for};
pub use not_written::{LOG_LIMIT, NotWritten};
pub use opened_sessions::{Fixes, OpenedSessions};
pub use outside::{AsksBriefly, NotRead, OUTSIDE_LIMIT, SERVICE_READS, part, within};
pub use page::{LANDED_ON_THE_PAGE, Page, Shows, write as write_page};
pub use planned::WentWrong;

#[cfg(test)]
pub use queue::HeldSeen;
pub(crate) use queue::said_of_parked;
pub use queue::{InLine, Listed, Queue, QueueSeen, RunsDry, held_in_log, queue};

pub use sessions::{SessionLine, sessions};

pub const NEWS_POLL: SignedDuration = SignedDuration::from_secs(2);

#[derive(Debug, Serialize)]
pub struct AskedLine {
    pub question: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asked_of: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub posted_at: Option<Timestamp>,
    pub title: String,
    pub asked_at: Timestamp,
    pub waiting: u32,
    pub above: Vec<Above>,
    pub options: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub takes_default: Option<TakesDefault>,
    #[serde(skip)]
    pub(crate) full: tracker::Question,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) kept_local: Option<&'static str>,
}

impl AskedLine {
    fn human(&self, text: &mut String, now: Timestamp, depth: usize) {
        let indent = "  ".repeat(depth);
        let age = self
            .asked_of
            .as_ref()
            .map(|login| {
                format!(
                    " ({} awaiting an answer from {login})",
                    page::lasted(now.duration_since(self.posted_at.unwrap_or(self.asked_at)))
                )
            })
            .unwrap_or_default();
        text.push_str(&format!(
            "{indent}{} {:?} is open since {}{age}{}; {} on it\n",
            self.question,
            self.title,
            clock_time(self.asked_at),
            self.takes_default_in_words(),
            units(self.waiting)
        ));
        if let Some(why) = self.kept_local {
            text.push_str(&format!("{indent}  kept local because it {why}\n"));
        }
        above_lines(text, &self.above, depth + 1);
    }

    fn takes_default_in_words(&self) -> String {
        self.takes_default
            .as_ref()
            .map(|later| format!(" and {later}"))
            .unwrap_or_default()
    }
}

#[derive(Debug, Serialize)]
pub struct StuckLine {
    pub incident: Option<i64>,
    pub cause: tracker::Cause,
    pub unit: UnitId,
    #[serde(flatten)]
    pub issue_people: Option<IssuePeople>,
    pub title: String,
    pub why: String,
    pub since: Timestamp,
    pub in_a_row: u32,
    pub tried: Vec<Tried>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_check: Option<lane::AttemptStep>,
    pub waiting: u32,
    pub above: Vec<Above>,
}

#[derive(Debug, Serialize)]
pub struct StrandedRun {
    pub run: RunId,
    pub build: os::Build,
    pub build_schema: Option<i64>,
    pub schema: i64,
}

impl StrandedRun {
    fn of(run: &Run, schema: i64) -> Option<StrandedRun> {
        run.stranded_below(schema).map(|on| StrandedRun {
            run: run.id,
            build: on.build.clone(),
            build_schema: on.schema,
            schema,
        })
    }

    fn line(&self) -> String {
        let understood = match self.build_schema {
            Some(understood) => format!("schema {understood}"),
            None => format!("a schema below {}", self.schema),
        };
        let keeper = match self.build_schema {
            Some(_) => "its keeper stopped",
            None => {
                "its keeper's unit, written by a wf build before keepers stopped on a newer schema, restarts that build every few seconds and fails each time"
            }
        };
        format!(
            "  run {} is stranded on wf build {}, which understands {understood}, while the state database is at schema {}: {keeper}, its lanes and lander are down, and sessions still running go unwatched. Run up --dry-run to see what each unit in flight does on this wf build, then up to move the run onto it; sessions are kept\n",
            self.run, self.build, self.schema
        )
    }
}

#[derive(Debug, Serialize)]
pub struct NeedsTheOwner {
    pub stranded_run: Option<StrandedRun>,
    pub low_disk: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github_sign_in: Option<GithubSignIn>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub no_lander: Vec<NoLander>,
    pub questions: Vec<AskedLine>,
    pub stuck: Vec<StuckLine>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub planned_commands: Vec<WentWrong>,
}

#[derive(Debug, Serialize)]
pub struct LaneLine {
    pub lane: String,
    pub running: bool,
    pub job: Option<String>,
    pub unit: Option<i64>,
    #[serde(flatten)]
    pub issue_people: Option<IssuePeople>,
    pub attempt: Option<u32>,
    pub step: Option<String>,
    pub since: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_job: Option<StepJob>,
    pub left_down: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_try: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle: Option<String>,
}

impl LaneLine {
    pub(super) fn is_idle(&self) -> bool {
        self.running && self.unit.is_none()
    }

    fn does(&self) -> String {
        let mut text = String::from(if self.running { ": running" } else { ": down" });
        if let (Some(unit), Some(attempt)) = (self.unit, self.attempt) {
            text.push_str(&format!(", unit {unit} at attempt {attempt}"));
        }
        if let Some(step) = &self.step {
            text.push_str(&format!(", {step}"));
        }
        if let Some(since) = self.since {
            text.push_str(&format!(" since {}", clock_time(since)));
        }
        if let Some(job) = &self.step_job {
            text.push_str(&format!(" ({})", job.in_words()));
        }
        if let Some(why) = &self.left_down {
            text.push_str(&format!(", left down: {why}"));
        }
        if let Some(at) = self.next_try {
            text.push_str(&format!(", next try at {}", clock_time(at)));
        }
        if let Some(why) = &self.idle {
            text.push_str(&format!(", idle: {why}"));
        }
        text
    }
}

#[derive(Debug, Serialize)]
pub struct GoalLaneLine {
    #[serde(flatten)]
    pub goal: tracker::GoalLane,
    #[serde(flatten)]
    pub line: LaneLine,
}

#[derive(Debug, Serialize)]
pub struct TurnLine {
    pub lander: String,
    pub unit: UnitId,
    #[serde(flatten)]
    pub issue_people: Option<IssuePeople>,
    pub title: String,
    pub alone: bool,
    pub holds: bool,
    pub since: Timestamp,
}

impl TurnLine {
    fn human(&self, branch: &str) -> String {
        format!(
            "  {} {} {branch} for unit {} {:?}, {}, since {}\n",
            self.lander,
            if self.holds { "holds" } else { "waits for" },
            self.unit,
            self.title,
            if self.alone {
                "alone"
            } else {
                "beside other unit scopes"
            },
            clock_time(self.since)
        )
    }
}

pub struct Landers<'a> {
    pub branch: &'a str,
    pub scopes: Option<&'a lane::Scopes>,
    pub landing_limit: SignedDuration,
    pub fetched_base: Option<FetchedBase<'a>>,
}

#[derive(Debug, Clone, Copy)]
pub struct FetchedBase<'a> {
    pub repo: &'a lane::Repo,
    pub read_within: std::time::Duration,
}

impl FetchedBase<'_> {
    fn last_moved(self) -> Option<Timestamp> {
        lane::base_last_moved(self.repo, self.read_within).unwrap_or_else(|error| {
            tracing::warn!(name: "status.base_moves_unread", why = %error, "status.base_moves_unread");
            None
        })
    }
}

#[derive(Debug, Serialize)]
pub struct OwnersLine {
    pub session: String,
    pub unit: i64,
    #[serde(flatten)]
    pub issue_people: Option<IssuePeople>,
    pub title: String,
    pub attempt: u32,
    pub step: Option<String>,
    pub since: Option<Timestamp>,
    pub held_until: Option<Timestamp>,
}

#[derive(Debug, Serialize)]
pub struct NeedsLine {
    pub unit: UnitId,
    #[serde(flatten)]
    pub issue_people: Option<IssuePeople>,
    pub title: String,
    pub on: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct WaitingLine {
    pub unit: UnitId,
    #[serde(flatten)]
    pub issue_people: Option<IssuePeople>,
    pub title: String,
    pub since: Timestamp,
    pub ready: bool,
    pub only_the_owner_moves: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub people: Vec<String>,
    #[serde(skip)]
    others: BTreeMap<String, WaitDetails>,
    #[serde(skip)]
    yours: WaitDetails,
    #[serde(skip)]
    unconfirmed: bool,
    #[serde(skip)]
    labels: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kept_for_session: Option<String>,
    pub on: Vec<String>,
}

#[derive(Debug)]
struct WaitDetails {
    since: Timestamp,
    on: Vec<String>,
}

impl WaitingLine {
    fn kept_after_its_wait(&self) -> Option<String> {
        self.kept_for_session
            .as_deref()
            .filter(|_| self.ready)
            .map(|session| crate::wish::kept_after_its_wait(self.unit, session))
    }

    fn waits_on_you(&self) -> bool {
        self.only_the_owner_moves || (self.ready && self.kept_for_session.is_some())
    }

    fn named_wait(&self) -> bool {
        !self.others.is_empty() || (self.only_the_owner_moves && !self.people.is_empty())
    }

    fn shown_with(&self, question: &AskedLine) -> bool {
        self.on.len() == 1 && question.above.iter().any(|above| above.unit == self.unit)
    }

    fn idle(&self) -> String {
        let mut text = String::new();
        if self.only_the_owner_moves {
            text.push_str(&format!(
                "; unit {} waits on you: {}",
                self.unit,
                self.yours.on.join("; ")
            ));
        }
        if !self.others.is_empty() {
            let names = self.others.keys().cloned().collect::<Vec<_>>().join(", ");
            text.push_str(&format!("; unit {} waits on others ({names})", self.unit));
        }
        if self.unconfirmed {
            text.push_str(&format!(
                "; unit {}: who can move it is not yet known",
                self.unit
            ));
        }
        text
    }

    fn human(&self, text: &mut String, now: Timestamp, depth: usize, details: &WaitDetails) {
        let indent = "  ".repeat(depth);
        text.push_str(&format!(
            "{indent}unit {} {:?} ({}): {}\n",
            self.unit,
            self.title,
            page::lasted(now.duration_since(details.since)),
            details.on.join("; ")
        ));
    }
}

#[derive(Debug, Serialize)]
pub struct RoomLine {
    pub lane: String,
    pub unit: UnitId,
    #[serde(flatten)]
    pub issue_people: Option<IssuePeople>,
    pub title: String,
    pub attempt: u32,
    pub memory: Option<u64>,
    pub slots: Vec<String>,
    pub why: String,
    pub since: Timestamp,
}

impl RoomLine {
    fn on(&self) -> String {
        let mut on: Vec<String> = Vec::new();
        if let Some(memory) = self.memory {
            on.push(format!("{} of memory", jobs::bytes_in_words(memory)));
        }
        on.extend(self.slots.iter().map(|slot| format!("the slot {slot}")));
        if on.is_empty() {
            String::from("room")
        } else {
            on.join(" and ")
        }
    }
}

#[derive(Debug, Serialize)]
pub struct BuildLine {
    pub lane: String,
    pub unit: UnitId,
    #[serde(flatten)]
    pub issue_people: Option<IssuePeople>,
    pub title: String,
    pub attempt: u32,
    pub why: String,
    pub since: Timestamp,
}

#[derive(Debug, Serialize)]
pub struct FolderLine {
    #[serde(flatten)]
    pub wait: jobs::FolderWait,
    pub command: Vec<String>,
    pub unit: Option<UnitId>,
    #[serde(flatten)]
    pub issue_people: Option<IssuePeople>,
    pub title: Option<String>,
}

impl FolderLine {
    fn why(&self) -> String {
        format!(
            "{} holds the build folder {}, which job {} (`{}`) waits for",
            self.wait.held_by,
            self.wait.folder.display(),
            self.wait.job,
            jobs::command_in_brief(&self.command)
        )
    }

    fn line(&self) -> String {
        let of_unit = match (self.unit, &self.title) {
            (Some(unit), Some(title)) => format!(" in unit {unit} {title:?}"),
            _ => String::new(),
        };
        format!(
            "  job {} waits since {}{of_unit}: {}",
            self.wait.job,
            clock_time(self.wait.since),
            self.why()
        )
    }
}

fn folder_waits(store: &mut Store, os: &dyn Os, now: Timestamp) -> anyhow::Result<Vec<FolderLine>> {
    let mut jobs = jobs::Jobs::new(store, os);
    let mut waiting = Vec::new();
    for wait in jobs.folder_waits()? {
        let job = jobs.observe(wait.job, now)?;
        if let Some(wait) = jobs.folder_wait(wait.job)? {
            waiting.push((wait, job));
        }
    }
    waiting
        .into_iter()
        .map(|(wait, job)| {
            let attempt = job.tag.as_deref().and_then(lane::attempt_of_job);
            let unit = attempt.map(|(unit, _)| unit);
            let title = unit
                .map(|unit| Tracker::new(store).show(unit))
                .transpose()?
                .map(|(unit, ..)| unit.title);
            Ok(FolderLine {
                wait,
                command: job.spec.command,
                issue_people: match attempt {
                    Some((id, attempt)) => {
                        tracker::issue_people_at(store.sql()?, id, Some(attempt))?
                    }
                    None => None,
                },
                unit,
                title,
            })
        })
        .collect()
}

#[derive(Debug, Serialize)]
pub struct KeyLine {
    pub key: String,
    pub name: Option<String>,
    pub since: Option<Timestamp>,
    pub by: String,
    pub job: Option<i64>,
    pub waiting: Vec<WaitingProcess>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cannot_tell: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct WaitingProcess {
    pub pid: u32,
    pub job: Option<i64>,
}

impl KeyLine {
    fn line(&self) -> String {
        let since = self
            .since
            .map(|since| format!(" since {}", clock_time(since)))
            .unwrap_or_default();
        let name = self
            .name
            .as_ref()
            .map(|name| format!(" {name}"))
            .unwrap_or_default();
        let mut line = format!(
            "  the cache key {}{name} is being written{since} by {}",
            &self.key[..12],
            self.by
        );
        if !self.waiting.is_empty() {
            let waiting: Vec<String> = self
                .waiting
                .iter()
                .map(|waiting| match waiting.job {
                    Some(job) => format!("process {} in job {job}", waiting.pid),
                    None => format!("process {}", waiting.pid),
                })
                .collect();
            line.push_str(&format!("; waiting on it: {}", waiting.join(", ")));
        }
        if let Some(cannot_tell) = &self.cannot_tell {
            line.push_str(&format!("; cannot tell {cannot_tell}"));
        }
        line
    }
}

#[derive(Debug, Serialize)]
pub struct PausedLane {
    pub lane: String,
    pub provider: Option<lane::Plan>,
    pub unit: Option<UnitId>,
    #[serde(flatten)]
    pub issue_people: Option<IssuePeople>,
    pub title: Option<String>,
    pub until: Timestamp,
    pub why: String,
    pub since: Timestamp,
}

impl PausedLane {
    fn does_not(&self) -> String {
        match (self.unit, &self.title) {
            (Some(unit), Some(title)) => {
                format!("holds {title} ({unit}) and starts no session on it")
            }
            _ => String::from("takes no new claim"),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct ProviderLine {
    pub provider: Option<lane::Plan>,
    pub until: Option<Timestamp>,
    pub why: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_try: Option<Timestamp>,
}

impl ProviderLine {
    fn with_no_lane_waiting(plan: lane::Plan, pause: Option<lane::Pause>) -> ProviderLine {
        ProviderLine {
            provider: Some(plan),
            until: pause.as_ref().map(|pause| pause.until),
            next_try: pause.as_ref().and_then(|pause| pause.next_try),
            why: pause.map(|pause| pause.why),
        }
    }

    fn of(paused: &[PausedLane]) -> Vec<ProviderLine> {
        let mut last: BTreeMap<Option<lane::Plan>, &PausedLane> = BTreeMap::new();
        for lane in paused {
            let kept = last.entry(lane.provider).or_insert(lane);
            if lane.until > kept.until {
                *kept = lane;
            }
        }
        last.into_iter()
            .map(|(provider, lane)| ProviderLine {
                provider,
                until: Some(lane.until),
                why: Some(lane.why.clone()),
                next_try: None,
            })
            .collect()
    }

    fn next_try_in(&self, text: &mut String, indent: &str) {
        if let Some(next) = self.next_try {
            let says = crate::usage::next_try(&clock_time(next));
            text.push_str(&format!("{indent}{says}\n"));
        }
    }

    fn paused_with_no_lane_waiting(
        &self,
        paused: &[PausedLane],
        shown_at: impl Fn(Timestamp) -> String,
    ) -> Option<String> {
        let until = self.until?;
        if paused.iter().any(|lane| lane.provider == self.provider) {
            return None;
        }
        Some(format!(
            "{} is paused until {}, and no lane waits for it",
            self.name(),
            shown_at(until)
        ))
    }

    fn name(&self) -> &'static str {
        self.provider.map_or("unknown provider", lane::Plan::name)
    }

    fn why_unnamed(&self) -> &str {
        let why = self.why.as_deref().unwrap_or_default();
        lane::Plan::named_in(why).map_or(why, |(_, why)| why)
    }

    fn human(&self, text: &mut String, paused: &[PausedLane]) {
        let name = self.name();
        let Some(until) = self.until else {
            text.push_str(&format!("  {name} is free\n"));
            return;
        };
        let says = self
            .paused_with_no_lane_waiting(paused, clock_time)
            .unwrap_or_else(|| format!("{name} is waited for until {}", clock_time(until)));
        text.push_str(&format!("  {says}: {}\n", self.why_unnamed()));
        self.next_try_in(text, "    ");
        for lane in paused.iter().filter(|lane| lane.provider == self.provider) {
            let ends = if lane.until == until {
                String::from("then")
            } else {
                clock_time(lane.until)
            };
            text.push_str(&format!(
                "    {} {} until {ends}\n",
                lane.lane,
                lane.does_not()
            ));
        }
    }
}

fn paused_on_one_provider(text: &mut String, paused: &[PausedLane]) {
    let mut pauses: Vec<Vec<&PausedLane>> = Vec::new();
    for lane in paused {
        match pauses
            .iter_mut()
            .find(|alike| alike[0].until == lane.until && alike[0].why == lane.why)
        {
            Some(alike) => alike.push(lane),
            None => pauses.push(vec![lane]),
        }
    }
    for alike in pauses {
        let (until, why) = (clock_time(alike[0].until), &alike[0].why);
        if alike.iter().all(|lane| lane.unit.is_none()) {
            let lanes: Vec<&str> = alike.iter().map(|lane| lane.lane.as_str()).collect();
            text.push_str(&format!(
                "  {} {} nothing until {until}: {why}\n",
                lanes.join(", "),
                if lanes.len() == 1 { "claims" } else { "claim" },
            ));
        } else if let [lane] = alike[..] {
            text.push_str(&format!(
                "  {} {} until {until}: {why}\n",
                lane.lane,
                lane.does_not()
            ));
        } else {
            text.push_str(&format!(
                "  {} lanes wait until {until}: {why}\n",
                alike.len()
            ));
            for lane in alike {
                text.push_str(&format!("    {} {}\n", lane.lane, lane.does_not()));
            }
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Waits {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<String>,
    #[serde(skip)]
    pub(crate) issue_waits: Vec<crate::issue_needs::IssueWait>,
    pub needs: Vec<NeedsLine>,
    pub waiting: Vec<WaitingLine>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub questions_for_others: Vec<AskedLine>,
    pub usage: Vec<ProviderLine>,
    pub room: Vec<RoomLine>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub builds: Vec<BuildLine>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<FolderLine>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<KeyLine>,
    pub paused: Vec<PausedLane>,
}

#[derive(Default)]
struct ForPerson<'a> {
    questions: Vec<&'a AskedLine>,
    units: Vec<(&'a WaitingLine, &'a WaitDetails)>,
}

impl Waits {
    fn by_person(&self) -> BTreeMap<&str, ForPerson<'_>> {
        let mut groups = BTreeMap::<&str, ForPerson<'_>>::new();
        for question in &self.questions_for_others {
            if let Some(login) = question.asked_of.as_deref() {
                groups.entry(login).or_default().questions.push(question);
            }
        }
        for line in &self.waiting {
            for (name, details) in &line.others {
                let group = groups.entry(name).or_default();
                if !group.questions.iter().any(|asked| line.shown_with(asked)) {
                    group.units.push((line, details));
                }
            }
        }
        groups
    }
}

#[derive(Debug, Serialize)]
pub struct LandedSince {
    pub since: Timestamp,
    pub units: Vec<LandedLine>,
}

#[derive(Debug, Serialize)]
pub struct LandedLine {
    #[serde(flatten)]
    pub landed: LandedUnit,
    #[serde(flatten)]
    pub issue_people: Option<IssuePeople>,
}

#[derive(Debug, Serialize)]
pub struct OnAnotherBuild {
    pub installed: os::Build,
    pub run: os::Build,
}

#[derive(Debug, Serialize)]
pub struct GithubLine {
    pub refused_at: Timestamp,
    pub until: Timestamp,
    pub refusals: u32,
    pub why: String,
}

impl GithubLine {
    fn of(refused: &lane::Refused) -> GithubLine {
        GithubLine {
            refused_at: refused.at,
            until: refused.until,
            refusals: refused.refusals,
            why: refused.why.clone(),
        }
    }

    fn outage(&self) -> String {
        format!(
            "GitHub could not be reached or answered with a server error at {} ({}): no lane on this machine takes work and no lander of wf's own queue lands until {}, and the attempts it ended do not count ({})\n",
            clock_time(self.refused_at),
            self.why,
            clock_time(self.until),
            match self.refusals {
                1 => String::from("1 failure"),
                n => format!("{n} failures in a row, each making the wait longer up to its limit"),
            }
        )
    }

    fn line(&self) -> String {
        format!(
            "GitHub refused a gh call for its rate limit at {} ({}): lanes and probes on this machine make no gh call until {}, so a lane that takes GitHub issues is idle until then, not out of work ({} in a row)\n",
            clock_time(self.refused_at),
            self.why,
            clock_time(self.until),
            match self.refusals {
                1 => String::from("1 refusal"),
                n => format!("{n} refusals"),
            }
        )
    }
}

#[derive(Debug, Serialize)]
pub struct Status {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state_dir_warning: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub not_read: Vec<NotRead>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub not_written: Vec<NotWritten>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub private: Option<crate::own_harness::PrivateEntries>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub wrong_in_wf_toml: Vec<crate::factory::WrongInAFile>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub globs_of_no_file: Vec<GlobOfNoFile>,
    pub mcp_json: Option<crate::install::McpJsonDrift>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_config: Option<crate::install::CodexDrift>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opened_sessions: Option<OpenedSessions>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub broken_guards: Vec<Broken>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unread_input: Vec<Broken>,
    pub on_another_build: Option<OnAnotherBuild>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_asks_for: Option<crate::asked_for::AsksForAnother>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub way_back: Option<crate::way_back::WayBack>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wf_behind: Option<crate::update::LastChecked>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own_build_failed: Option<crate::own_build::FailedBuild>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github: Option<GithubLine>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github_outage: Option<GithubLine>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub failed_looks: Vec<FailedLookLine>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub landing_queue_full: Option<LandingQueueFull>,
    pub needs_the_owner: NeedsTheOwner,
    pub disk: jobs::DiskSpace,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_usage: Option<crate::disk_usage::DiskUsage>,
    pub broken_branch: Vec<BrokenAt>,
    pub run: Option<Run>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub outside_mine: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub planned_commands: Vec<PlannedCommand>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claims_held: Option<lane::ClaimsHeld>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held_by_hand: Option<lane::HeldByHand>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outside_hours: Option<lane::OutsideHours>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finishing: Option<tracker::ToFinish>,
    pub attended: Option<AttendedLine>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lingering: Option<os::Lingering>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sign_in_lost_at_reboot: Option<crate::up::SignInLostAtReboot>,
    pub unit_scopes: Vec<String>,
    pub lanes: Vec<LaneLine>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub goal_lanes: Vec<GoalLaneLine>,
    pub lander: Option<LaneLine>,
    pub scope_landers: Vec<LaneLine>,
    pub stack_lander: Option<LaneLine>,
    pub no_stack_lander: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub landing_stalled: Option<tracker::StalledLanding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_stack: Option<tracker::FailedStack>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waits_for_company: Option<lane::WaitsForCompany>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waits_for_settling: Option<lane::WaitsForSettling>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<SessionLine>,
    pub may_sleep: Vec<MaySleep>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_runner: Option<jobs::RunnerPicked>,
    pub branch: String,
    pub turns: Vec<TurnLine>,
    pub owner_sessions: Vec<OwnersLine>,
    pub waits: Waits,
    pub landed: Option<LandedSince>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub worth_caching: Vec<RepeatedCommand>,
    pub counts: BTreeMap<String, u32>,
    pub queue: Queue,
    pub faults: Vec<Fault>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub faults_not_judged: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub faults_not_over: Vec<String>,
    #[serde(skip)]
    evidence: faults::Evidence,
}

impl Status {
    pub fn with_messages(&mut self, store: &Store) -> anyhow::Result<()> {
        self.evidence.messages_not_taken = tracker::messages_not_taken(store.sql()?)?;
        self.judge_faults();
        Ok(())
    }

    pub fn with_sign_ins(
        &mut self,
        plans: impl IntoIterator<Item = lane::Plan>,
        usage_file: Option<&std::path::Path>,
    ) {
        let now = self.evidence.now;
        let plans: BTreeSet<lane::Plan> = plans.into_iter().collect();
        self.evidence.sign_ins_refused = usage_file
            .into_iter()
            .flat_map(|file| plans.iter().map(|plan| (*plan, plan.file(file))))
            .filter_map(|(plan, file)| {
                let outage = lane::read_usage(&file).trusted(now).outage?;
                Some((plan, outage.sign_in?))
            })
            .collect();
        self.judge_faults();
    }

    pub fn with_plans(
        &mut self,
        plans: impl IntoIterator<Item = lane::PlanWithLevel>,
        usage_file: Option<&std::path::Path>,
    ) {
        let now = self.evidence.now;
        let usage = &mut self.waits.usage;
        for with_level in plans {
            let plan = with_level.plan;
            let pause = usage_file.and_then(|base| with_level.pause_in(base, now));
            match usage.iter_mut().find(|line| line.provider == Some(plan)) {
                Some(waited_for) => waited_for.next_try = pause.and_then(|pause| pause.next_try),
                None => usage.push(ProviderLine::with_no_lane_waiting(plan, pause)),
            }
        }
        usage.sort_by_key(|line| line.provider);
    }

    pub fn with_github(&mut self, file: Option<&std::path::Path>) {
        let calls = file.map(lane::read_github).unwrap_or_default();
        let now = self.evidence.now;
        self.evidence.github_since = calls
            .unanswered_refusal(now)
            .map(|last| last.first_at.unwrap_or(last.at));
        self.github = calls.backing_off(now).map(GithubLine::of);
        let outage = file
            .map(|file| lane::read_github(&lane::outage_file(file)))
            .unwrap_or_default();
        self.evidence.outage_since = outage
            .unanswered_refusal(now)
            .map(|last| last.first_at.unwrap_or(last.at));
        self.github_outage = outage.backing_off(now).map(GithubLine::of);
        self.judge_faults();
    }

    pub fn with_not_written(&mut self, not_written: Vec<NotWritten>) {
        self.not_written = not_written;
        if self
            .not_written
            .iter()
            .any(|record| record.write_was_refused)
        {
            self.needs_the_owner.low_disk = true;
            self.evidence.low_since.get_or_insert(self.evidence.now);
        }
        self.judge_faults();
    }

    fn disk_lines(&self, text: &mut String, indent: &str) {
        text.push_str(&format!("{indent}{}\n", self.disk));
        for record in &self.not_written {
            text.push_str(&format!("{indent}{}", record.line()));
        }
        if let Some(usage) = &self.disk_usage {
            text.push_str(&usage.human());
        }
    }

    fn judge_faults(&mut self) {
        self.faults = faults::standing(self);
        self.faults_not_judged = faults::not_judged(self);
        self.faults_not_over = faults::not_over(self);
    }

    pub fn members(&self) -> impl Iterator<Item = &LaneLine> {
        self.members_but_goal_lanes()
            .chain(self.goal_lanes.iter().map(|goal| &goal.line))
    }

    fn sessions_of(&self, line: &LaneLine) -> impl Iterator<Item = &SessionLine> {
        let holds = (line.unit, line.attempt);
        self.sessions
            .iter()
            .filter(move |session| session.is_of(holds))
    }

    fn sessions_of_no_member(&self) -> impl Iterator<Item = &SessionLine> {
        self.sessions.iter().filter(|session| {
            !self
                .members()
                .any(|line| session.is_of((line.unit, line.attempt)))
        })
    }

    fn members_but_goal_lanes(&self) -> impl Iterator<Item = &LaneLine> {
        self.lanes
            .iter()
            .chain(&self.lander)
            .chain(&self.scope_landers)
            .chain(&self.stack_lander)
    }

    fn lanes_that_claim(&self, run: &Run) -> usize {
        self.lanes
            .iter()
            .filter(|lane| lane.running)
            .filter_map(|lane| tracker::lane_of_holder(&lane.lane))
            .filter(|lane| run.stops_claiming(*lane, self.evidence.now).is_none())
            .count()
    }

    fn work_for_lanes(&self) -> Option<WorkForLanes> {
        let run = self.run.as_ref()?;
        let lanes = self.lanes_that_claim(run);
        let dry = self.queue.runs_dry.filter(|_| lanes > 0)?;
        let labels = run.labels();
        Some(WorkForLanes {
            dry,
            lanes,
            passed_over: self.queue.passed_over_under(&labels),
            labels,
        })
    }

    fn runs_dry(&self, queue: &Queue, labels: &tracker::LabelFilter) -> Option<RunsDry> {
        let now = self.evidence.now;
        let run = self.run.as_ref()?;
        let claims_no_more = run.ended_at.is_some() || run.past_until(now) || run.finish.is_some();
        let takeable = queue.under(labels).total();
        self.evidence
            .lane_claims
            .filter(|_| queue.lists_all_work && !claims_no_more)
            .map(|claims| RunsDry::at_the_rate_of(claims, takeable, now))
    }

    pub fn with_queue(&mut self, mut queue: Queue) {
        let labels = self.labels_of_the_run();
        queue.runs_dry = self.runs_dry(&queue, &labels);
        queue.order_only(&labels);
        if !queue.approved_by_others.is_empty() {
            let others = &queue.approved_by_others;
            self.waits
                .issue_waits
                .retain(|wait| !wait.key().is_some_and(|key| others.contains_key(&key)));
            self.waits.issues = self
                .waits
                .issue_waits
                .iter()
                .map(|wait| wait.line.clone())
                .collect();
            let units: BTreeSet<_> = others.values().flatten().collect();
            self.waits.needs.retain(|need| !units.contains(&need.unit));
        }
        self.queue = queue;
        self.say_why_lanes_idle();
        self.judge_faults();
    }

    fn labels_of_the_run(&self) -> tracker::LabelFilter {
        self.run
            .as_ref()
            .map(|run| tracker::LabelFilter::only(&run.only))
            .unwrap_or_default()
    }

    fn holds_claims(&self) -> bool {
        self.claims_held.is_some()
            || self.held_by_hand.is_some()
            || self.outside_hours.is_some()
            || self.finishing.is_some()
    }

    fn move_line(&self) -> Option<String> {
        let moving = self.run.as_ref()?.moving.as_ref()?;
        Some(format!(
            "lanes and landers hold still for a move to wf build {}, told by up at {}",
            moving.to,
            clock_time(moving.since)
        ))
    }

    fn why_claims_are_held(&self) -> Option<String> {
        let by_hand = self.held_by_hand.as_ref().map(|held| {
            format!(
                "{} holds new claims {} ({})",
                tracker::actor_in_words(&held.by),
                crate::up::until_go_on(held),
                why_held(held)
            )
        });
        let by_up = self
            .claims_held
            .as_ref()
            .map(|held| format!("{} ({})", held_until(held), held.why));
        let by_hours = self
            .outside_hours
            .as_ref()
            .map(crate::up::outside_hours_line);
        let by_finish = self.finishing.as_ref().map(|_| {
            String::from(
                "it claims nothing new, as the run ends once nothing is in flight any more",
            )
        });
        let every: Vec<_> = by_hand
            .into_iter()
            .chain(by_up)
            .chain(by_hours)
            .chain(by_finish)
            .chain(self.move_line())
            .collect();
        (!every.is_empty()).then(|| every.join(", and "))
    }

    fn queued_on_questions(&self, labels: &tracker::LabelFilter) -> String {
        let mut why = String::new();
        for (questions, who) in [
            (&self.needs_the_owner.questions, "you"),
            (&self.waits.questions_for_others, "others"),
        ] {
            for question in questions {
                if question.above.iter().any(|above| {
                    self.queue
                        .waiting_labels
                        .get(&above.unit)
                        .is_some_and(|unit| labels.takes(unit))
                }) {
                    why.push_str(&format!("; {} waits on {who}", question.question));
                    if let Some(login) = &question.asked_of {
                        why.push_str(&format!(" ({login})"));
                    }
                }
            }
        }
        why
    }

    fn say_why_lanes_idle(&mut self) {
        let labels = self.labels_of_the_run();
        let why = |line: &LaneLine, labels: &tracker::LabelFilter| {
            line.is_idle().then(|| match self.why_claims_are_held() {
                Some(why) => why,
                None => self
                    .takes_nothing_because(&line.lane, labels)
                    .unwrap_or_else(|| {
                        let mut why = self.queue.idle_because(labels);
                        if self.queue.under(labels).total() == 0 {
                            why.push_str(&self.queued_on_questions(labels));
                            why.extend(
                                self.waits
                                    .waiting
                                    .iter()
                                    .filter(|line| {
                                        (line.named_wait() || line.unconfirmed)
                                            && labels.takes(&line.labels)
                                    })
                                    .map(WaitingLine::idle),
                            );
                        }
                        why
                    }),
            })
        };
        let lanes: Vec<_> = self.lanes.iter().map(|line| why(line, &labels)).collect();
        let goal_lanes: Vec<_> = self
            .goal_lanes
            .iter()
            .map(|GoalLaneLine { goal, line }| {
                why(line, &tracker::LabelFilter::only([&goal.label]))
            })
            .collect();
        for (line, idle) in self.lanes.iter_mut().zip(lanes) {
            line.idle = idle;
        }
        for (goal, idle) in self.goal_lanes.iter_mut().zip(goal_lanes) {
            goal.line.idle = idle;
        }
    }
}

struct WorkForLanes {
    dry: RunsDry,
    lanes: usize,
    passed_over: usize,
    labels: tracker::LabelFilter,
}

impl WorkForLanes {
    fn units_and_issues(&self) -> String {
        let work = match self.dry.takeable {
            0 => String::from("no takeable unit or issue"),
            1 => String::from("1 takeable unit or issue"),
            n => format!("{n} takeable units and issues"),
        };
        if self.labels.is_everything() {
            work
        } else {
            format!("{work} under the labels this run takes ({})", self.labels)
        }
    }

    fn and_passed_over(&self) -> String {
        match self.passed_over {
            0 => String::new(),
            n => format!(" and {n} passed over for their pause level"),
        }
    }

    fn running_lanes(&self) -> String {
        match self.lanes {
            1 => String::from("1 running lane"),
            n => format!("{n} running lanes"),
        }
    }

    fn lasts(&self) -> String {
        let rate = self.dry.claimed_an_hour;
        match self.dry.at {
            Some(at) if self.dry.takeable > 0 => format!(
                "; at the {rate:.1} an hour this machine's lanes claimed, the last goes at {}, or sooner if lanes elsewhere take the same label",
                at.to_zoned_datetime(TimeZone::system())
                    .strftime("%Y-%m-%d %H:%M")
            ),
            _ => String::new(),
        }
    }
}

fn why_held(held: &lane::HeldByHand) -> &str {
    if held.why.trim().is_empty() {
        "no reason given"
    } else {
        &held.why
    }
}

fn held_until(held: &lane::ClaimsHeld) -> String {
    format!(
        "new claims are held until {} at the latest",
        clock_time(held.until)
    )
}

fn clock_time(at: Timestamp) -> String {
    at.to_zoned_datetime(TimeZone::system())
        .strftime("%H:%M:%S")
        .to_string()
}

fn units(count: u32) -> String {
    match count {
        1 => String::from("1 unit waits"),
        n => format!("{n} units wait"),
    }
}

fn above_lines(text: &mut String, above: &[Above], depth: usize) {
    for line in Above::lines(above, depth) {
        text.push_str(&line);
        text.push('\n');
    }
}

impl StuckLine {
    fn human(&self, text: &mut String, under: Under) {
        let depth = match under {
            Under::NoHeading => 1,
            Under::ItsCause => 2,
        };
        text.push_str(&format!(
            "{}unit {} {:?} is stuck since {}: {}",
            "  ".repeat(depth),
            self.unit,
            self.title,
            clock_time(self.since),
            self.why
        ));
        if self.waiting > 0 {
            text.push_str(&format!("; {} on it", units(self.waiting)));
        }
        text.push('\n');
        self.tried_lines(text, depth + 1, under);
        above_lines(text, &self.above, depth + 1);
    }

    fn cause_in_words(&self) -> Option<String> {
        let classified = self.cause != tracker::Cause::Unclassified;
        match self.in_a_row {
            0 | 1 => classified.then(|| format!("cause {}", self.cause)),
            many if classified => Some(format!("cause {}, {many} times in a row", self.cause)),
            many => Some(format!("stuck {many} times in a row")),
        }
    }

    fn tried_lines(&self, text: &mut String, depth: usize, under: Under) {
        let indent = "  ".repeat(depth);
        let heading_says_it = under == Under::ItsCause && self.in_a_row <= 1;
        if let Some(cause) = self.cause_in_words()
            && !heading_says_it
        {
            text.push_str(&format!("{indent}{cause}\n"));
        }
        if let Some(check) = &self.failed_check {
            text.push_str(&format!("{indent}{check}\n"));
        }
        for tried in &self.tried {
            text.push_str(&format!(
                "{indent}tried: {} by {} at {}",
                tried.event,
                tracker::actor_in_words(&tried.actor),
                tried.at
            ));
            if !tried.note.is_empty() {
                text.push_str(&format!(": {}", tried.note));
            }
            text.push('\n');
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Under {
    NoHeading,
    ItsCause,
}

fn shared_causes(stuck: &[StuckLine]) -> Vec<(&tracker::Cause, Vec<&StuckLine>)> {
    let mut by_cause: Vec<(&tracker::Cause, Vec<&StuckLine>)> = Vec::new();
    for line in stuck.iter().filter(|line| line.incident.is_none()) {
        if matches!(
            line.cause,
            tracker::Cause::Unclassified | tracker::Cause::NeedsOperator
        ) {
            continue;
        }
        match by_cause.iter_mut().find(|(cause, _)| **cause == line.cause) {
            Some((_, lines)) => lines.push(line),
            None => by_cause.push((&line.cause, vec![line])),
        }
    }
    by_cause.retain(|(_, lines)| lines.len() > 1);
    by_cause
}

fn stuck_lines(text: &mut String, stuck: &[StuckLine]) {
    let shared = shared_causes(stuck);
    let mut incidents: BTreeMap<i64, Vec<&StuckLine>> = BTreeMap::new();
    for line in stuck {
        match line.incident {
            Some(incident) => incidents.entry(incident).or_default().push(line),
            None => match shared.iter().any(|(cause, _)| **cause == line.cause) {
                true => {}
                false => line.human(text, Under::NoHeading),
            },
        }
    }
    for (cause, lines) in shared {
        let since = lines.iter().map(|line| line.since).min();
        text.push_str(&format!(
            "  cause {cause}: {} units stuck{}\n",
            lines.len(),
            since.map_or(String::new(), |since| format!(
                " since {}",
                clock_time(since)
            ))
        ));
        for line in lines {
            line.human(text, Under::ItsCause);
        }
    }
    for (incident, lines) in incidents {
        let Some(first) = lines.iter().min_by_key(|line| line.since) else {
            continue;
        };
        text.push_str(&format!(
            "  incident {incident}, {}: {} stuck since {}\n",
            first.cause,
            match lines.len() {
                1 => String::from("1 unit"),
                many => format!("{many} units"),
            },
            clock_time(first.since)
        ));
        for line in lines {
            line.human(text, Under::ItsCause);
        }
    }
}

impl Render for Status {
    fn human(&self) -> String {
        let owner = &self.needs_the_owner;
        let mut text = self
            .mcp_json
            .as_ref()
            .map(|drift| format!("{}\n", drift.line()))
            .unwrap_or_default();
        if let Some(line) = self.state_dir_warning {
            text.push_str(line);
            text.push('\n');
        }
        if let Some(private) = &self.private {
            text.push_str(&private.line());
        }
        text.extend(
            self.wrong_in_wf_toml
                .iter()
                .map(crate::factory::WrongInAFile::line),
        );
        text.extend(self.globs_of_no_file.iter().map(GlobOfNoFile::line));
        if let Some(drift) = &self.codex_config {
            text.push_str(&drift.human());
        }
        if let Some(opened) = &self.opened_sessions {
            text.push_str(&opened.lines());
        }
        text.push_str(&broken_guards::lines(
            &self.broken_guards,
            &self.unread_input,
        ));
        text.push_str(&match &self.on_another_build {
            Some(another) if owner.stranded_run.is_none() => format!(
                "the installed wf build {} is not the run's: lanes and lander still run wf build {}; up moves them onto it, and sessions keep running\n",
                another.installed, another.run
            ),
            _ => String::new(),
        });
        if let Some(another) = &self.branch_asks_for {
            text.push_str(&another.line());
        }
        for not_read in &self.not_read {
            text.push_str(&not_read.line());
        }
        if let Some(github) = &self.github {
            text.push_str(&github.line());
        }
        if let Some(outage) = &self.github_outage {
            text.push_str(&outage.outage());
        }
        for failed in &self.failed_looks {
            text.push_str(&failed.line());
        }
        let by_person = self.waits.by_person();
        let yours: Vec<_> = self
            .waits
            .waiting
            .iter()
            .filter(|line| line.named_wait() && line.only_the_owner_moves)
            .collect();
        let names = !by_person.is_empty()
            || !yours.is_empty()
            || owner.questions.iter().any(|asked| asked.asked_of.is_some());
        let nothing = owner.stranded_run.is_none()
            && owner.questions.is_empty()
            && owner.stuck.is_empty()
            && !owner.low_disk
            && owner.github_sign_in.is_none()
            && owner.no_lander.is_empty()
            && owner.planned_commands.is_empty()
            && yours.is_empty();
        text.push_str(match (names, nothing) {
            (true, true) => "nothing waits on you\n",
            (true, false) => "waits on you:\n",
            (false, true) => "nothing waits on the operator\n",
            (false, false) => "waits on the operator:\n",
        });
        if owner.low_disk {
            self.disk_lines(&mut text, "  ");
        }
        if let Some(stranded) = &owner.stranded_run {
            text.push_str(&stranded.line());
        }
        if let Some(sign_in) = &owner.github_sign_in {
            text.push_str(&sign_in.line());
        }
        for line in &owner.no_lander {
            text.push_str(&format!("  {}\n", line.says()));
        }
        for asked in &owner.questions {
            asked.human(&mut text, self.evidence.now, 1);
        }
        for line in yours {
            if !owner.questions.iter().any(|asked| line.shown_with(asked)) {
                line.human(&mut text, self.evidence.now, 1, &line.yours);
            }
        }
        stuck_lines(&mut text, &owner.stuck);
        for wrong in &owner.planned_commands {
            text.push_str(&wrong.human());
        }
        if !by_person.is_empty() {
            text.push_str("waits on others:\n");
            for (name, waits) in by_person {
                text.push_str(&format!("  {name}:\n"));
                for asked in waits.questions {
                    asked.human(&mut text, self.evidence.now, 2);
                }
                for (line, details) in waits.units {
                    line.human(&mut text, self.evidence.now, 2, details);
                }
            }
        }
        if !owner.low_disk {
            self.disk_lines(&mut text, "");
        }
        if let Some(picked) = &self.job_runner {
            text.push_str(&format!("{picked}\n"));
        }
        if !self.faults.is_empty() {
            text.push_str("faults:\n");
            for fault in &self.faults {
                text.push_str(&format!(
                    "  {} since {}: {}\n",
                    fault.key, fault.since, fault.reason
                ));
            }
        }
        if !self.faults_not_judged.is_empty() {
            text.push_str(&format!(
                "faults that may stand, since what shows them was not read: {}\n",
                self.faults_not_judged.join(", ")
            ));
        }
        if let Some(behind) = &self.wf_behind {
            text.push_str(&behind.line());
        }
        if let Some(failed) = &self.own_build_failed {
            text.push_str(&failed.line());
        }
        match self.broken_branch.first() {
            None => text.push_str("the branch is not known to be broken\n"),
            Some(first) => {
                text.push_str(&format!(
                    "the branch is broken since {} ({})",
                    first.commit,
                    clock_time(first.since)
                ));
                let failing: Vec<&str> = self
                    .broken_branch
                    .iter()
                    .flat_map(|broken| broken.failing.iter().map(String::as_str))
                    .collect();
                if !failing.is_empty() {
                    text.push_str(&format!(": {} fails", failing.join(", ")));
                }
                let later: Vec<&str> = self
                    .broken_branch
                    .iter()
                    .skip(1)
                    .map(|broken| broken.commit.as_str())
                    .collect();
                if !later.is_empty() {
                    text.push_str(&format!(", and at {}", later.join(", ")));
                }
                text.push('\n');
            }
        }
        match &self.run {
            Some(run) => text.push_str(&format!(
                "run {}: {}\n",
                run.id,
                crate::up::describe(run, &self.unit_scopes)
            )),
            None => text.push_str("no run is open\n"),
        }
        if let Some(line) = crate::up::outside_mine_line(&self.outside_mine) {
            text.push_str(&format!("{line}\n"));
        }
        planned::to_come(&mut text, &self.planned_commands, self.evidence.now);
        if let Some(held) = &self.held_by_hand {
            text.push_str(&format!(
                "  {} holds new claims {}, since {}: {}. What is started goes on and lands\n",
                tracker::actor_in_words(&held.by),
                crate::up::until_go_on(held),
                crate::up::local_time(held.since),
                why_held(held)
            ));
        }
        if let Some(held) = &self.claims_held {
            text.push_str(&format!(
                "  {}, since {}: {}. What is in flight goes on, and lanes claim again once up moves the run, gives up or ends\n",
                held_until(held),
                clock_time(held.since),
                held.why
            ));
        }
        if let Some(line) = self.move_line() {
            text.push_str(&format!(
                "  {line}. What is in flight goes on, and the keeper of that wf build starts them again. If this line stays, that keeper did not start: run up again from that wf build\n"
            ));
        }
        if let Some(outside) = &self.outside_hours {
            text.push_str(&format!(
                "  {}. What is started goes on and lands\n",
                crate::up::outside_hours_line(outside)
            ));
        }
        if let (Some(run), Some(finishing)) = (&self.run, &self.finishing) {
            text.push_str(&format!(
                "  the run {}. Lanes claim nothing new, and up before then keeps it open\n",
                crate::up::ends_once_landed(run)
            ));
            for line in crate::up::to_finish_lines(finishing) {
                text.push_str(&format!("    {line}\n"));
            }
        }
        if let Some(way_back) = &self.way_back {
            text.push_str(&format!("  {}\n", way_back.line()));
        }
        if self.run.is_some() {
            text.push_str(&format!(
                "  {}\n",
                attended::line(self.attended.as_ref(), self.evidence.now)
            ));
        }
        if self.no_stack_lander {
            text.push_str(&format!("  {}\n", crate::up::NO_STACK_LANDER));
        }
        if let Some(stalled) = &self.landing_stalled {
            text.push_str(&format!(
                "  landing has stalled since {}: {}\n",
                clock_time(stalled.since),
                stalled.says
            ));
        }
        if let Some(alone) = &self.waits_for_company {
            text.push_str(&format!(
                "  {}\n",
                crate::stack_lander::waits_in_words(alone)
            ));
        }
        if let Some(settling) = &self.waits_for_settling {
            text.push_str(&format!(
                "  {}\n",
                crate::stack_lander::waits_for_settling_in_words(settling)
            ));
        }
        if let Some(failed) = &self.failed_stack {
            text.push_str(&format!("  {}: {}\n", clock_time(failed.at), failed.says));
        }
        if let Some(warning) = self.lingering.as_ref().and_then(crate::up::logout_warning) {
            text.push_str(&format!("  {warning}\n"));
        }
        if let Some(lost) = &self.sign_in_lost_at_reboot {
            text.push_str(&format!("  {}\n", lost.says));
        }
        for line in self.members_but_goal_lanes() {
            text.push_str(&format!("  {}{}\n", line.lane, line.does()));
            for session in self.sessions_of(line) {
                text.push_str(&format!("    {}\n", session.says(self.evidence.now)));
                session.add_runs_at(&mut text, "      ");
            }
        }
        if !self.goal_lanes.is_empty() {
            text.push_str("lanes for one goal:\n");
            for GoalLaneLine { goal, line } in &self.goal_lanes {
                text.push_str(&format!(
                    "  {} ({}), only {}{}{}\n{}",
                    goal.name,
                    goal.holder,
                    goal.label,
                    line.does(),
                    if goal.state == machines::goal_lane::State::Ending {
                        ", ending"
                    } else {
                        ""
                    },
                    crate::up::goal_lines(goal, "    ")
                ));
                for session in self.sessions_of(line) {
                    text.push_str(&format!("    {}\n", session.says(self.evidence.now)));
                    session.add_runs_at(&mut text, "      ");
                }
            }
        }
        for session in self.sessions_of_no_member() {
            text.push_str(&format!(
                "  unit {} at attempt {}, held by no lane shown: {}\n",
                session.unit,
                session.attempt,
                session.says(self.evidence.now)
            ));
            session.add_runs_at(&mut text, "    ");
        }
        crate::awake::human(&self.may_sleep, &mut text);
        for turn in &self.turns {
            text.push_str(&turn.human(&self.branch));
        }
        for line in &self.owner_sessions {
            text.push_str(&format!(
                "  session {} someone opened: unit {} ({}) at attempt {}",
                line.session, line.unit, line.title, line.attempt
            ));
            if let Some(step) = &line.step {
                text.push_str(&format!(", {step}"));
            }
            if let Some(since) = line.since {
                text.push_str(&format!(" since {}", clock_time(since)));
            }
            if let Some(until) = line.held_until {
                text.push_str(&format!(
                    ", held until {}",
                    until
                        .to_zoned_datetime(TimeZone::system())
                        .strftime("%Y-%m-%d %H:%M")
                ));
            }
            text.push('\n');
        }
        if let Some(work) = self.work_for_lanes() {
            text.push_str(&format!(
                "work for the lanes: {} for {}{}\n",
                work.units_and_issues(),
                work.running_lanes(),
                work.lasts()
            ));
        }
        if let Some(full) = &self.landing_queue_full {
            text.push_str(&format!("{}\n", full.says()));
        }
        self.queue.human(&mut text);
        let waits = &self.waits;
        let one_provider = waits.usage.len() <= 1;
        let shown_in_queue: BTreeSet<&str> = self
            .queue
            .held_back
            .iter()
            .map(|held| held.key.as_str())
            .collect();
        let issues: Vec<held_back::HeldIssue<'_>> = waits
            .issue_waits
            .iter()
            .filter(|wait| {
                !wait
                    .key()
                    .is_some_and(|key| shown_in_queue.contains(key.as_str()))
            })
            .map(|wait| held_back::HeldIssue {
                line: wait.line.clone(),
                on: &wait.on,
            })
            .collect();
        if !issues.is_empty()
            || !waits.needs.is_empty()
            || waits.waiting.iter().any(|line| !line.named_wait())
            || !waits.room.is_empty()
            || !waits.builds.is_empty()
            || !waits.folders.is_empty()
            || !waits.keys.is_empty()
            || (one_provider && waits.usage.iter().any(|line| line.until.is_some()))
        {
            text.push_str("waits:\n");
        }
        text.push_str(&held_back::in_short(
            &issues,
            "issues that wait",
            "waits.issues",
        ));
        for line in &waits.needs {
            text.push_str(&format!(
                "  unit {} {:?} waits on {}\n",
                line.unit,
                line.title,
                line.on.join(", ")
            ));
        }
        for line in waits.waiting.iter().filter(|line| !line.named_wait()) {
            let state = if let Some(kept) = line.kept_after_its_wait() {
                format!("is done waiting: {kept}")
            } else if line.ready {
                String::from("is done waiting: a lane resumes it next")
            } else if line.only_the_owner_moves {
                format!("only a person can move it: {}", line.on.join("; "))
            } else {
                format!(
                    "waits since {} on {}",
                    clock_time(line.since),
                    line.on.join("; ")
                )
            };
            text.push_str(&format!("  unit {} {:?} {state}\n", line.unit, line.title));
        }
        for line in &waits.room {
            text.push_str(&format!(
                "  {} waits since {} for {} to start unit {} {:?} at attempt {}: {}\n",
                line.lane,
                clock_time(line.since),
                line.on(),
                line.unit,
                line.title,
                line.attempt,
                line.why
            ));
        }
        for line in &waits.builds {
            text.push_str(&format!(
                "  {} waits since {} in unit {} {:?} at attempt {}: {}\n",
                line.lane,
                clock_time(line.since),
                line.unit,
                line.title,
                line.attempt,
                line.why
            ));
        }
        for line in &waits.folders {
            text.push_str(&line.line());
            text.push('\n');
        }
        for line in &waits.keys {
            text.push_str(&line.line());
            text.push('\n');
        }
        if one_provider {
            paused_on_one_provider(&mut text, &waits.paused);
            for line in &waits.usage {
                if let Some(says) = line.paused_with_no_lane_waiting(&waits.paused, clock_time) {
                    text.push_str(&format!("  {says}: {}\n", line.why_unnamed()));
                }
                line.next_try_in(&mut text, "  ");
            }
        } else {
            text.push_str("providers:\n");
            for line in &waits.usage {
                line.human(&mut text, &waits.paused);
            }
        }
        if !self.worth_caching.is_empty() {
            text.push_str(
                "worth caching, if a result depends only on its inputs (cache --help):\n",
            );
            for repeated in &self.worth_caching {
                text.push_str(&repeated.line());
                text.push('\n');
            }
        }
        if let Some(landed) = &self.landed {
            text.push_str(&format!(
                "landed since {}: {}\n",
                landed
                    .since
                    .to_zoned_datetime(TimeZone::system())
                    .strftime("%Y-%m-%d %H:%M"),
                landed.units.len()
            ));
            for LandedLine { landed: unit, .. } in &landed.units {
                text.push_str(&format!(
                    "  unit {} {:?} at {}",
                    unit.unit,
                    unit.title,
                    clock_time(unit.at)
                ));
                if let Some(commit) = &unit.commit {
                    text.push_str(&format!(", {commit}"));
                }
                text.push('\n');
            }
        }
        let counts: Vec<String> = self
            .counts
            .iter()
            .filter(|(_, count)| **count > 0)
            .map(|(state, count)| format!("{count} {state}"))
            .collect();
        text.push_str(&format!(
            "units: {}\n",
            if counts.is_empty() {
                String::from("none")
            } else {
                counts.join(", ")
            }
        ));
        text
    }
}

fn needs_the_owner(
    store: &mut Store,
    stranded_run: Option<StrandedRun>,
    low_disk: bool,
    no_lander: Vec<NoLander>,
    questions_for_others: &mut Vec<AskedLine>,
) -> anyhow::Result<NeedsTheOwner> {
    let graph = WaitGraph::read(store.sql()?)?;
    let mut questions = Vec::new();
    for question in Tracker::new(store)
        .questions()?
        .into_iter()
        .filter(|question| question.resolution.is_none())
    {
        let asked = tracker::asked_of(store.sql()?, &question)?;
        let yours = asked.as_ref().is_none_or(|recipient| recipient.you);
        let blocker = Blocker::Question(question.id);
        let line = AskedLine {
            question: question.reference().to_string(),
            posted_at: asked.as_ref().map(|recipient| recipient.since),
            asked_of: asked.map(|recipient| recipient.login),
            title: question.title.clone(),
            asked_at: question.created_at,
            waiting: graph.count_above(blocker),
            above: graph.above(blocker),
            options: question
                .options
                .iter()
                .map(|option| option.key.clone())
                .collect(),
            takes_default: question.takes_default.clone(),
            full: question,
            kept_local: None,
        };
        if yours {
            questions.push(line);
        } else {
            questions_for_others.push(line);
        }
    }
    let stuck = tracker::stuck_units(store.sql()?)?
        .into_iter()
        .map(|stuck| {
            let blocker = Blocker::Unit(stuck.unit);
            Ok(StuckLine {
                failed_check: lane::last_failed_check(store.sql()?, stuck.unit)?,
                incident: stuck.incident,
                unit: stuck.unit,
                issue_people: tracker::issue_people_at(store.sql()?, stuck.unit, None)?,
                title: stuck.title,
                why: stuck.why,
                cause: stuck.cause,
                since: stuck.since,
                in_a_row: stuck.in_a_row,
                tried: stuck.tried,
                waiting: graph.count_above(blocker),
                above: graph.above(blocker),
            })
        })
        .collect::<anyhow::Result<_>>()?;
    Ok(NeedsTheOwner {
        stranded_run,
        questions,
        stuck,
        low_disk,
        github_sign_in: None,
        no_lander,
        planned_commands: Vec::new(),
    })
}

fn held_issue_people(
    store: &Store,
    held: Option<&tracker::Unit>,
) -> anyhow::Result<Option<IssuePeople>> {
    let Some(unit) = held else {
        return Ok(None);
    };
    Ok(tracker::issue_people_at(
        store.sql()?,
        unit.id,
        Some(unit.attempt),
    )?)
}

fn waits(store: &mut Store, now: Timestamp) -> anyhow::Result<Waits> {
    let tracker = Tracker::new(store);
    let all = tracker.list(None)?;
    let title = |id: UnitId| {
        all.iter()
            .find(|unit| unit.id == id)
            .map(|unit| unit.title.clone())
            .unwrap_or_default()
    };
    let mut needs: BTreeMap<UnitId, Vec<String>> = BTreeMap::new();
    for need in tracker.all_needs(now)? {
        let queued = all
            .iter()
            .any(|unit| unit.id == need.unit && unit.state == State::Queued);
        if queued && !need.met {
            needs
                .entry(need.unit)
                .or_default()
                .push(need.on.to_string());
        }
    }
    let mut kept_for = tracker.kept_for_their_sessions()?;
    let waiting = tracker
        .waits(now)?
        .into_iter()
        .map(|waiting| {
            let owner = waiting.only_the_operator_moves();
            let mut others = BTreeMap::new();
            let mut on = Vec::new();
            let mut yours = WaitDetails {
                since: waiting.since,
                on: Vec::new(),
            };
            let named = waiting.waits_on_others();
            for thing in waiting.things.iter().filter(|thing| !thing.stands.ended()) {
                let description = if owner.is_some() || named {
                    thing.for_the_operator()
                } else {
                    thing.to_string()
                };
                on.push(description.clone());
                if named
                    && let tracker::Stands::WaitsFor {
                        you: false,
                        people,
                        requested_since,
                        since,
                        ..
                    } = &thing.stands
                {
                    for name in people {
                        let start = requested_since
                            .get(name)
                            .copied()
                            .unwrap_or(*since)
                            .max(waiting.since);
                        let details = others.entry(name.clone()).or_insert_with(|| WaitDetails {
                            since: start,
                            on: Vec::new(),
                        });
                        details.since = details.since.min(start);
                        details.on.push(description.clone());
                    }
                } else {
                    if let tracker::Stands::WaitsFor {
                        since, you: true, ..
                    } = thing.stands
                    {
                        yours.since = yours.since.max(since);
                    }
                    yours.on.push(description);
                }
            }
            Ok(WaitingLine {
                unit: waiting.unit,
                issue_people: tracker::issue_people_at(
                    store.sql()?,
                    waiting.unit,
                    Some(waiting.attempt),
                )?,
                title: title(waiting.unit),
                since: waiting.since,
                ready: waiting.over,
                only_the_owner_moves: owner.is_some(),
                people: waiting.people(),
                others,
                yours,
                unconfirmed: !waiting.over
                    && waiting
                        .things
                        .iter()
                        .any(tracker::Standing::unconfirmed_pull_request),
                labels: all
                    .iter()
                    .find(|unit| unit.id == waiting.unit)
                    .map(|unit| unit.labels.clone())
                    .unwrap_or_default(),
                kept_for_session: kept_for.remove(&waiting.unit),
                on,
            })
        })
        .collect::<anyhow::Result<_>>()?;
    let mut room = Vec::new();
    let mut builds = Vec::new();
    let mut paused = Vec::new();
    for wait in tracker::open_lane_waits(store.sql()?)? {
        match (wait.waits_on, wait.unit, wait.attempt, wait.until) {
            (WaitsOn::Room, Some(unit), Some(attempt), _) => room.push(RoomLine {
                lane: wait.holder,
                unit,
                issue_people: tracker::issue_people_at(store.sql()?, unit, Some(attempt))?,
                title: title(unit),
                attempt,
                memory: wait.memory,
                slots: wait.slots,
                why: wait.why,
                since: wait.started_at,
            }),
            (WaitsOn::Build, Some(unit), Some(attempt), _) => builds.push(BuildLine {
                lane: wait.holder,
                unit,
                issue_people: tracker::issue_people_at(store.sql()?, unit, Some(attempt))?,
                title: title(unit),
                attempt,
                why: wait.why,
                since: wait.started_at,
            }),
            (WaitsOn::Usage, _, _, Some(until)) => {
                let held = all.iter().find(|unit| {
                    machines::unit::is_held(unit.state)
                        && unit.holder.as_deref() == Some(wait.holder.as_str())
                });
                paused.push(PausedLane {
                    lane: wait.holder,
                    provider: lane::Plan::named_in(&wait.why).map(|(plan, _)| plan),
                    unit: held.map(|unit| unit.id),
                    issue_people: held_issue_people(store, held)?,
                    title: held.map(|unit| unit.title.clone()),
                    until,
                    why: wait.why,
                    since: wait.started_at,
                });
            }
            _ => {}
        }
    }
    let usage = ProviderLine::of(&paused);
    let issues = crate::issue_needs::issue_waits(store.state_dir())?;
    Ok(Waits {
        issue_waits: crate::issue_needs::with_what_each_waits_on(store.state_dir(), &issues)?,
        issues,
        needs: needs
            .into_iter()
            .map(|(unit, on)| {
                Ok(NeedsLine {
                    unit,
                    issue_people: tracker::issue_people_at(store.sql()?, unit, None)?,
                    title: title(unit),
                    on,
                })
            })
            .collect::<anyhow::Result<_>>()?,
        waiting,
        questions_for_others: Vec::new(),
        usage,
        room,
        builds,
        folders: Vec::new(),
        keys: Vec::new(),
        paused,
    })
}

pub fn keys_written(
    store: &mut Store,
    os: &dyn Os,
    state_dir: &std::path::Path,
    now: Timestamp,
) -> anyhow::Result<Vec<KeyLine>> {
    keys_written_as_read_by(&os::read_flock_holders, store, os, state_dir, now)
}

fn keys_written_as_read_by(
    read: &dyn Fn(&std::path::Path) -> std::io::Result<os::FlockHolders>,
    store: &mut Store,
    os: &dyn Os,
    state_dir: &std::path::Path,
    now: Timestamp,
) -> anyhow::Result<Vec<KeyLine>> {
    let entries = cache::Entries::of(state_dir);
    let mut lines = Vec::new();
    for row in cache::entries_in(store.sql()?, Some(machines::entry::State::Building))? {
        let since = cache::last_claimed_at(store.sql()?, &row.key)?;
        let recorded = match &row.builder {
            Some(cache::Builder::Process(writer)) => Some(writer.pid),
            _ => None,
        };
        let writing = flock_holders(read, &entries.writing_lock(&row.key), &row.key)
            .map(|holders| holders.with_recorded_holder(recorded));
        let polling = flock_holders(read, &entries.waiting_lock(&row.key), &row.key);
        let cannot_tell = match (&writing, &polling) {
            (Err(why), _) if recorded.is_some() => Some(format!(
                "whether that process still writes it, or who waits on it: {why}"
            )),
            (Err(why), _) | (_, Err(why)) => Some(format!("who waits on it: {why}")),
            (Ok(_), Ok(_)) => None,
        };
        let mut waiting_pids = writing
            .as_ref()
            .map(|holders| holders.waiting.clone())
            .unwrap_or_default();
        let polling = polling.unwrap_or_default();
        for pid in polling
            .holding
            .into_iter()
            .chain(polling.holding_or_waiting)
        {
            if !waiting_pids.contains(&pid) {
                waiting_pids.push(pid);
            }
        }
        let still_writes = |pid| {
            writing
                .as_ref()
                .map(|holders| holders.holding.contains(&pid))
        };
        let (by, job) = match &row.builder {
            Some(cache::Builder::Process(writer)) if still_writes(writer.pid).is_err() => {
                let job = job_of_process(store, os, writer.pid)?;
                let by = match job {
                    Some(job) => format!("process {} in job {job}", writer.pid),
                    None => format!("process {}", writer.pid),
                };
                (by, job)
            }
            Some(cache::Builder::Process(writer)) if still_writes(writer.pid) == Ok(true) => {
                let job = job_of_process(store, os, writer.pid)?;
                let by = match job {
                    Some(job) => format!("process {} in job {job}", writer.pid),
                    None => format!("process {}, outside any job wf started", writer.pid),
                };
                (by, job)
            }
            Some(cache::Builder::Process(writer)) => (
                format!(
                    "process {}, which ended without committing: the next writer of the key takes it over",
                    writer.pid
                ),
                None,
            ),
            Some(cache::Builder::Step(step)) => {
                match lane::step_writing(store, os, state_dir, &row.key, *step, now)? {
                    Some(by) => (by.to_string(), by.job().map(|job| job.0)),
                    None => (
                        format!(
                            "step {step}, which has ended: the next lane to want the key takes it over"
                        ),
                        None,
                    ),
                }
            }
            None => continue,
        };
        let mut waiting = Vec::new();
        for pid in waiting_pids {
            waiting.push(WaitingProcess {
                pid,
                job: job_of_process(store, os, pid)?,
            });
        }
        lines.push(KeyLine {
            name: row.recorded.map(|recorded| recorded.name),
            key: row.key,
            since,
            by,
            job,
            waiting,
            cannot_tell,
        });
    }
    Ok(lines)
}

fn flock_holders(
    read: &dyn Fn(&std::path::Path) -> std::io::Result<os::FlockHolders>,
    lock: &std::path::Path,
    key: &str,
) -> Result<os::FlockHolders, String> {
    read(lock).map_err(|error| {
        tracing::warn!(name: "status.locks_unread", key, lock = %lock.display(), why = %error, "status.locks_unread");
        error.to_string()
    })
}

fn job_of_process(store: &mut Store, os: &dyn Os, pid: u32) -> anyhow::Result<Option<i64>> {
    let Some(name) = os.job_of_process(pid) else {
        return Ok(None);
    };
    Ok(jobs::Jobs::new(store, os)
        .by_name(&name)?
        .map(|job| job.id.0))
}

pub fn status(
    store: &mut Store,
    os: &dyn Os,
    now: Timestamp,
    since: Option<Timestamp>,
    landers: &Landers<'_>,
    installed: Option<&os::Build>,
) -> anyhow::Result<Status> {
    let disk = part("disk", || jobs::DiskSpace::read(store, os));
    let run = Runs::new(store).open_run()?;
    let stranded_run = run
        .as_ref()
        .and_then(|run| StrandedRun::of(run, store::SCHEMA_VERSION));
    let mut waits = part("waits", || waits(store, now))?;
    let needs_the_owner = part("needs_the_owner", || {
        let no_lander = no_lander::no_landers(store, landers, run.as_ref())?;
        let went_wrong = planned::went_wrong(store)?;
        let needs = needs_the_owner(
            store,
            stranded_run,
            disk.needs_operator(),
            no_lander,
            &mut waits.questions_for_others,
        )?;
        anyhow::Ok(NeedsTheOwner {
            planned_commands: went_wrong,
            ..needs
        })
    })?;
    let planned_commands = planned::not_ended(store)?;
    let broken_branch = tracker::broken_branch(store.sql()?)?;
    let since = match (since, &run) {
        (Some(since), _) => Some(since),
        (None, Some(run)) => Some(run.started_at),
        (None, None) => tracker::last_run_start(store.sql()?)?,
    };
    let landed = part("landed", || {
        since
            .map(|since| -> anyhow::Result<LandedSince> {
                Ok(LandedSince {
                    since,
                    units: tracker::landed_since(store.sql()?, since)?
                        .into_iter()
                        .map(|landed| {
                            Ok(LandedLine {
                                issue_people: tracker::issue_people_at(
                                    store.sql()?,
                                    landed.unit,
                                    None,
                                )?,
                                landed,
                            })
                        })
                        .collect::<anyhow::Result<_>>()?,
                })
            })
            .transpose()
    })?;
    let mut counts: BTreeMap<String, u32> =
        State::iter().map(|state| (state.to_string(), 0)).collect();
    for unit in Tracker::new(store).list(None)? {
        *counts.entry(unit.state.to_string()).or_default() += 1;
    }
    let mut owner_sessions = Vec::new();
    for unit in Tracker::new(store).held()? {
        let Some(holder) = unit
            .holder
            .clone()
            .filter(|holder| lane::held_by_a_session(holder))
        else {
            continue;
        };
        let step = current_step(store, unit.id.0, unit.attempt)?;
        owner_sessions.push(OwnersLine {
            session: holder,
            unit: unit.id.0,
            issue_people: tracker::issue_people_at(store.sql()?, unit.id, Some(unit.attempt))?,
            title: unit.title.clone(),
            attempt: unit.attempt,
            since: step.as_ref().map(|step| step.since),
            step: step.map(|step| step.kind),
            held_until: unit.lease_until,
        });
    }
    let holds = run.as_ref().map_or_else(lane::ClaimHolds::default, |run| {
        lane::claim_holds(store.state_dir(), Some(run), now, &TimeZone::system())
    });
    let finishing = match run.as_ref().filter(|run| run.finishing(now).is_some()) {
        Some(run) => Some(part("finishing", || Runs::new(store).to_finish(run, now))?),
        None => None,
    };
    let running = match &run {
        Some(run) => part("members", || running(store, os, run, now, landers.scopes))?,
        None => Running::default(),
    };
    let on_another_build = run
        .as_ref()
        .and_then(|run| run.build.as_ref())
        .zip(installed)
        .filter(|(run, installed)| run.build != **installed)
        .map(|(run, installed)| OnAnotherBuild {
            installed: installed.clone(),
            run: run.build.clone(),
        });
    let titles = Tracker::new(store).list(None)?;
    let turns = tracker::BranchTurns::new(store)
        .on_branch(landers.branch)?
        .into_iter()
        .map(|turn| {
            Ok(TurnLine {
                lander: tracker::lander_holder(turn.lander.as_deref()),
                unit: turn.unit,
                issue_people: tracker::issue_people_at(store.sql()?, turn.unit, None)?,
                title: titles
                    .iter()
                    .find(|unit| unit.id == turn.unit)
                    .map(|unit| unit.title.clone())
                    .unwrap_or_default(),
                alone: turn.alone,
                holds: turn.may_go,
                since: turn.asked_at,
            })
        })
        .collect::<anyhow::Result<_>>()?;
    let queue = queue(store, now, &QueueSeen::default())?;
    let evidence = part("faults", || {
        faults::Evidence::read(
            store,
            os,
            now,
            landers,
            run.as_ref(),
            &needs_the_owner,
            &disk,
        )
    })?;
    waits.folders = part("folders", || folder_waits(store, os, now))?;
    let mut shown = Status {
        state_dir_warning: crate::state_location::warning(store.state_dir()),
        not_read: Vec::new(),
        not_written: Vec::new(),
        faults: Vec::new(),
        faults_not_judged: Vec::new(),
        faults_not_over: Vec::new(),
        evidence,
        private: None,
        wrong_in_wf_toml: Vec::new(),
        globs_of_no_file: Vec::new(),
        mcp_json: None,
        codex_config: None,
        opened_sessions: None,
        broken_guards: Vec::new(),
        unread_input: Vec::new(),
        on_another_build,
        branch_asks_for: None,
        way_back: crate::way_back::newest(store.state_dir())?,
        wf_behind: None,
        own_build_failed: None,
        github: None,
        github_outage: None,
        failed_looks: Vec::new(),
        landing_queue_full: None,
        needs_the_owner,
        disk,
        disk_usage: None,
        broken_branch,
        attended: match &run {
            Some(run) => tracker::attended(store.sql()?, run.id)?
                .map(|attended| AttendedLine::at(attended, now)),
            None => None,
        },
        landing_stalled: match &run {
            Some(run) => tracker::stalled_landing(store.sql()?, run.id)?,
            None => None,
        },
        failed_stack: tracker::last_failed_stack(store.sql()?)?,
        waits_for_company: lane::waits_for_company(store.state_dir(), now),
        waits_for_settling: lane::waits_for_settling(store.state_dir(), now),
        lingering: run.as_ref().map(|_| os.lingering()),
        sign_in_lost_at_reboot: None,
        claims_held: holds.by_up,
        held_by_hand: holds.by_hand,
        outside_hours: holds.by_hours,
        finishing,
        run,
        planned_commands,
        unit_scopes: landers
            .scopes
            .map(lane::Scopes::unit_scope_names)
            .unwrap_or_default(),
        lanes: running.lanes,
        goal_lanes: running.goal_lanes,
        lander: running.lander,
        scope_landers: running.scope_landers,
        stack_lander: running.stack_lander,
        no_stack_lander: false,
        outside_mine: Vec::new(),
        sessions: Vec::new(),
        may_sleep: Vec::new(),
        job_runner: None,
        branch: landers.branch.to_owned(),
        turns,
        owner_sessions,
        waits,
        landed,
        worth_caching: part("worth_caching", || worth_caching(store, os, now))?,
        counts,
        queue: Queue::default(),
    };
    shown.with_queue(queue);
    Ok(shown)
}

pub const REPEATS_WORTH_CACHING: usize = 3;
pub const LONG_RUN: SignedDuration = SignedDuration::from_mins(1);
pub const REPEATS_LOOKED_AT: SignedDuration = SignedDuration::from_hours(24);

#[derive(Debug, Serialize)]
pub struct RepeatedCommand {
    pub command: Vec<String>,
    pub dir: std::path::PathBuf,
    pub runs: usize,
    pub median: SignedDuration,
}

impl RepeatedCommand {
    fn line(&self) -> String {
        format!(
            "  `{}` in {} ran {} times in the last day, {} at the median",
            self.command.join(" "),
            self.dir.display(),
            self.runs,
            whole_minutes(self.median)
        )
    }
}

fn whole_minutes(ran: SignedDuration) -> String {
    match ran.as_mins() {
        1 => String::from("1 minute"),
        minutes => format!("{minutes} minutes"),
    }
}

fn worth_caching(
    store: &mut Store,
    os: &dyn Os,
    now: Timestamp,
) -> anyhow::Result<Vec<RepeatedCommand>> {
    let mut runs: BTreeMap<(Vec<String>, std::path::PathBuf), Vec<SignedDuration>> =
        BTreeMap::new();
    for job in jobs::Jobs::new(store, os).launched_since(now - REPEATS_LOOKED_AT)? {
        let Some(ran) = job.ran() else {
            continue;
        };
        let succeeded = job.ending.as_ref().is_some_and(jobs::Ending::succeeded);
        let a_lanes = job
            .spec
            .env_names
            .iter()
            .any(|name| name == lane::WF_ATTEMPT)
            || job
                .tag
                .as_deref()
                .is_some_and(|tag| lane::MemberTag::parse(tag).is_some());
        if !succeeded || a_lanes || job.spec.sandbox.is_some() {
            continue;
        }
        runs.entry((job.spec.command, job.spec.dir))
            .or_default()
            .push(ran);
    }
    Ok(runs
        .into_iter()
        .filter_map(|((command, dir), mut ran)| {
            ran.sort();
            let median = ran[ran.len() / 2];
            (ran.len() >= REPEATS_WORTH_CACHING && median >= LONG_RUN).then_some(RepeatedCommand {
                command,
                dir,
                runs: ran.len(),
                median,
            })
        })
        .collect())
}

#[derive(Default)]
struct Running {
    lanes: Vec<LaneLine>,
    goal_lanes: Vec<GoalLaneLine>,
    lander: Option<LaneLine>,
    scope_landers: Vec<LaneLine>,
    stack_lander: Option<LaneLine>,
}

fn running(
    store: &mut Store,
    os: &dyn Os,
    run: &Run,
    now: Timestamp,
    scopes: Option<&lane::Scopes>,
) -> anyhow::Result<Running> {
    let mut jobs = jobs::Jobs::new(store, os);
    let prefix = lane::MemberTag::of_run(run.id);
    let mut latest: BTreeMap<u32, jobs::Job> = BTreeMap::new();
    for job in jobs.list(None)? {
        if let Some(tag) = job.tag.as_deref().and_then(lane::MemberTag::parse)
            && job
                .tag
                .as_deref()
                .is_some_and(|tag| tag.starts_with(&prefix))
        {
            let job = if job.state.is_final() {
                job
            } else {
                jobs.observe(job.id, now)?
            };
            latest.insert(tag.seat, job);
        }
    }
    let claimed = Tracker::new(store).held()?;
    let mut lanes: Vec<u32> = (1..=run.lanes).collect();
    lanes.extend(
        latest
            .keys()
            .copied()
            .filter(|seat| *seat != tracker::LANDER_SEAT && *seat < tracker::GOAL_SEATS_FROM),
    );
    lanes.sort_unstable();
    lanes.dedup();
    let mut scopes_shown: Vec<String> = lane::unit_scopes_to_land(store, scopes)?;
    let alive = latest
        .iter()
        .filter(|(_, job)| !job.state.is_final())
        .map(|(seat, _)| *seat);
    let shown_seats: Vec<u32> = alive
        .chain(run.left_down.keys().copied())
        .filter(|seat| *seat >= tracker::SCOPE_SEATS_FROM)
        .collect();
    for seat in shown_seats {
        if let Member::ScopeLander { scope, .. } = Member::in_seat(store, seat)? {
            scopes_shown.push(scope);
        }
    }
    scopes_shown.sort_unstable();
    scopes_shown.dedup();
    let seats = tracker::ScopeSeats::new(store);
    let scope_landers: Vec<(String, Option<u32>)> = scopes_shown
        .iter()
        .map(|scope| -> anyhow::Result<(String, Option<u32>)> {
            Ok((tracker::lander_holder(Some(scope)), seats.seat_in(scope)?))
        })
        .collect::<anyhow::Result<_>>()?;
    let mut goals = Runs::new(store).goal_lanes(run.id)?;
    goals.retain(|goal| run.goal_lane(goal.seat).is_some());
    let mut line = |holder: String, seat: Option<u32>| -> anyhow::Result<LaneLine> {
        let job = seat.and_then(|seat| latest.get(&seat));
        let held = claimed
            .iter()
            .find(|unit| unit.holder.as_deref() == Some(holder.as_str()));
        let step = match held {
            Some(unit) => current_step(store, unit.id.0, unit.attempt)?,
            None => None,
        };
        let mut jobs = jobs::Jobs::new(store, os);
        let started = match &step {
            Some(step) => jobs.by_tag(&step.tag)?,
            None if seat == Some(tracker::STACK_LANDER_SEAT) => {
                jobs.tagged_from(&lane::stack_gate_tag(run.id))?.pop()
            }
            None => None,
        };
        let step_job = match started {
            Some(started) => StepJob::observed(&mut jobs, &started, now)?,
            None => None,
        };
        Ok(LaneLine {
            lane: holder,
            running: job.is_some_and(|job| !job.state.is_final()),
            job: job.map(|job| job.name.to_string()),
            unit: held.map(|unit| unit.id.0),
            issue_people: held_issue_people(store, held)?,
            attempt: held.map(|unit| unit.attempt),
            step_job,
            since: step.as_ref().map(|step| step.since),
            step: step.map(|step| step.kind),
            left_down: seat
                .and_then(|seat| run.left_down.get(&seat))
                .map(|down| down.why.clone()),
            next_try: seat.and_then(|seat| run.next_try(seat, now)),
            idle: None,
        })
    };
    let shows_the_stack_lander = run.stack_lander
        || latest
            .get(&tracker::STACK_LANDER_SEAT)
            .is_some_and(|job| !job.state.is_final());
    Ok(Running {
        stack_lander: shows_the_stack_lander
            .then(|| {
                line(
                    Member::StackLander.to_string(),
                    Some(tracker::STACK_LANDER_SEAT),
                )
            })
            .transpose()?,
        lanes: lanes
            .into_iter()
            .map(|lane| line(tracker::lane_holder(lane), Some(lane)))
            .collect::<anyhow::Result<Vec<_>>>()?,
        goal_lanes: goals
            .into_iter()
            .map(|goal| {
                let line = line(goal.holder.clone(), Some(goal.seat))?;
                Ok(GoalLaneLine { goal, line })
            })
            .collect::<anyhow::Result<Vec<_>>>()?,
        lander: Some(line(
            Member::Lander.to_string(),
            Some(tracker::LANDER_SEAT),
        )?),
        scope_landers: scope_landers
            .into_iter()
            .map(|(holder, seat)| line(holder, seat))
            .collect::<anyhow::Result<Vec<_>>>()?,
    })
}

struct CurrentStep {
    kind: String,
    since: Timestamp,
    tag: String,
}

fn current_step(store: &Store, unit: i64, attempt: u32) -> anyhow::Result<Option<CurrentStep>> {
    let found: Option<(String, i64, u32)> = store
        .sql()?
        .prepare(
            "SELECT kind, started_at, seq FROM effect WHERE unit = ?1 AND attempt = ?2 ORDER BY seq DESC LIMIT 1",
        )?
        .query_map([unit, i64::from(attempt)], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .next()
        .transpose()?;
    Ok(match found {
        Some((kind, at, seq)) => Some(CurrentStep {
            kind,
            since: Timestamp::from_millisecond(at)?,
            tag: lane::step_tag(UnitId(unit), attempt, seq),
        }),
        None => None,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct TieredItem {
    pub tier: Tier,
    #[serde(flatten)]
    pub item: NewsItem,
}

#[derive(Debug, Clone, Serialize)]
pub struct NewsShown {
    pub after: Cursor,
    pub cursor: Cursor,
    pub woke: bool,
    pub items: Vec<TieredItem>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub not_as_of: Vec<NotAsOf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
}

impl NewsShown {
    fn unread(after: Cursor, superseded_by: Option<String>) -> NewsShown {
        NewsShown {
            after,
            cursor: after,
            woke: false,
            items: Vec::new(),
            not_as_of: Vec::new(),
            superseded_by,
        }
    }
}

impl Render for NewsShown {
    fn human(&self) -> String {
        let mut text = String::new();
        for tier in [Tier::Wake, Tier::Summary] {
            for tiered in self.items.iter().filter(|tiered| tiered.tier == tier) {
                let item = &tiered.item;
                let mark = match tier {
                    Tier::Wake => "!",
                    Tier::Summary => " ",
                };
                text.push_str(&format!("{mark} {} {}", clock_time(item.at), item.kind));
                if let (Some(unit), Some(title)) = (item.unit, &item.title) {
                    text.push_str(&format!(" unit {unit} {title:?}"));
                }
                if let Some(incident) = item.incident {
                    text.push_str(&format!(" incident {incident}"));
                }
                text.push_str(&format!(": {}\n", item.says));
                for stuck in item.units.iter().flatten() {
                    let again = stuck
                        .stuck_again
                        .as_ref()
                        .map(|requeued| format!(" stuck again after {requeued}"))
                        .unwrap_or_default();
                    text.push_str(&format!(
                        "    unit {} {:?}{again}: {}\n",
                        stuck.unit, stuck.title, stuck.why
                    ));
                }
            }
        }
        if let Some(by) = &self.superseded_by {
            text.push_str(&format!(
                "{by} attends this run now, so this wait ended without reading the news\n"
            ));
        } else if self.items.is_empty() {
            text.push_str("no news\n");
        }
        for not in &self.not_as_of {
            text.push_str(&format!("not as of then: {not}\n"));
        }
        text.push_str(&format!("cursor: {}\n", self.cursor));
        text
    }
}

pub fn tier_of(tiers: &BTreeMap<NewsKind, Tier>, kind: NewsKind) -> Tier {
    tiers.get(&kind).copied().unwrap_or_else(|| kind.tier())
}

#[derive(Clone, Copy)]
pub struct NewsSettings<'a> {
    pub tiers: &'a BTreeMap<NewsKind, Tier>,
    pub posts_questions: bool,
}

impl NewsSettings<'_> {
    fn reader(self) -> tracker::NewsReader<'static> {
        tracker::NewsReader {
            usage_limit_ended: lane::USAGE_LIMIT_ENDED,
            posts_questions: self.posts_questions,
        }
    }
}

impl<'a> From<&'a BTreeMap<NewsKind, Tier>> for NewsSettings<'a> {
    fn from(tiers: &'a BTreeMap<NewsKind, Tier>) -> Self {
        Self {
            tiers,
            posts_questions: false,
        }
    }
}

pub fn read_news<'a>(
    store: &Store,
    after: Cursor,
    now: Timestamp,
    settings: impl Into<NewsSettings<'a>>,
) -> anyhow::Result<NewsShown> {
    let settings = settings.into();
    let news = settings.reader().read(store.sql()?, after, now)?;
    news.keep_told(store.sql()?)?;
    Ok(in_tiers(news, settings.tiers))
}

pub(crate) fn read_news_for_wakes(
    store: &Store,
    after: Cursor,
    now: Timestamp,
    settings: NewsSettings<'_>,
) -> anyhow::Result<NewsShown> {
    let news = settings.reader().read(store.sql()?, after, now)?;
    if tier_of(settings.tiers, NewsKind::WaitingOnPeople) == Tier::Wake {
        news.keep_told(store.sql()?)?;
    }
    Ok(in_tiers(news, settings.tiers))
}

pub fn cursor_since(store: &Store, since: Since, now: Timestamp) -> anyhow::Result<Cursor> {
    let from = since
        .at(now, &TimeZone::system())
        .map_err(anyhow::Error::msg)?;
    anyhow::ensure!(
        from <= now,
        "--since {from} is still to come: give a time that has passed, or --wait to block until something happens"
    );
    Ok(Cursor::before(store.sql()?, from)?)
}

pub fn read_news_up_to<'a>(
    store: &Store,
    after: Option<Cursor>,
    upto: Timestamp,
    now: Timestamp,
    settings: impl Into<NewsSettings<'a>>,
) -> anyhow::Result<NewsShown> {
    let settings = settings.into();
    let after = match (after, tracker::run_start_as_of(store.sql()?, upto)?) {
        (Some(after), _) => after,
        (None, Some(started_at)) => Cursor::before(store.sql()?, started_at)?,
        (None, None) => Cursor::START,
    };
    let news = settings.reader().up_to(store, after, upto, now)?;
    news.keep_told(store.sql()?)?;
    Ok(in_tiers(news, settings.tiers))
}

fn in_tiers(news: tracker::News, tiers: &BTreeMap<NewsKind, Tier>) -> NewsShown {
    let items: Vec<TieredItem> = news
        .items
        .into_iter()
        .map(|item| TieredItem {
            tier: tier_of(tiers, item.kind),
            item,
        })
        .collect();
    NewsShown {
        after: news.after,
        cursor: news.cursor,
        woke: items.iter().any(|item| item.tier == Tier::Wake),
        items,
        not_as_of: news.not_as_of,
        superseded_by: None,
    }
}

pub fn wait_for_news<'a>(
    store: &Store,
    after: Cursor,
    wait: SignedDuration,
    clock: &dyn Clock,
    settings: impl Into<NewsSettings<'a>>,
    between_looks: &dyn Fn(),
) -> anyhow::Result<NewsShown> {
    wait_until_news_or_superseded(
        store,
        None,
        after,
        wait,
        clock,
        settings.into(),
        between_looks,
    )
}

pub fn wait_for_news_as<'a>(
    store: &mut Store,
    name: &str,
    after: Cursor,
    wait: SignedDuration,
    clock: &dyn Clock,
    settings: impl Into<NewsSettings<'a>>,
    between_looks: &dyn Fn(),
) -> anyhow::Result<NewsShown> {
    let now = clock.now();
    let until = now.checked_add(wait)?;
    match tracker::Attendance::new(store).wait(name, until, now)? {
        OverseerWait::SupersededBy(by) => Ok(NewsShown::unread(after, Some(by))),
        OverseerWait::Recorded | OverseerWait::NoRunToAttend => wait_until_news_or_superseded(
            store,
            Some(name),
            after,
            wait,
            clock,
            settings.into(),
            between_looks,
        ),
    }
}

fn wait_until_news_or_superseded(
    store: &Store,
    overseer: Option<&str>,
    after: Cursor,
    wait: SignedDuration,
    clock: &dyn Clock,
    settings: NewsSettings<'_>,
    between_looks: &dyn Fn(),
) -> anyhow::Result<NewsShown> {
    let started = clock.now();
    let wakes = |kind| tier_of(settings.tiers, kind) == Tier::Wake;
    let mut previous = None;
    let mut next_timed = None;
    let mut cursor = after;
    loop {
        if let Some(name) = overseer
            && let Some(by) = tracker::superseded_by(store.sql()?, name)?
        {
            return Ok(NewsShown::unread(after, Some(by)));
        }
        let now = clock.now();
        let left = wait.saturating_sub(now.duration_since(started));
        let conn = store.sql()?;
        let (sources, changed) = tracker::NewsSources::poll(conn, previous.as_ref(), wakes)?;
        let posts_questions = settings.posts_questions;
        let looked = cursor.settled_by(now);
        if left <= SignedDuration::ZERO
            || changed
            || next_timed.is_some_and(|due| now >= due)
            || (wakes(NewsKind::AllWaitOnTheOperator)
                && looked
                    .newly_waiting_on_owner(conn, after, now, posts_questions)?
                    .is_some())
            || looked.has_a_person_to_tell_of(conn, after, now, posts_questions, wakes)?
        {
            let news = settings.reader().read(conn, after, now)?;
            let wakes_someone = news.items.iter().any(|item| wakes(item.kind));
            if wakes_someone || left <= SignedDuration::ZERO {
                news.keep_told(conn)?;
                return Ok(in_tiers(news, settings.tiers));
            }
            cursor = news.cursor;
            next_timed = cursor.next_timed_news(conn, wakes)?;
        }
        previous = Some(sources);
        clock.sleep(NEWS_POLL.min(left));
        if clock.is_called_off() {
            return Ok(NewsShown::unread(after, None));
        }
        between_looks();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Since {
    Exactly(Timestamp),
    On(DateTime),
    Ago(SignedDuration),
}

pub fn parse_since(text: &str) -> Result<Since, String> {
    parse_past(text, "show landings since")
}

pub fn parse_upto(text: &str) -> Result<Since, String> {
    parse_past(text, "read news up to")
}

pub fn parse_news_since(text: &str) -> Result<Since, String> {
    parse_past(text, "read news since")
}

pub fn parse_filed_since(text: &str) -> Result<Since, String> {
    parse_past(text, "list the issues filed since")
}

pub fn parse_ended_since(text: &str) -> Result<Since, String> {
    parse_past(text, "list the units that ended since")
}

fn parse_past(text: &str, to: &str) -> Result<Since, String> {
    if let Ok(instant) = Timestamp::from_str(text) {
        return Ok(Since::Exactly(instant));
    }
    if let Ok(on) = DateTime::from_str(text) {
        return Ok(Since::On(on));
    }
    match SignedDuration::from_str(text) {
        Ok(ago) if ago > SignedDuration::ZERO => Ok(Since::Ago(ago)),
        _ => Err(format!(
            "{text:?} is not a time to {to}: give a date and time such as 2026-12-10T07:30, or a length such as 8h"
        )),
    }
}

impl Since {
    pub fn at(self, now: Timestamp, zone: &TimeZone) -> Result<Timestamp, String> {
        let wrong = |error: jiff::Error| format!("cannot place the time given: {error}");
        match self {
            Since::Exactly(instant) => Ok(instant),
            Since::On(on) => Ok(on
                .to_zoned_datetime(zone.clone())
                .map_err(wrong)?
                .timestamp()),
            Since::Ago(ago) => now.checked_sub(ago).map_err(wrong),
        }
    }
}

pub fn parse_wait(text: &str) -> Result<SignedDuration, String> {
    match SignedDuration::from_str(text) {
        Ok(wait) if wait >= SignedDuration::ZERO => Ok(wait),
        _ => Err(format!(
            "{text:?} is not a time to wait: give a length such as 30m, or 0s to return at once"
        )),
    }
}

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use machines::unit::State;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use store::Store;
use tracker::{
    Exemption, HeldByLevel, IssuePeople, LabelFilter, ParkedIssue, QueuePlace, Tracker, UnitId,
};

use super::clock_time;
use super::held_back::{HeldIssue, in_short};
use crate::logging::log_path;
use crate::why::minute;

const NEXT_SHOWN: usize = 10;
const HELD_BACK: &str = "listed on GitHub, held back with no unit";
pub const HELD_SEEN_WITHIN: SignedDuration = SignedDuration::from_hours(1);
pub const CLAIMS_COUNTED_OVER: SignedDuration = SignedDuration::from_hours(6);
pub const RATE_SHOWN_AFTER: SignedDuration = SignedDuration::from_mins(30);
pub const LISTING_KEPT_FOR_STATUS: SignedDuration = lane::HELD_ELSEWHERE_RELOOK;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listed {
    pub repo: String,
    pub label: String,
    pub kind: String,
    pub listing: lane::Listing,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_by_others: Option<BTreeSet<u64>>,
}

impl Listed {
    pub fn passed_over(&self, number: u64) -> bool {
        self.approved_by_others
            .as_ref()
            .is_some_and(|others| others.contains(&number))
    }

    pub fn is_of(&self, queue: &lane::IssueQueue) -> bool {
        self.label == queue.label && self.kind == queue.kind
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldSeen {
    pub key: String,
    pub pull_request: Option<u64>,
    pub url: Option<String>,
    pub head: Option<String>,
    pub permission_unknown: Option<String>,
    pub why: Option<String>,
    pub by: String,
    pub at: Timestamp,
}

#[derive(Debug, Clone, Default)]
pub struct QueueSeen {
    pub lists_all_work: bool,
    pub listed: Vec<Listed>,
    pub unknown: Vec<String>,
    pub held: Vec<HeldSeen>,
    pub assigned_elsewhere: BTreeMap<String, HeldSeen>,
    pub issue_kinds: Vec<String>,
    pub from_earlier: bool,
    pub held_by_level: HeldByLevel,
}

impl QueueSeen {
    pub(crate) fn work_continues(
        &self,
        store: &Store,
        unit: &tracker::Unit,
    ) -> anyhow::Result<Option<String>> {
        let Some(key) = unit.key.as_deref() else {
            return Ok(None);
        };
        let Some(why) = self
            .assigned_elsewhere
            .get(key)
            .and_then(|held| held.why.as_ref())
        else {
            return Ok(None);
        };
        let continues = match unit.state {
            State::Claimed | State::Waiting | State::ReadyToLand | State::Landing => true,
            State::Queued => tracker::has_issue_claim(store.sql()?, unit.id)?,
            _ => false,
        };
        Ok(continues.then(|| format!("{key} is {why}. Work on unit {} continues.", unit.id)))
    }

    pub(super) fn check_assignments(&mut self, viewer: Option<&str>) {
        for listed in &self.listed {
            for issue in &listed.listing.issues {
                let Some(why) = issue.assigned_elsewhere(viewer) else {
                    continue;
                };
                let key = lane::issue_key(&listed.repo, issue.number);
                self.assigned_elsewhere.insert(
                    key.clone(),
                    HeldSeen {
                        key,
                        pull_request: None,
                        url: None,
                        head: None,
                        permission_unknown: None,
                        why: Some(why),
                        by: "status".to_owned(),
                        at: listed.listing.at,
                    },
                );
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
pub struct QueuedCounts {
    pub takeable: u32,
    pub waiting: u32,
    pub held_elsewhere: u32,
    pub stale: u32,
    pub under_their_level: u32,
    pub kept_for_sessions: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TakeableLine {
    pub unit: UnitId,
    #[serde(flatten)]
    pub issue_people: Option<IssuePeople>,
    pub title: String,
    #[serde(skip)]
    pub(super) labels: Vec<String>,
    #[serde(skip)]
    kind: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct InLine {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<String>,
    pub unit: Option<UnitId>,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct UnderLevelLine {
    pub unit: Option<UnitId>,
    #[serde(flatten)]
    pub issue_people: Option<IssuePeople>,
    pub key: Option<String>,
    pub title: String,
    pub why: String,
    #[serde(skip)]
    pub(super) labels: Vec<String>,
}

impl UnderLevelLine {
    fn of(unit: &tracker::Unit, why: &str, issue_people: Option<IssuePeople>) -> UnderLevelLine {
        UnderLevelLine {
            unit: Some(unit.id),
            issue_people,
            key: unit.key.clone(),
            title: unit.title.clone(),
            why: why.to_owned(),
            labels: unit.labels.clone(),
        }
    }

    fn line(&self, passed_over: &str) -> String {
        let who = match (self.unit, &self.key) {
            (Some(unit), _) => format!("unit {unit} {:?}", self.title),
            (None, Some(key)) => format!("{key} {:?}, no unit here", self.title),
            (None, None) => format!("{:?}", self.title),
        };
        format!("  {passed_over}: {who}: {}\n", self.why)
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HeldLine {
    pub key: String,
    pub unit: Option<UnitId>,
    #[serde(flatten)]
    pub issue_people: Option<IssuePeople>,
    pub title: String,
    pub pull_request: Option<u64>,
    pub url: Option<String>,
    pub head: Option<String>,
    pub why: Option<String>,
    pub by: String,
    pub seen_at: Timestamp,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct StaleLine {
    pub unit: UnitId,
    #[serde(flatten)]
    pub issue_people: Option<IssuePeople>,
    pub title: String,
    pub key: String,
    pub label: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub needed_by: Vec<UnitId>,
}

impl StaleLine {
    pub(super) fn why_kept(&self) -> Option<String> {
        let units: Vec<String> = self.needed_by.iter().map(UnitId::to_string).collect();
        let who = match units.as_slice() {
            [] => return None,
            [unit] => format!("unit {unit} needs it"),
            units => format!("units {} need it", units.join(", ")),
        };
        Some(format!("kept even if its issue is closed, because {who}"))
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct KeptLine {
    pub unit: UnitId,
    #[serde(flatten)]
    pub issue_people: Option<IssuePeople>,
    pub title: String,
    pub session: String,
}

impl KeptLine {
    pub(super) fn why(&self) -> String {
        crate::wish::kept_in_the_queue(self.unit, &self.session)
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct NewLine {
    pub key: String,
    pub title: String,
    #[serde(skip)]
    pub(super) label: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HeldBackLine {
    pub key: String,
    pub title: String,
    pub why: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parked: Option<ParkedIssue>,
    #[serde(skip)]
    pub(super) on: Vec<String>,
}

impl HeldBackLine {
    fn of_parked(parked: ParkedIssue, title: &str) -> HeldBackLine {
        HeldBackLine {
            key: parked.key.clone(),
            title: title.to_owned(),
            why: said_of_parked(&parked),
            parked: Some(parked),
            on: Vec::new(),
        }
    }
}

pub(crate) fn said_of_parked(parked: &ParkedIssue) -> String {
    let until = parked.until.map_or_else(
        || String::from("until `tracker unpark`"),
        |until| format!("until {}", minute(until)),
    );
    let why = match parked.why.trim() {
        "" => String::new(),
        why => format!(": {why}"),
    };
    format!(
        "parked on this machine by {} since {}, {until}{why}",
        tracker::actor_in_words(&parked.by),
        minute(parked.at)
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HeldByFactory {
    pub(super) key: String,
    pub(super) title: String,
    pub(super) labels: Vec<String>,
    pub(super) why: String,
    pub(super) since: Timestamp,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ListedLine {
    pub age_seconds: i64,
    pub repo: String,
    pub label: String,
    pub at: Timestamp,
    pub open: usize,
    pub complete: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LaneClaims {
    pub(super) claims: u32,
    pub(super) over: SignedDuration,
}

impl LaneClaims {
    pub(super) fn in_run(
        store: &Store,
        run: &tracker::Run,
        now: Timestamp,
    ) -> anyhow::Result<LaneClaims> {
        let since = run.started_at.max(now - CLAIMS_COUNTED_OVER);
        Ok(LaneClaims {
            claims: tracker::lane_claims_since(store.sql()?, since)?,
            over: now.duration_since(since),
        })
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
pub struct RunsDry {
    pub takeable: usize,
    pub claimed_an_hour: f64,
    pub at: Option<Timestamp>,
    #[serde(skip)]
    at_the_rate_so_far: Option<Timestamp>,
}

impl RunsDry {
    pub(super) fn at_the_rate_of(lanes: LaneClaims, takeable: usize, now: Timestamp) -> RunsDry {
        let hours = lanes.over.as_secs_f64() / 3600.0;
        let claimed_an_hour = if hours > 0.0 {
            f64::from(lanes.claims) / hours
        } else {
            0.0
        };
        let lasts = SignedDuration::try_from_secs_f64(takeable as f64 / claimed_an_hour * 3600.0);
        let at_the_rate_so_far = lasts
            .ok()
            .filter(|_| claimed_an_hour > 0.0)
            .and_then(|lasts| now.checked_add(lasts).ok());
        RunsDry {
            takeable,
            claimed_an_hour,
            at: at_the_rate_so_far.filter(|_| lanes.over >= RATE_SHOWN_AFTER),
            at_the_rate_so_far,
        }
    }

    pub(super) fn before(&self, stop: Timestamp) -> bool {
        self.takeable == 0 || self.at_the_rate_so_far.is_some_and(|at| at < stop)
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct NextIssue {
    pub number: u64,
    pub unit: Option<UnitId>,
    #[serde(flatten)]
    pub issue_people: Option<IssuePeople>,
    pub priority: i64,
    pub title: String,
    #[serde(skip)]
    pub(super) labels: Vec<String>,
    #[serde(skip)]
    pub(super) place: QueuePlace,
}

impl NextIssue {
    fn line(&self) -> String {
        let number = format!("#{}", self.number);
        let title = self
            .title
            .strip_prefix(&format!("{number} "))
            .unwrap_or(&self.title);
        match (self.unit, self.priority) {
            (None, 0) => format!("{number} {title:?}"),
            (None, priority) => format!("{number} {title:?} (priority {priority})"),
            (Some(unit), 0) => format!("{number} {title:?} (unit {unit})"),
            (Some(unit), priority) => {
                format!("{number} {title:?} (unit {unit}, priority {priority})")
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct IssuesInOrder {
    pub repo: String,
    pub label: String,
    pub issues: Vec<NextIssue>,
}

impl IssuesInOrder {
    fn lines(&self) -> String {
        let mut lines = format!(
            "  lanes take {} issues labelled {} in this order:\n",
            self.repo, self.label
        );
        for issue in self.issues.iter().take(NEXT_SHOWN) {
            lines.push_str(&format!("    {}\n", issue.line()));
        }
        if self.issues.len() > NEXT_SHOWN {
            lines.push_str(&format!("    {} more\n", self.issues.len() - NEXT_SHOWN));
        }
        lines
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ExemptLine {
    #[serde(flatten)]
    pub exemption: Exemption,
    pub not_listed: bool,
}

impl ExemptLine {
    fn of(exemption: Exemption, seen: &QueueSeen) -> ExemptLine {
        let mut line = ExemptLine {
            exemption,
            not_listed: false,
        };
        let Some(at) = lane::issue_of_key(&line.exemption.key) else {
            return line;
        };
        let of_its_repo = || seen.listed.iter().filter(|listed| listed.repo == at.repo);
        let issue = of_its_repo()
            .flat_map(|listed| &listed.listing.issues)
            .find(|issue| issue.number == at.number);
        line.not_listed = issue.is_none()
            && of_its_repo().next().is_some()
            && of_its_repo()
                .all(|listed| listed.listing.complete && listed.listing.at > line.exemption.at);
        if line.exemption.title.is_none() {
            line.exemption.title = issue.map(|issue| issue.title.clone());
        }
        line
    }

    pub(super) fn said(&self) -> String {
        let not_listed = if self.not_listed {
            ". GitHub no longer lists it for the lanes: `tracker unexempt` clears this"
        } else {
            ""
        };
        format!(
            "by {} since {}: {}{not_listed}",
            tracker::actor_in_words(&self.exemption.by),
            self.exemption
                .at
                .to_zoned_datetime(TimeZone::system())
                .strftime("%Y-%m-%d %H:%M"),
            self.exemption.why
        )
    }

    fn line(&self) -> String {
        let Exemption {
            key, unit, title, ..
        } = &self.exemption;
        let who = match (unit, title) {
            (Some(unit), Some(title)) => format!("unit {unit} {title:?}"),
            (_, Some(title)) => format!("{key} {title:?}"),
            (_, None) => key.clone(),
        };
        format!("  {who}, {}\n", self.said())
    }
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Queue {
    pub queued: QueuedCounts,
    #[serde(
        skip_serializing_if = "BTreeMap::is_empty",
        serialize_with = "only_count"
    )]
    pub(super) approved_by_others: BTreeMap<String, Option<UnitId>>,
    pub takeable: Vec<TakeableLine>,
    pub next: Vec<IssuesInOrder>,
    pub waiting: Vec<UnitId>,
    #[serde(skip)]
    pub(super) waiting_labels: BTreeMap<UnitId, Vec<String>>,
    pub held_elsewhere: Vec<HeldLine>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub work_continues: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub under_their_level: Vec<UnderLevelLine>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub to_land_under_their_level: Vec<UnderLevelLine>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub kept_for_sessions: Vec<KeptLine>,
    pub stale: Vec<StaleLine>,
    pub new: Vec<NewLine>,
    pub held_back: Vec<HeldBackLine>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub exempt: Vec<ExemptLine>,
    pub listed: Vec<ListedLine>,
    pub unknown: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runs_dry: Option<RunsDry>,
    #[serde(skip)]
    pub(super) held_by_factory: Vec<HeldByFactory>,
    #[serde(skip)]
    pub(super) factory_holds_since: Option<Timestamp>,
    #[serde(skip)]
    pub(super) lists_all_work: bool,
    #[serde(skip)]
    pub(super) from_earlier: bool,
    #[serde(skip)]
    pub(super) not_all_read: bool,
}

fn only_count<S: serde::Serializer>(
    issues: &BTreeMap<String, Option<UnitId>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    issues.len().serialize(serializer)
}

fn counted(count: usize, one: &str, many: &str) -> String {
    match count {
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Takeable {
    units: usize,
    issues: usize,
}

impl Takeable {
    pub(super) fn total(self) -> usize {
        self.units + self.issues
    }
}

impl Queue {
    pub(super) fn order_only(&mut self, labels: &LabelFilter) {
        for next in &mut self.next {
            next.issues.retain(|issue| labels.takes(&issue.labels));
        }
        self.next.retain(|next| !next.issues.is_empty());
    }

    pub fn issues_ahead_of(
        &self,
        at: &lane::IssueRef,
        label: &str,
        taken: impl Fn(&[String]) -> bool,
    ) -> Option<Vec<InLine>> {
        let line = self
            .next
            .iter()
            .find(|next| next.repo == at.repo && next.label == label)?;
        let place = line
            .issues
            .iter()
            .position(|issue| issue.number == at.number)?;
        Some(
            line.issues[..place]
                .iter()
                .filter(|issue| taken(&issue.labels))
                .map(|issue| InLine {
                    issue: Some(format!("{}#{}", line.repo, issue.number)),
                    unit: issue.unit,
                    title: issue.title.clone(),
                })
                .collect(),
        )
    }

    pub fn units_ahead_of(
        &self,
        unit: UnitId,
        taken: impl Fn(&str, &[String]) -> bool,
    ) -> Option<Vec<InLine>> {
        let place = self.takeable.iter().position(|line| line.unit == unit)?;
        Some(
            self.takeable[..place]
                .iter()
                .filter(|line| taken(&line.kind, &line.labels))
                .map(|line| InLine {
                    issue: None,
                    unit: Some(line.unit),
                    title: line.title.clone(),
                })
                .collect(),
        )
    }

    pub(super) fn under(&self, labels: &LabelFilter) -> Takeable {
        Takeable {
            units: self
                .takeable
                .iter()
                .filter(|unit| labels.takes(&unit.labels))
                .count(),
            issues: self
                .new
                .iter()
                .filter(|issue| labels.takes(std::slice::from_ref(&issue.label)))
                .count(),
        }
    }

    pub(super) fn passed_over_under(&self, labels: &LabelFilter) -> usize {
        self.under_their_level
            .iter()
            .filter(|passed_over| labels.takes(&passed_over.labels))
            .count()
    }

    pub(super) fn others_line(&self) -> Option<String> {
        let count = self.approved_by_others.len();
        (count > 0).then(|| {
            counted(
                count,
                "issue approved by others",
                "issues approved by others",
            )
        })
    }

    pub fn idle_because(&self, labels: &LabelFilter) -> String {
        let Takeable { units, issues } = self.under(labels);
        let held_issues = self
            .held_elsewhere
            .iter()
            .filter(|held| held.unit.is_none())
            .count();
        if units + issues > 0 {
            let mut take = Vec::new();
            if units > 0 {
                take.push(counted(
                    units,
                    "queued unit is takeable",
                    "queued units are takeable",
                ));
            }
            if issues > 0 {
                take.push(counted(
                    issues,
                    "listed issue has no unit yet",
                    "listed issues have no unit yet",
                ));
            }
            return format!(
                "{}: a lane takes one at its next look unless a wait below holds it",
                take.join(" and ")
            );
        }
        let mut parts = Vec::new();
        for (count, one, many) in [
            (self.takeable.len(), "queued unit", "queued units"),
            (self.new.len(), "listed issue", "listed issues"),
        ] {
            if count > 0 {
                parts.push(format!(
                    "{} under labels this run does not take ({labels})",
                    counted(count, one, many)
                ));
            }
        }
        parts.extend(self.others_line());
        let held = self.queued.held_elsewhere as usize + held_issues;
        if held > 0 {
            parts.push(format!("{held} held elsewhere"));
        }
        if !self.under_their_level.is_empty() {
            parts.push(format!(
                "{} passed over for their pause level",
                self.under_their_level.len()
            ));
        }
        if self.queued.waiting > 0 {
            parts.push(format!("{} waiting on prerequisites", self.queued.waiting));
        }
        if self.queued.kept_for_sessions > 0 {
            parts.push(format!(
                "{} kept for the session that asked",
                self.queued.kept_for_sessions
            ));
        }
        if !self.held_back.is_empty() {
            parts.push(counted(
                self.held_back.len(),
                "listed issue held back",
                "listed issues held back",
            ));
        }
        if self.queued.stale > 0 {
            parts.push(format!("{} stale", self.queued.stale));
        }
        let mut why = if parts.is_empty() {
            String::from("nothing to take: no queued unit and no listed issue")
        } else {
            format!("nothing to take: {}", parts.join(", "))
        };
        if !self.unknown.is_empty() {
            why.push_str(
                " (GitHub's list was not read, so stale units count as takeable or waiting)",
            );
        }
        why
    }

    pub fn human(&self, text: &mut String) {
        self.units_and_issues(text);
        for listed in &self.listed {
            text.push_str(&format!(
                "GitHub last confirmed the {} listing for {} {:#} ago\n",
                listed.label,
                listed.repo,
                SignedDuration::from_secs(listed.age_seconds)
            ));
        }
        for notice in &self.work_continues {
            text.push_str(&format!("  {notice}\n"));
        }
        if let Some(line) = self.others_line() {
            text.push_str(&format!("{line}\n"));
        }
        for held in &self.to_land_under_their_level {
            text.push_str(&held.line("waits to land, passed over for its pause level"));
        }
        if !self.exempt.is_empty() {
            text.push_str("exempt from the factory's hold:\n");
        }
        for line in &self.exempt {
            text.push_str(&line.line());
        }
    }

    fn units_and_issues(&self, text: &mut String) {
        let queued = self.queued;
        let total = queued.takeable
            + queued.waiting
            + queued.held_elsewhere
            + queued.stale
            + queued.under_their_level
            + queued.kept_for_sessions;
        if total == 0
            && self.held_elsewhere.is_empty()
            && self.under_their_level.is_empty()
            && self.new.is_empty()
            && self.held_back.is_empty()
        {
            for unknown in &self.unknown {
                text.push_str(&format!(
                    "cannot tell which queued units are stale: {unknown}\n"
                ));
            }
            return;
        }
        let under_their_level = match queued.under_their_level {
            0 => String::new(),
            units => format!(", {units} passed over for their pause level"),
        };
        let kept_for_sessions = match queued.kept_for_sessions {
            0 => String::new(),
            units => format!(", {units} kept for the session that asked"),
        };
        text.push_str(&format!(
            "queued: {}: {} takeable now, {} waiting on prerequisites, {} held elsewhere, {} stale{under_their_level}{kept_for_sessions}\n",
            counted(total as usize, "unit", "units"),
            queued.takeable,
            queued.waiting,
            queued.held_elsewhere,
            queued.stale
        ));
        for next in &self.next {
            text.push_str(&next.lines());
        }
        for passed_over in &self.under_their_level {
            text.push_str(&passed_over.line("passed over for its pause level"));
        }
        for held in &self.held_elsewhere {
            let who = match &held.unit {
                Some(unit) => format!("unit {unit} {:?}", held.title),
                None => format!("{} {:?}, no unit here", held.key, held.title),
            };
            let by = match (held.pull_request, &held.head, &held.why) {
                (Some(number), Some(head), _) => {
                    format!("pull request #{number} from {head} closes it")
                }
                (Some(number), None, _) => format!("pull request #{number} closes it"),
                (None, _, Some(why)) => why.clone(),
                (None, _, None) => String::from("its branch is held"),
            };
            text.push_str(&format!(
                "  held elsewhere: {who}: {by} (seen by {} at {})\n",
                held.by,
                clock_time(held.seen_at)
            ));
        }
        for kept in &self.kept_for_sessions {
            text.push_str(&format!(
                "  unit {} {:?} is {}\n",
                kept.unit,
                kept.title,
                kept.why()
            ));
        }
        if !self.stale.is_empty() {
            let listed: Vec<String> = self
                .listed
                .iter()
                .map(|listed| {
                    format!(
                        "{} labelled {} at {}",
                        listed.repo,
                        listed.label,
                        clock_time(listed.at)
                    )
                })
                .collect();
            text.push_str(&format!(
                "  stale, closed or no longer labelled as GitHub listed {}: no lane takes them; `tracker park ID` sets one aside, `tracker drop ID` ends it\n",
                listed.join(", ")
            ));
            for stale in &self.stale {
                let kept = stale.why_kept().map(|why| format!(", {why}"));
                text.push_str(&format!(
                    "    unit {} {:?} ({}){}\n",
                    stale.unit,
                    stale.title,
                    stale.key,
                    kept.unwrap_or_default()
                ));
            }
        }
        if !self.new.is_empty() {
            text.push_str(&format!(
                "  listed on GitHub with no unit yet: {}, each in queue.new of `status --json`\n",
                counted(self.new.len(), "issue", "issues")
            ));
        }
        for parked in self.held_back.iter().filter(|held| held.parked.is_some()) {
            text.push_str(&format!(
                "  {HELD_BACK}: {} {:?} is {}\n",
                parked.key, parked.title, parked.why
            ));
        }
        let held_back: Vec<HeldIssue<'_>> = self
            .held_back
            .iter()
            .filter(|held| held.parked.is_none())
            .map(|held| HeldIssue {
                line: format!(
                    "{HELD_BACK}: {} {:?} waits on {}",
                    held.key, held.title, held.why
                ),
                on: &held.on,
            })
            .collect();
        text.push_str(&in_short(&held_back, HELD_BACK, "queue.held_back"));
        for unknown in &self.unknown {
            text.push_str(&format!(
                "  cannot tell which queued units are stale: {unknown}\n"
            ));
        }
    }
}

pub fn queue(store: &mut Store, now: Timestamp, seen: &QueueSeen) -> anyhow::Result<Queue> {
    let issue_waits = crate::issue_needs::issue_waits(store.state_dir())?;
    let held_back = crate::issue_needs::held_back(&issue_waits);
    let waits_on: BTreeMap<String, Vec<String>> =
        crate::issue_needs::with_what_each_waits_on(store.state_dir(), &issue_waits)?
            .into_iter()
            .filter_map(|wait| Some((wait.key()?, wait.on)))
            .collect();
    let factory_holds = crate::issue_needs::factory_holds(store.state_dir())?;
    let held_by_factory = |key: &str, title: &str, labels: &[String]| {
        let (hold, why) = factory_holds
            .iter()
            .find_map(|hold| Some((hold, hold.issues.get(key)?)))?;
        Some(HeldByFactory {
            key: key.to_owned(),
            title: title.to_owned(),
            labels: labels.to_vec(),
            why: why.clone(),
            since: hold.since,
        })
    };
    let all = lane::in_lane_order(Tracker::new(store).list(None)?, &seen.issue_kinds);
    let mut people = BTreeMap::new();
    let mut work_continues = Vec::new();
    let mut continuing = BTreeSet::new();
    for unit in &all {
        if let Some(key) = &unit.key
            && let Some(notice) = seen.work_continues(store, unit)?
        {
            work_continues.push(notice);
            continuing.insert(key);
        }
        if matches!(unit.state, State::Queued | State::ReadyToLand)
            && unit.attempt > 0
            && let Some(found) =
                tracker::issue_people_at(store.sql()?, unit.id, Some(unit.attempt))?
        {
            people.insert(unit.id, found);
        }
    }
    let tracker = Tracker::new(store);
    let unmet: BTreeSet<UnitId> = tracker
        .all_needs(now)?
        .into_iter()
        .filter(|need| !need.met)
        .map(|need| need.unit)
        .collect();
    let mut kept_for = tracker.kept_for_their_sessions()?;
    let held: BTreeMap<&str, &HeldSeen> = seen
        .held
        .iter()
        .chain(
            seen.assigned_elsewhere
                .values()
                .filter(|held| !continuing.contains(&held.key)),
        )
        .map(|held| (held.key.as_str(), held))
        .collect();
    let listing_of = |unit: &tracker::Unit| {
        let at = lane::issue_of_key(unit.key.as_deref()?)?;
        let listed = seen.listed.iter().find(|listed| {
            listed.repo == at.repo
                && listed.kind == unit.kind
                && unit.labels.contains(&listed.label)
        })?;
        Some((at, listed))
    };
    let held_line = |held: &HeldSeen, unit: Option<UnitId>, title: &str| HeldLine {
        key: held.key.clone(),
        unit,
        issue_people: unit.and_then(|id| people.get(&id).cloned()),
        title: title.to_owned(),
        pull_request: held.pull_request,
        url: held.url.clone(),
        head: held.head.clone(),
        why: held.why.clone(),
        by: held.by.clone(),
        seen_at: held.at,
    };
    let mut others = BTreeSet::new();
    for listed in &seen.listed {
        if let Some(numbers) = &listed.approved_by_others {
            others.extend(numbers.iter().map(|n| lane::issue_key(&listed.repo, *n)));
        }
    }
    if !others.is_empty() {
        for listed in &seen.listed {
            for issue in &listed.listing.issues {
                if !listed.passed_over(issue.number) {
                    others.remove(&lane::issue_key(&listed.repo, issue.number));
                }
            }
        }
    }
    let mut takeable_issues = Vec::new();
    let mut shown = Queue {
        work_continues,
        factory_holds_since: factory_holds.iter().map(|hold| hold.since).min(),
        to_land_under_their_level: all
            .iter()
            .filter(|unit| unit.state == State::ReadyToLand)
            .filter_map(|unit| {
                let why = seen.held_by_level.why(Some(unit.id), &unit.kind)?;
                Some(UnderLevelLine::of(unit, why, people.get(&unit.id).cloned()))
            })
            .collect(),
        ..Queue::default()
    };
    for unit in all.iter().filter(|unit| unit.state == State::Queued) {
        let key = unit.key.as_deref();
        if let Some(key) = key.filter(|key| others.contains(*key)) {
            shown
                .approved_by_others
                .insert(key.to_owned(), Some(unit.id));
            continue;
        }
        let is_listed = listing_of(unit).is_some_and(|(at, listed)| {
            let mut issues = listed.listing.issues.iter();
            issues.any(|issue| issue.number == at.number)
        });
        if let Some(session) = kept_for.remove(&unit.id).filter(|_| !is_listed) {
            shown.queued.kept_for_sessions += 1;
            shown.kept_for_sessions.push(KeptLine {
                unit: unit.id,
                issue_people: people.get(&unit.id).cloned(),
                title: unit.title.clone(),
                session,
            });
        } else if let Some((at, listed)) = listing_of(unit)
            && listed.listing.complete
            && unit.created_at < listed.listing.at
            && !is_listed
        {
            let imported = crate::issue_needs::imported_waits_on(&all, unit.id);
            shown.queued.stale += 1;
            shown.stale.push(StaleLine {
                unit: unit.id,
                issue_people: people.get(&unit.id).cloned(),
                title: unit.title.clone(),
                key: at.key(),
                label: listed.label.clone(),
                needed_by: tracker
                    .needed_by(unit.id)?
                    .difference(&imported)
                    .copied()
                    .collect(),
            });
        } else if let Some(held) = key.and_then(|key| held.get(key)) {
            shown.queued.held_elsewhere += 1;
            shown
                .held_elsewhere
                .push(held_line(held, Some(unit.id), &unit.title));
        } else if unmet.contains(&unit.id) || key.is_some_and(|key| held_back.contains_key(key)) {
            shown.queued.waiting += 1;
            shown.waiting.push(unit.id);
            shown.waiting_labels.insert(unit.id, unit.labels.clone());
            if !unmet.contains(&unit.id) {
                shown
                    .held_by_factory
                    .extend(key.and_then(|key| held_by_factory(key, &unit.title, &unit.labels)));
            }
        } else if let Some(why) = seen.held_by_level.why(Some(unit.id), &unit.kind) {
            shown.queued.under_their_level += 1;
            shown.under_their_level.push(UnderLevelLine::of(
                unit,
                why,
                people.get(&unit.id).cloned(),
            ));
        } else {
            takeable_issues.extend(key.and_then(lane::issue_of_key).map(|at| (at, unit)));
            shown.queued.takeable += 1;
            shown.takeable.push(TakeableLine {
                unit: unit.id,
                issue_people: people.get(&unit.id).cloned(),
                title: unit.title.clone(),
                labels: unit.labels.clone(),
                kind: unit.kind.clone(),
            });
        }
    }
    let keys: BTreeSet<&str> = all
        .iter()
        .filter(|unit| unit.state != State::Dropped)
        .filter_map(|unit| unit.key.as_deref())
        .collect();
    let kept_priorities: BTreeMap<String, i64> = tracker
        .kept_priorities()?
        .into_iter()
        .map(|kept| (kept.key, kept.priority))
        .collect();
    let parked: BTreeMap<String, ParkedIssue> = tracker
        .parked_issues(now)?
        .into_iter()
        .map(|parked| (parked.key.clone(), parked))
        .collect();
    for listed in &seen.listed {
        shown.listed.push(ListedLine {
            repo: listed.repo.clone(),
            label: listed.label.clone(),
            at: listed.listing.at,
            age_seconds: now.duration_since(listed.listing.at).as_secs().max(0),
            open: listed.listing.issues.len(),
            complete: listed.listing.complete,
        });
        if !listed.listing.complete && listed.approved_by_others.is_some() {
            shown.not_all_read = true;
            shown.unknown.push(format!(
                "wf could check approvals and assignments for only part of the open issues labelled {} in {}, so the queue and the count approved by others may be incomplete",
                listed.label, listed.repo
            ));
        } else if !listed.listing.complete {
            shown.unknown.push(format!(
                "wf read the oldest {} open issues labelled {} in {} and stopped at its limit of {} pages, so lanes do not see newer ones and an issue missing from the list may still be open",
                listed.listing.issues.len(),
                listed.label,
                listed.repo,
                lane::ISSUE_PAGES_LIMIT
            ));
        }
        let mut next: Vec<NextIssue> = takeable_issues
            .iter()
            .filter(|(at, unit)| {
                at.repo == listed.repo
                    && !listed.passed_over(at.number)
                    && (unit.labels.contains(&listed.label)
                        || listed
                            .listing
                            .issues
                            .iter()
                            .any(|issue| issue.number == at.number))
            })
            .map(|(at, unit)| NextIssue {
                number: at.number,
                unit: Some(unit.id),
                issue_people: people.get(&unit.id).cloned(),
                priority: unit.priority,
                title: unit.title.clone(),
                labels: unit.labels.clone(),
                place: unit.queue_place(),
            })
            .collect();
        for issue in &listed.listing.issues {
            let key = lane::issue_key(&listed.repo, issue.number);
            if keys.contains(key.as_str()) {
                continue;
            }
            if listed.passed_over(issue.number) {
                if others.contains(&key) {
                    shown.approved_by_others.insert(key, None);
                }
                continue;
            }
            if let Some(parked) = parked.get(&key) {
                let line = HeldBackLine::of_parked(parked.clone(), &issue.title);
                shown.held_back.push(line);
                continue;
            }
            let under_its_level = seen.held_by_level.why(None, &listed.kind);
            match (
                held.get(key.as_str()),
                held_back.get(key.as_str()),
                under_its_level,
            ) {
                (Some(held), _, _) => {
                    shown
                        .held_elsewhere
                        .push(held_line(held, None, &issue.title))
                }
                (None, Some(why), _) => {
                    let labels = std::slice::from_ref(&listed.label);
                    shown
                        .held_by_factory
                        .extend(held_by_factory(&key, &issue.title, labels));
                    shown.held_back.push(HeldBackLine {
                        on: waits_on.get(&key).cloned().unwrap_or_default(),
                        key,
                        title: issue.title.clone(),
                        why: why.clone(),
                        parked: None,
                    });
                }
                (None, None, Some(why)) => {
                    shown.under_their_level.push(UnderLevelLine {
                        unit: None,
                        issue_people: None,
                        key: Some(key),
                        title: issue.title.clone(),
                        why: why.to_owned(),
                        labels: vec![listed.label.clone()],
                    });
                }
                (None, None, None) => {
                    let priority = kept_priorities.get(&key).copied().unwrap_or_default();
                    next.push(NextIssue {
                        number: issue.number,
                        unit: None,
                        issue_people: None,
                        priority,
                        place: QueuePlace::at_priority(priority),
                        title: issue.title.clone(),
                        labels: vec![listed.label.clone()],
                    });
                    shown.new.push(NewLine {
                        key,
                        title: issue.title.clone(),
                        label: listed.label.clone(),
                    });
                }
            }
        }
        if !next.is_empty() {
            next.sort_by_key(|issue| lane::issue_order(issue.place, issue.number));
            shown.next.push(IssuesInOrder {
                repo: listed.repo.clone(),
                label: listed.label.clone(),
                issues: next,
            });
        }
    }
    shown.exempt = Tracker::new(store)
        .exemptions()?
        .into_iter()
        .map(|exemption| ExemptLine::of(exemption, seen))
        .collect();
    shown.stale.sort_by_key(|stale| stale.unit);
    shown.unknown.extend(seen.unknown.iter().cloned());
    shown.from_earlier = seen.from_earlier;
    shown.not_all_read |= !seen.unknown.is_empty();
    shown.lists_all_work = seen.lists_all_work && shown.unknown.is_empty();
    Ok(shown)
}

fn text_field(fields: &Value, name: &str) -> Option<String> {
    fields[name].as_str().map(str::to_owned)
}

pub fn held_in_log(state_dir: &Path, now: Timestamp) -> Result<Vec<HeldSeen>, String> {
    let log = log_path(state_dir);
    if !log.exists() {
        return Ok(Vec::new());
    }
    let unread = |error: logdb::Error| format!("cannot read the log at {}: {error}", log.display());
    let reader = logdb::Reader::open(&log, None).map_err(unread)?;
    let since = now.as_microsecond() - HELD_SEEN_WITHIN.as_micros() as i64;
    let mut events = Vec::new();
    for name in [
        lane::HELD_ELSEWHERE_EVENT,
        lane::BRANCH_HELD_ELSEWHERE_EVENT,
        lane::ISSUE_TAKEN_EVENT,
    ] {
        events.extend(
            reader
                .events(&logdb::Filter {
                    name: Some(name.to_owned()),
                    since_micros: Some(since),
                    limit: u32::MAX,
                    ..logdb::Filter::default()
                })
                .map_err(unread)?,
        );
    }
    Ok(held_among(events))
}

pub fn held_among(mut events: Vec<logdb::EventRow>) -> Vec<HeldSeen> {
    events.sort_by_key(|event| (event.at_micros, event.id));
    let mut latest: BTreeMap<String, Option<HeldSeen>> = BTreeMap::new();
    for event in events {
        let Some(key) = text_field(&event.fields, "key") else {
            continue;
        };
        let Ok(at) = Timestamp::from_microsecond(event.at_micros) else {
            continue;
        };
        let held = (event.name != lane::ISSUE_TAKEN_EVENT).then(|| HeldSeen {
            key: key.clone(),
            pull_request: event.fields["pull_request"].as_u64(),
            url: text_field(&event.fields, "url"),
            head: text_field(&event.fields, "head"),
            permission_unknown: text_field(&event.fields, "permission_unknown"),
            why: text_field(&event.fields, "why"),
            by: text_field(&event.fields, "holder").unwrap_or_default(),
            at,
        });
        latest.insert(key, held);
    }
    latest.into_values().flatten().collect()
}

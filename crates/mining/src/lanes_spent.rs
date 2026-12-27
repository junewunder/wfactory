use std::collections::{BTreeMap, BTreeSet};

use anyhow::Context;
use lane::{TimedStep, covers, timed_steps};
use rusqlite::Connection;
use serde::{Serialize, Serializer};
use serde_json::Value;
use strum::{EnumIter, IntoEnumIterator};
use tracker::{LaneWait, WaitsOn};
use wf::{Timestamp, UnitId};

use crate::calls::StateLog;
use crate::queued::{Queued, queued_with_needs_met};
use crate::spent::in_words;

pub const IDLE_FLOOR_MS: i64 = 10 * 60 * 1000;
const ENDS_THE_REASON_BEFORE_IT: [&str; 2] = ["lane.nothing_to_take", "lane.idle_ended"];
const UNITS_IN_WORDS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, EnumIter)]
pub enum Idle {
    Waiting,
    Blocked,
    BlockedOnOwner,
    LeftRunning,
    QueueFull,
    EveryListedIssueHeldElsewhere,
    TakeFailed,
    TakeWaitsOutGithub,
    WaitsOutAnOutage,
    FinishesWaits,
    StopsClaiming,
    ClaimsHeld,
    RunMoves,
    UnderTheirLevel,
    NothingFits,
    ApprovedByOthers,
    OnlyOtherLabels,
    NoReason,
}

impl Idle {
    pub fn event(self) -> Option<&'static str> {
        Some(match self {
            Idle::Waiting => "lane.waiting",
            Idle::Blocked => "lane.blocked",
            Idle::BlockedOnOwner => "lane.blocked_on_owner",
            Idle::LeftRunning => "lane.left_running",
            Idle::QueueFull => "lane.queue_full",
            Idle::EveryListedIssueHeldElsewhere => "lane.every_listed_issue_held_elsewhere",
            Idle::TakeFailed => "lane.take_failed",
            Idle::TakeWaitsOutGithub => "lane.take_waits_out_github",
            Idle::WaitsOutAnOutage => "lane.waits_out_an_outage",
            Idle::FinishesWaits => {
                "lane.finishes_waits: the stop time passed, so it claims nothing and only resumes units whose wait ends within the grace period"
            }
            Idle::StopsClaiming => "lane.stops_claiming",
            Idle::ClaimsHeld => "lane.claims_held",
            Idle::RunMoves => "lane.run_moves",
            Idle::UnderTheirLevel => "lane.under_their_level",
            Idle::NothingFits => "lane.nothing_fits",
            Idle::ApprovedByOthers => "lane.approved_by_others",
            Idle::OnlyOtherLabels => "lane.only_other_labels",
            Idle::NoReason => return None,
        })
    }

    pub fn name(self) -> &'static str {
        self.event().map_or("no_reason", |event| {
            event.split_once(':').map_or(event, |(name, _)| name)
        })
    }

    fn in_words(self) -> &'static str {
        match self {
            Idle::NoReason => "no reason logged",
            logged => logged.name(),
        }
    }

    fn is_a_fault_beside_queued_work(self) -> bool {
        matches!(
            self,
            Idle::NoReason | Idle::NothingFits | Idle::OnlyOtherLabels
        )
    }
}

impl Serialize for Idle {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LanePart {
    Working,
    Room,
    Build,
    Usage,
    Idle(Idle),
    NotRunning,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct LaneParts {
    pub working_ms: i64,
    pub room_ms: i64,
    pub build_ms: i64,
    pub usage_ms: i64,
    pub idle_ms: BTreeMap<Idle, i64>,
    pub not_running_ms: i64,
}

impl LaneParts {
    fn add(&mut self, part: LanePart, ms: i64) {
        *match part {
            LanePart::Working => &mut self.working_ms,
            LanePart::Room => &mut self.room_ms,
            LanePart::Build => &mut self.build_ms,
            LanePart::Usage => &mut self.usage_ms,
            LanePart::Idle(idle) => self.idle_ms.entry(idle).or_default(),
            LanePart::NotRunning => &mut self.not_running_ms,
        } += ms;
    }

    fn add_all(&mut self, other: &LaneParts) {
        for part in every_part() {
            let ms = other.of(part);
            if ms != 0 {
                self.add(part, ms);
            }
        }
    }

    fn of(&self, part: LanePart) -> i64 {
        match part {
            LanePart::Working => self.working_ms,
            LanePart::Room => self.room_ms,
            LanePart::Build => self.build_ms,
            LanePart::Usage => self.usage_ms,
            LanePart::Idle(idle) => self.idle_ms.get(&idle).copied().unwrap_or(0),
            LanePart::NotRunning => self.not_running_ms,
        }
    }

    pub fn sum(&self) -> i64 {
        every_part().map(|part| self.of(part)).sum()
    }

    pub(crate) fn running_ms(&self) -> i64 {
        self.sum() - self.not_running_ms
    }

    pub(crate) fn idle_or_held_back_ms(&self) -> i64 {
        self.running_ms() - self.working_ms
    }
}

fn every_part() -> impl Iterator<Item = LanePart> {
    [
        LanePart::Working,
        LanePart::Room,
        LanePart::Build,
        LanePart::Usage,
    ]
    .into_iter()
    .chain(Idle::iter().map(LanePart::Idle))
    .chain([LanePart::NotRunning])
}

impl LanePart {
    fn in_words(self) -> String {
        match self {
            LanePart::Working => String::from("working"),
            LanePart::Room => String::from("waiting for room"),
            LanePart::Build => String::from("waiting for a build"),
            LanePart::Usage => String::from("paused for usage"),
            LanePart::Idle(idle) => format!("idle, {}", idle.in_words()),
            LanePart::NotRunning => String::from("not running"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LaneSpent {
    pub lane: String,
    pub parts: LaneParts,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QueuedUnit {
    pub title: String,
    pub unit: UnitId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IdleBesideWork {
    pub lane: String,
    pub from: Timestamp,
    pub until: Timestamp,
    pub idle_ms: i64,
    pub logged: BTreeSet<Idle>,
    pub units: Vec<QueuedUnit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LanesSpent {
    pub from: Timestamp,
    pub until: Timestamp,
    pub period_ms: i64,
    pub log_begins: Option<Timestamp>,
    pub lanes: Vec<LaneSpent>,
    pub parts: LaneParts,
    pub idle_floor_ms: i64,
    pub faults: Vec<IdleBesideWork>,
}

pub(crate) struct Life {
    invocation: String,
    pub(crate) holder: String,
    pub(crate) from: i64,
    pub(crate) until: i64,
}

struct Run {
    unit: UnitId,
    attempt: u32,
    from: i64,
    until: i64,
    needing_a_plan: Vec<TimedStep>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Mark {
    NothingAskedYet,
    Polls,
    EndsTheReason,
    Says(Idle),
    SaysUntilItEnds(Idle),
}

struct Segment {
    part: LanePart,
    from: i64,
    until: i64,
}

fn ms(micros: i64) -> i64 {
    micros.div_euclid(1000)
}

fn whole(value: &Value, what: &str) -> anyhow::Result<i64> {
    value
        .as_i64()
        .with_context(|| format!("{what} in the log is {value}, no integer"))
}

fn text(value: &Value, what: &str) -> anyhow::Result<String> {
    value
        .as_str()
        .map(String::from)
        .with_context(|| format!("{what} in the log is {value}, no text"))
}

fn quoted<'a>(texts: impl IntoIterator<Item = &'a str>) -> String {
    texts
        .into_iter()
        .map(|text| format!("'{}'", text.replace('\'', "''")))
        .collect::<Vec<_>>()
        .join(", ")
}

impl StateLog {
    pub(crate) fn begins(&self) -> anyhow::Result<Option<i64>> {
        let rows = self.reader.query("SELECT MIN(at) FROM (SELECT MIN(at) AS at FROM event UNION ALL SELECT MIN(opened_at) FROM span)")?.rows;
        Ok(rows
            .first()
            .and_then(|row| row.first())
            .and_then(Value::as_i64)
            .map(ms))
    }

    fn last_logged(&self, invocations: &BTreeSet<&str>) -> anyhow::Result<BTreeMap<String, i64>> {
        if invocations.is_empty() {
            return Ok(BTreeMap::new());
        }
        let invocations = quoted(invocations.iter().copied());
        self.reader
            .query(&format!(
                "SELECT invocation, MAX(at) FROM (
                   SELECT invocation, at FROM event WHERE invocation IN ({invocations})
                   UNION ALL
                   SELECT invocation, MAX(opened_at, COALESCE(closed_at, opened_at)) FROM span
                   WHERE invocation IN ({invocations})
                 ) GROUP BY invocation"
            ))?
            .rows
            .iter()
            .map(|row| {
                let [invocation, at] = row.as_slice() else {
                    anyhow::bail!("the last thing logged has {} columns, not 2", row.len());
                };
                Ok((
                    text(invocation, "an invocation")?,
                    ms(whole(at, "the time of the last thing logged")?),
                ))
            })
            .collect()
    }

    pub(crate) fn lives(
        &self,
        from: i64,
        now: i64,
        is_alive: &dyn Fn(&str) -> anyhow::Result<bool>,
    ) -> anyhow::Result<Vec<Life>> {
        let rows = self
            .reader
            .query(
                "SELECT held.invocation,
                   json_extract(held.fields, CASE held.name WHEN 'lane' THEN '$.holder' ELSE '$.lane' END) AS holder,
                   COALESCE(process.opened_at, held.opened_at) AS began,
                   CASE WHEN process.id IS NULL THEN held.closed_at ELSE process.closed_at END
                 FROM span AS held LEFT JOIN span AS process ON process.id = held.parent
                 WHERE held.name = 'lane'
                   OR (held.name = 'schedule' AND process.name = 'cmd'
                     AND json_extract(process.fields, '$.command') = 'lane')
                 GROUP BY COALESCE(process.id, held.id), holder
                 ORDER BY began, held.id",
            )?
            .rows;
        let mut found = Vec::new();
        for row in &rows {
            let [invocation, holder, began, ended] = row.as_slice() else {
                anyhow::bail!("a lane's life has {} columns, not 4", row.len());
            };
            found.push((
                text(invocation, "an invocation")?,
                text(holder, "a lane's holder")?,
                ms(whole(began, "a lane's start")?),
                ended.as_i64().map(ms),
            ));
        }
        let never_ended: BTreeSet<&str> = found
            .iter()
            .filter(|(_, _, _, ended)| ended.is_none())
            .map(|(invocation, ..)| invocation.as_str())
            .collect();
        let last_logged = self.last_logged(&never_ended)?;
        let newest: BTreeMap<String, usize> = found
            .iter()
            .enumerate()
            .map(|(index, (_, holder, ..))| (holder.clone(), index))
            .collect();
        let mut lives = Vec::new();
        for (index, (invocation, holder, began, ended)) in found.into_iter().enumerate() {
            let until = match ended {
                Some(ended) => ended,
                None if newest.get(&holder) == Some(&index) && is_alive(&holder)? => now,
                None => last_logged.get(&invocation).copied().unwrap_or(began),
            };
            if began < now && until > from {
                lives.push(Life {
                    invocation,
                    holder,
                    from: began,
                    until,
                });
            }
        }
        Ok(lives)
    }

    fn runs(
        &self,
        conn: &Connection,
        lives: &[Life],
        from: i64,
        now: i64,
    ) -> anyhow::Result<LaneRuns> {
        let rows = self
            .reader
            .query(&format!(
                "SELECT invocation, json_extract(fields, '$.holder'), json_extract(fields, '$.unit'),
                   json_extract(fields, '$.attempt'), opened_at, closed_at
                 FROM span WHERE name = 'run' AND invocation IN ({}) ORDER BY opened_at, id",
                quoted(lives.iter().map(|life| life.invocation.as_str()))
            ))?
            .rows;
        let mut runs = LaneRuns::new();
        for row in &rows {
            let [invocation, holder, unit, attempt, began, ended] = row.as_slice() else {
                anyhow::bail!("a run has {} columns, not 6", row.len());
            };
            let began = ms(whole(began, "a run's start")?);
            let Some(life) = lives.iter().find(|life| {
                Some(life.invocation.as_str()) == invocation.as_str()
                    && Some(life.holder.as_str()) == holder.as_str()
                    && life.from <= began
                    && began <= life.until
            }) else {
                continue;
            };
            let unit = UnitId(whole(unit, "a run's unit")?);
            let attempt = u32::try_from(whole(attempt, "a run's attempt")?)?;
            let until = ended.as_i64().map_or(life.until, ms);
            let mut needing_a_plan = Vec::new();
            if until > from {
                needing_a_plan = timed_steps(conn, unit, now)?;
                needing_a_plan.retain(|step| step.attempt == attempt && step.needs_a_plan());
            }
            runs.entry(life.holder.clone()).or_default().push(Run {
                unit,
                attempt,
                from: began,
                until,
                needing_a_plan,
            });
        }
        Ok(runs)
    }

    fn marks(&self, lives: &[Life]) -> anyhow::Result<BTreeMap<String, Vec<(i64, Mark)>>> {
        let invocations = quoted(lives.iter().map(|life| life.invocation.as_str()));
        let events = quoted(
            Idle::iter()
                .filter_map(Idle::event)
                .chain(ENDS_THE_REASON_BEFORE_IT),
        );
        let rows = self
            .reader
            .query(&format!(
                "SELECT holder, at, NULL, NULL FROM (
                   SELECT json_extract(fields, '$.holder') AS holder, opened_at AS at, name,
                     ROW_NUMBER() OVER (PARTITION BY name, parent ORDER BY id) AS nth
                   FROM span WHERE name IN ('lane', 'take') AND invocation IN ({invocations})
                 ) WHERE name = 'lane' OR nth > 1
                 UNION ALL
                 SELECT json_extract(fields, '$.holder'), at, name, json_extract(fields, '$.idle_ms') FROM event
                 WHERE name IN ({events}) AND invocation IN ({invocations})"
            ))?
            .rows;
        let mut marks: BTreeMap<String, Vec<(i64, Mark)>> = BTreeMap::new();
        for row in &rows {
            let [holder, at, said, idle_ms] = row.as_slice() else {
                anyhow::bail!("a lane's poll has {} columns, not 4", row.len());
            };
            let mark = match said.as_str() {
                None => Mark::Polls,
                Some(said) if ENDS_THE_REASON_BEFORE_IT.contains(&said) => Mark::EndsTheReason,
                Some(said) => {
                    let idle = Idle::iter()
                        .find(|idle| idle.event() == Some(said))
                        .with_context(|| format!("{said} is no reason a lane logs"))?;
                    if idle_ms.is_null() {
                        Mark::Says(idle)
                    } else {
                        Mark::SaysUntilItEnds(idle)
                    }
                }
            };
            marks
                .entry(text(holder, "a lane's holder")?)
                .or_default()
                .push((ms(whole(at, "the time of a lane's poll")?), mark));
        }
        Ok(marks)
    }
}

type LaneRuns = BTreeMap<String, Vec<Run>>;

fn reasons_from(mut marks: Vec<(i64, Mark)>) -> Vec<(i64, Idle)> {
    marks.sort();
    let mut reasons: Vec<(i64, Idle)> = Vec::new();
    let mut lasts = Idle::NoReason;
    for (index, (at, mark)) in marks.iter().enumerate() {
        let next = marks.get(index + 1).map(|(_, next)| next);
        lasts = match mark {
            Mark::SaysUntilItEnds(idle) => *idle,
            Mark::Polls => lasts,
            Mark::NothingAskedYet | Mark::EndsTheReason | Mark::Says(_) => Idle::NoReason,
        };
        let reason = match (mark, next) {
            (Mark::Says(idle), _)
            | (Mark::Polls, Some(Mark::Says(idle) | Mark::SaysUntilItEnds(idle))) => *idle,
            (Mark::Polls, Some(Mark::EndsTheReason)) => Idle::NoReason,
            _ => lasts,
        };
        if reasons.last().is_none_or(|(_, before)| *before != reason) {
            reasons.push((*at, reason));
        }
    }
    reasons
}

struct Lane<'a> {
    holder: &'a str,
    lives: Vec<&'a Life>,
    runs: &'a [Run],
    waits: Vec<Wait<'a>>,
    reasons: Vec<(i64, Idle)>,
}

struct Wait<'a> {
    row: &'a LaneWait,
    from: i64,
    until: i64,
}

impl Wait<'_> {
    fn holds_up(&self, run: Option<&Run>, at: i64) -> bool {
        covers(self.from, self.until, at)
            && match self.row.waits_on {
                WaitsOn::Room | WaitsOn::Build => run.is_some_and(|run| {
                    self.row.unit == Some(run.unit) && self.row.attempt == Some(run.attempt)
                }),
                WaitsOn::Usage => run.is_none_or(|run| {
                    run.needing_a_plan
                        .iter()
                        .any(|step| covers(step.from, step.until, at))
                }),
            }
    }

    fn part(&self) -> LanePart {
        match self.row.waits_on {
            WaitsOn::Room => LanePart::Room,
            WaitsOn::Build => LanePart::Build,
            WaitsOn::Usage => LanePart::Usage,
        }
    }
}

impl Lane<'_> {
    fn part_at(&self, at: i64) -> LanePart {
        if !self
            .lives
            .iter()
            .any(|life| covers(life.from, life.until, at))
        {
            return LanePart::NotRunning;
        }
        let run = self.runs.iter().find(|run| covers(run.from, run.until, at));
        if let Some(wait) = self.waits.iter().rfind(|wait| wait.holds_up(run, at)) {
            return wait.part();
        }
        if run.is_some() {
            return LanePart::Working;
        }
        let begun = self.reasons.partition_point(|(from, _)| *from <= at);
        LanePart::Idle(
            begun
                .checked_sub(1)
                .and_then(|last| self.reasons.get(last))
                .map_or(Idle::NoReason, |(_, idle)| *idle),
        )
    }

    fn segments(&self, from: i64, until: i64) -> Vec<Segment> {
        let bounds: BTreeSet<i64> = self
            .lives
            .iter()
            .flat_map(|life| [life.from, life.until])
            .chain(self.runs.iter().flat_map(|run| {
                run.needing_a_plan
                    .iter()
                    .flat_map(|step| [step.from, step.until])
                    .chain([run.from, run.until])
            }))
            .chain(self.waits.iter().flat_map(|wait| [wait.from, wait.until]))
            .chain(self.reasons.iter().map(|(at, _)| *at))
            .filter(|at| covers(from, until, *at))
            .chain([from, until])
            .collect();
        bounds
            .iter()
            .zip(bounds.iter().skip(1))
            .map(|(from, until)| Segment {
                part: self.part_at(*from),
                from: *from,
                until: *until,
            })
            .collect()
    }
}

struct Stretch {
    from: i64,
    until: i64,
    logged: Vec<(i64, i64, Idle)>,
}

fn unexplained(segments: &[Segment]) -> Vec<Stretch> {
    let mut stretches: Vec<Stretch> = Vec::new();
    for segment in segments {
        let LanePart::Idle(idle) = segment.part else {
            continue;
        };
        if !idle.is_a_fault_beside_queued_work() {
            continue;
        }
        let logged = (segment.from, segment.until, idle);
        match stretches.last_mut() {
            Some(last) if last.until == segment.from => {
                last.until = segment.until;
                last.logged.push(logged);
            }
            _ => stretches.push(Stretch {
                from: segment.from,
                until: segment.until,
                logged: vec![logged],
            }),
        }
    }
    stretches
}

fn faults_in(
    lane: &str,
    stretch: &Stretch,
    queued: &[Queued],
) -> anyhow::Result<Vec<IdleBesideWork>> {
    let beside: BTreeSet<(i64, i64)> = queued
        .iter()
        .map(|unit| (unit.from.max(stretch.from), unit.until.min(stretch.until)))
        .filter(|(from, until)| until - from > IDLE_FLOOR_MS)
        .collect();
    beside
        .iter()
        .filter(|(from, until)| {
            !beside
                .iter()
                .any(|other| other != &(*from, *until) && other.0 <= *from && *until <= other.1)
        })
        .map(|(from, until)| {
            Ok(IdleBesideWork {
                lane: lane.to_owned(),
                from: Timestamp::from_millisecond(*from)?,
                until: Timestamp::from_millisecond(*until)?,
                idle_ms: until - from,
                logged: stretch
                    .logged
                    .iter()
                    .filter(|(began, ended, _)| began < until && from < ended)
                    .map(|(_, _, idle)| *idle)
                    .collect(),
                units: queued
                    .iter()
                    .filter(|unit| unit.from <= *from && *until <= unit.until)
                    .map(|unit| QueuedUnit {
                        title: unit.title.clone(),
                        unit: unit.unit,
                    })
                    .collect(),
            })
        })
        .collect()
}

pub fn lanes_spent(
    log: &StateLog,
    conn: &Connection,
    since: Timestamp,
    now: Timestamp,
    is_alive: &dyn Fn(&str) -> anyhow::Result<bool>,
) -> anyhow::Result<LanesSpent> {
    let (from, until) = (since.as_millisecond(), now.as_millisecond());
    let lives = log.lives(from, until, is_alive)?;
    let runs = log.runs(conn, &lives, from, until)?;
    let mut marks = log.marks(&lives)?;
    let waits = tracker::waits_of_every_lane_during(conn, since, now)?;
    let queued = queued_with_needs_met(conn, from, until)?;
    let holders: BTreeSet<&str> = lives.iter().map(|life| life.holder.as_str()).collect();
    let mut lanes = Vec::new();
    let mut faults = Vec::new();
    let mut total = LaneParts::default();
    for holder in holders {
        let runs = runs.get(holder).map_or(&[][..], Vec::as_slice);
        let lives: Vec<&Life> = lives.iter().filter(|life| life.holder == holder).collect();
        let mut marks = marks.remove(holder).unwrap_or_default();
        marks.extend(
            lives
                .iter()
                .map(|life| life.from)
                .chain(runs.iter().map(|run| run.until))
                .map(|at| (at, Mark::NothingAskedYet)),
        );
        let lane = Lane {
            holder,
            lives,
            runs,
            waits: waits
                .iter()
                .filter(|row| row.holder == holder)
                .map(|row| Wait {
                    row,
                    from: row.started_at.as_millisecond(),
                    until: row.ended_at.map_or(until, Timestamp::as_millisecond),
                })
                .collect(),
            reasons: reasons_from(marks),
        };
        let segments = lane.segments(from, until);
        let mut parts = LaneParts::default();
        for segment in &segments {
            parts.add(segment.part, segment.until - segment.from);
        }
        for stretch in unexplained(&segments) {
            faults.extend(faults_in(lane.holder, &stretch, &queued)?);
        }
        total.add_all(&parts);
        lanes.push(LaneSpent {
            lane: holder.to_owned(),
            parts,
        });
    }
    Ok(LanesSpent {
        from: since,
        until: now,
        period_ms: until - from,
        log_begins: log
            .begins()?
            .filter(|begins| *begins > from)
            .map(Timestamp::from_millisecond)
            .transpose()?,
        lanes,
        parts: total,
        idle_floor_ms: IDLE_FLOOR_MS,
        faults,
    })
}

impl IdleBesideWork {
    fn units_in_words(&self) -> String {
        let mut named: Vec<String> = self
            .units
            .iter()
            .take(UNITS_IN_WORDS)
            .map(|queued| format!("{} (unit {})", queued.title, queued.unit))
            .collect();
        let left = self.units.len().saturating_sub(UNITS_IN_WORDS);
        if left > 0 {
            named.push(format!("and {left} more, which --json lists"));
        }
        named.join(", ")
    }

    fn row(&self) -> [String; 5] {
        [
            self.lane.clone(),
            in_words(self.idle_ms),
            format!("{:.0} to {:.0}", self.from, self.until),
            self.logged
                .iter()
                .map(|idle| idle.in_words())
                .collect::<Vec<_>>()
                .join(", "),
            self.units_in_words(),
        ]
    }
}

impl LanesSpent {
    fn table(&self) -> String {
        let mut header = vec![String::from("TIME")];
        header.extend(self.lanes.iter().map(|lane| lane.lane.clone()));
        header.push(String::from("TOTAL"));
        let mut rows = vec![header];
        for part in every_part().filter(|part| self.parts.of(*part) != 0) {
            let mut row = vec![part.in_words()];
            row.extend(self.lanes.iter().map(|lane| in_words(lane.parts.of(part))));
            row.push(in_words(self.parts.of(part)));
            rows.push(row);
        }
        let mut sums = vec![String::from("the period")];
        sums.extend(self.lanes.iter().map(|lane| in_words(lane.parts.sum())));
        sums.push(in_words(self.parts.sum()));
        rows.push(sums);
        wf::table(&rows)
    }

    pub fn human(&self) -> String {
        let period = format!("{:.0} to {:.0}", self.from, self.until);
        let begins = self.log_begins.map(|begins| {
            format!("The log begins at {begins:.0}, so the time before it counts as not running.")
        });
        if self.lanes.is_empty() {
            return [Some(format!("No lane ran from {period}")), begins]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join("\n\n");
        }
        let floor = in_words(self.idle_floor_ms);
        let faults = if self.faults.is_empty() {
            format!("No lane sat idle for more than {floor} beside work it could take.")
        } else {
            let mut rows = vec![["LANE", "IDLE", "WHEN", "LOGGED", "QUEUED"].map(String::from)];
            rows.extend(self.faults.iter().map(IdleBesideWork::row));
            format!(
                "Faults: idle for more than {floor} beside work it could take\n\n{}",
                wf::table(&rows)
            )
        };
        [
            Some(format!("What each lane did from {period}")),
            begins,
            Some(self.table()),
            Some(faults),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n\n")
    }
}

use std::collections::{BTreeMap, BTreeSet};
use std::iter::Sum;
use std::ops::AddAssign;

use anyhow::Context;
use lane::{CHECK_STEP, PR_PROBE, REVIEW_STEP, SESSION_STEP, STACK_LANDER_PR_PROBE};
use machines::Machine;
use rusqlite::{Connection, params};
use serde::Serialize;
use strum::{EnumIter, IntoEnumIterator};
use tracker::{LaneWait, On, WAIT_STEP, WaitInput, WaitsOn};
use wf::{LanderOf, Scopes, SignedDuration, Timestamp, Unit, UnitEvent, UnitId, UnitState};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, EnumIter)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Sessions,
    Checks,
    Reviews,
    OtherSteps,
    Room,
    Build,
    Usage,
    Github,
    Owner,
    JobUnitOrTime,
    ToLand,
    BetweenAttempts,
    Unaccounted,
}

impl Part {
    fn in_words(self) -> &'static str {
        match self {
            Part::Sessions => "sessions",
            Part::Checks => "checks",
            Part::Reviews => "reviews",
            Part::OtherSteps => "other steps",
            Part::Room => "waiting for room",
            Part::Build => "waiting for a build",
            Part::Usage => "waiting for usage",
            Part::Github => "waiting on GitHub",
            Part::Owner => "waiting on the owner",
            Part::JobUnitOrTime => "waiting on a job, another unit or a time",
            Part::ToLand => "waiting to land",
            Part::BetweenAttempts => "queued between attempts",
            Part::Unaccounted => "not accounted for by any row",
        }
    }

    fn of_step(step: &Step) -> Part {
        match step.kind.as_str() {
            SESSION_STEP => Part::Sessions,
            CHECK_STEP => Part::Checks,
            REVIEW_STEP => Part::Reviews,
            WAIT_STEP => step.waits_on.as_deref().map_or(Part::Unaccounted, |on| {
                if on.iter().any(On::waits_on_the_owner) {
                    Part::Owner
                } else if on.iter().any(waits_on_github) {
                    Part::Github
                } else {
                    Part::JobUnitOrTime
                }
            }),
            _ => Part::OtherSteps,
        }
    }
}

fn waits_on_github(on: &On) -> bool {
    matches!(on, On::Probe { name, .. } if [PR_PROBE, STACK_LANDER_PR_PROBE].contains(&name.as_str()))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Parts {
    pub sessions_ms: i64,
    pub checks_ms: i64,
    pub reviews_ms: i64,
    pub other_steps_ms: i64,
    pub room_ms: i64,
    pub build_ms: i64,
    pub usage_ms: i64,
    pub github_ms: i64,
    pub owner_ms: i64,
    pub job_unit_or_time_ms: i64,
    pub to_land_ms: i64,
    pub between_attempts_ms: i64,
    pub unaccounted_ms: i64,
}

impl Parts {
    pub fn of(&self, part: Part) -> i64 {
        match part {
            Part::Sessions => self.sessions_ms,
            Part::Checks => self.checks_ms,
            Part::Reviews => self.reviews_ms,
            Part::OtherSteps => self.other_steps_ms,
            Part::Room => self.room_ms,
            Part::Build => self.build_ms,
            Part::Usage => self.usage_ms,
            Part::Github => self.github_ms,
            Part::Owner => self.owner_ms,
            Part::JobUnitOrTime => self.job_unit_or_time_ms,
            Part::ToLand => self.to_land_ms,
            Part::BetweenAttempts => self.between_attempts_ms,
            Part::Unaccounted => self.unaccounted_ms,
        }
    }

    fn add(&mut self, part: Part, ms: i64) {
        *match part {
            Part::Sessions => &mut self.sessions_ms,
            Part::Checks => &mut self.checks_ms,
            Part::Reviews => &mut self.reviews_ms,
            Part::OtherSteps => &mut self.other_steps_ms,
            Part::Room => &mut self.room_ms,
            Part::Build => &mut self.build_ms,
            Part::Usage => &mut self.usage_ms,
            Part::Github => &mut self.github_ms,
            Part::Owner => &mut self.owner_ms,
            Part::JobUnitOrTime => &mut self.job_unit_or_time_ms,
            Part::ToLand => &mut self.to_land_ms,
            Part::BetweenAttempts => &mut self.between_attempts_ms,
            Part::Unaccounted => &mut self.unaccounted_ms,
        } += ms;
    }

    pub fn sum(&self) -> i64 {
        Part::iter().map(|part| self.of(part)).sum()
    }
}

impl AddAssign for Parts {
    fn add_assign(&mut self, other: Parts) {
        for part in Part::iter() {
            self.add(part, other.of(part));
        }
    }
}

impl Sum for Parts {
    fn sum<I: Iterator<Item = Parts>>(all: I) -> Parts {
        all.fold(Parts::default(), |mut total, parts| {
            total += parts;
            total
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AttemptSpent {
    pub attempt: u32,
    pub from: Timestamp,
    pub until: Timestamp,
    pub wall_ms: i64,
    pub parts: Parts,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StillRunning {
    pub step: String,
    pub part: Part,
    pub since: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnitSpent {
    pub title: String,
    pub unit: UnitId,
    pub state: String,
    pub ended: bool,
    pub still_running: Option<StillRunning>,
    pub attempts: Vec<AttemptSpent>,
    pub wall_ms: i64,
    pub parts: Parts,
}

struct Stretch {
    attempt: u32,
    state: UnitState,
    holder: String,
    from: i64,
    until: i64,
}

pub(crate) struct Step {
    pub(crate) attempt: u32,
    kind: String,
    waits_on: Option<Vec<On>>,
    pub(crate) from: i64,
    ended_at: Option<i64>,
    pub(crate) until: i64,
}

impl Step {
    pub(crate) fn needs_a_plan(&self) -> bool {
        matches!(self.kind.as_str(), SESSION_STEP | REVIEW_STEP)
    }
}

pub(crate) fn covers(from: i64, until: i64, at: i64) -> bool {
    from <= at && at < until
}

fn runs_steps(state: UnitState) -> bool {
    matches!(
        state,
        UnitState::Claimed
            | UnitState::Parking
            | UnitState::Dropping
            | UnitState::Waiting
            | UnitState::Landing
            | UnitState::Recalling
    )
}

fn is_last(state: UnitState) -> bool {
    !UnitState::TABLE.iter().any(|(from, _, _)| *from == state)
}

fn landers_by_attempt(
    conn: &Connection,
    unit: UnitId,
    scopes: Option<&Scopes>,
) -> anyhow::Result<BTreeMap<u32, LanderOf>> {
    Ok(conn
        .prepare("SELECT attempt, scope FROM candidate WHERE unit = ?1")?
        .query_map(params![unit.0], |row| {
            let scope: Option<String> = row.get(1)?;
            Ok((row.get(0)?, LanderOf::taking(scopes, scope.as_deref())))
        })?
        .collect::<Result<_, _>>()?)
}

fn stretches(
    conn: &Connection,
    unit: UnitId,
    scopes: Option<&Scopes>,
    now: Timestamp,
) -> anyhow::Result<Vec<Stretch>> {
    let landers = landers_by_attempt(conn, unit, scopes)?;
    let mut stretches: Vec<Stretch> = Vec::new();
    for moved in store::transitions(conn, UnitState::NAME, unit.0)? {
        let event: UnitEvent = moved
            .event
            .parse()
            .with_context(|| format!("transition {} has no event wf knows", moved.id))?;
        if stretches.is_empty() && event != UnitEvent::Claim {
            continue;
        }
        let state: UnitState = moved
            .to
            .parse()
            .with_context(|| format!("transition {} leads to no state wf knows", moved.id))?;
        let mut at = moved.at.as_millisecond();
        let mut attempt = 1;
        if let Some(before) = stretches.last_mut() {
            if before.state == state {
                continue;
            }
            at = at.max(before.from);
            before.until = at;
            attempt = before.attempt + u32::from(event == UnitEvent::Claim);
        }
        let holder = match state {
            UnitState::Parking | UnitState::Dropping => stretches
                .last()
                .map_or(moved.actor, |before| before.holder.clone()),
            UnitState::Landing | UnitState::Recalling => {
                landers.get(&attempt).map_or(moved.actor, LanderOf::holder)
            }
            _ => moved.actor,
        };
        stretches.push(Stretch {
            attempt,
            state,
            holder,
            from: at,
            until: at,
        });
    }
    if let Some(last) = stretches.last_mut().filter(|last| !is_last(last.state)) {
        last.until = now.as_millisecond().max(last.from);
    }
    Ok(stretches)
}

pub(crate) fn steps(conn: &Connection, unit: UnitId, until: i64) -> anyhow::Result<Vec<Step>> {
    let mut steps: Vec<Step> = conn
        .prepare(
            "SELECT attempt, kind, CASE kind WHEN ?2 THEN input END, started_at, ended_at
             FROM effect WHERE unit = ?1 ORDER BY attempt, started_at, id",
        )?
        .query_map(params![unit.0, WAIT_STEP], |row| {
            let input: Option<String> = row.get(2)?;
            let ended_at: Option<i64> = row.get(4)?;
            Ok(Step {
                attempt: row.get(0)?,
                kind: row.get(1)?,
                waits_on: input
                    .and_then(|input| serde_json::from_str::<WaitInput>(&input).ok())
                    .map(|input| input.on),
                from: row.get(3)?,
                ended_at,
                until: ended_at.unwrap_or(until),
            })
        })?
        .collect::<Result<_, _>>()?;
    let mut next: Option<(u32, i64)> = None;
    for step in steps.iter_mut().rev() {
        if let Some((_, began)) = next.filter(|(attempt, _)| *attempt == step.attempt) {
            step.until = step.until.min(began);
        }
        next = Some((step.attempt, step.from));
    }
    Ok(steps)
}

struct Wait<'a> {
    row: &'a LaneWait,
    from: i64,
    until: i64,
}

impl Wait<'_> {
    fn holds_up(&self, stretch: &Stretch, step: Option<&Step>) -> bool {
        match self.row.waits_on {
            WaitsOn::Room | WaitsOn::Build => self.row.attempt == Some(stretch.attempt),
            WaitsOn::Usage => {
                self.row.holder == stretch.holder && step.is_some_and(Step::needs_a_plan)
            }
        }
    }

    fn part(&self) -> Part {
        match self.row.waits_on {
            WaitsOn::Room => Part::Room,
            WaitsOn::Build => Part::Build,
            WaitsOn::Usage => Part::Usage,
        }
    }
}

fn part_at(at: i64, stretch: &Stretch, steps: &[&Step], waits: &[Wait<'_>]) -> Part {
    let step = steps
        .iter()
        .rfind(|step| covers(step.from, step.until, at))
        .copied();
    let of_step = step.map_or(Part::Unaccounted, Part::of_step);
    match stretch.state {
        UnitState::Queued => Part::BetweenAttempts,
        UnitState::Stuck | UnitState::Parked => Part::Owner,
        UnitState::ReadyToLand => Part::ToLand,
        UnitState::Waiting => of_step,
        UnitState::Claimed
        | UnitState::Parking
        | UnitState::Dropping
        | UnitState::Landing
        | UnitState::Recalling => waits
            .iter()
            .rfind(|wait| covers(wait.from, wait.until, at) && wait.holds_up(stretch, step))
            .map_or(of_step, Wait::part),
        UnitState::Done | UnitState::Dropped => Part::Unaccounted,
    }
}

fn parts_of(stretch: &Stretch, steps: &[Step], waits: &[Wait<'_>]) -> Parts {
    let steps: Vec<&Step> = steps
        .iter()
        .filter(|step| step.attempt == stretch.attempt)
        .collect();
    let bounds: BTreeSet<i64> = steps
        .iter()
        .flat_map(|step| [step.from, step.until])
        .chain(waits.iter().flat_map(|wait| [wait.from, wait.until]))
        .filter(|at| covers(stretch.from, stretch.until, *at))
        .chain([stretch.from, stretch.until])
        .collect();
    let mut parts = Parts::default();
    for (from, until) in bounds.iter().zip(bounds.iter().skip(1)) {
        parts.add(part_at(*from, stretch, &steps, waits), until - from);
    }
    parts
}

fn still_running(last: &Stretch, steps: &[Step]) -> anyhow::Result<Option<StillRunning>> {
    steps
        .iter()
        .rfind(|step| step.attempt == last.attempt)
        .filter(|step| step.ended_at.is_none() && runs_steps(last.state))
        .map(|step| {
            Ok(StillRunning {
                step: step.kind.clone(),
                part: Part::of_step(step),
                since: Timestamp::from_millisecond(step.from)?,
            })
        })
        .transpose()
}

pub fn unit_spent(
    conn: &Connection,
    unit: &Unit,
    scopes: Option<&Scopes>,
    now: Timestamp,
) -> anyhow::Result<UnitSpent> {
    let stretches = stretches(conn, unit.id, scopes, now)?;
    let (Some(first), Some(last)) = (stretches.first(), stretches.last()) else {
        return Ok(UnitSpent {
            title: unit.title.clone(),
            unit: unit.id,
            state: unit.state.to_string(),
            ended: is_last(unit.state),
            still_running: None,
            attempts: Vec::new(),
            wall_ms: 0,
            parts: Parts::default(),
        });
    };
    let steps = steps(conn, unit.id, last.until)?;
    let rows = tracker::lane_waits_during(
        conn,
        unit.id,
        Timestamp::from_millisecond(first.from)?,
        Timestamp::from_millisecond(last.until)?,
    )?;
    let waits: Vec<Wait<'_>> = rows
        .iter()
        .map(|row| Wait {
            row,
            from: row.started_at.as_millisecond(),
            until: row.ended_at.map_or(last.until, Timestamp::as_millisecond),
        })
        .collect();
    let attempts = stretches
        .chunk_by(|one, next| one.attempt == next.attempt)
        .map(|stretches| attempt_spent(stretches, &steps, &waits))
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(UnitSpent {
        title: unit.title.clone(),
        unit: unit.id,
        state: last.state.to_string(),
        ended: is_last(last.state),
        still_running: still_running(last, &steps)?,
        wall_ms: last.until - first.from,
        parts: attempts.iter().map(|attempt| attempt.parts).sum(),
        attempts,
    })
}

fn attempt_spent(
    stretches: &[Stretch],
    steps: &[Step],
    waits: &[Wait<'_>],
) -> anyhow::Result<AttemptSpent> {
    let (first, last) = stretches
        .first()
        .zip(stretches.last())
        .context("an attempt has at least the state its claim led to")?;
    Ok(AttemptSpent {
        attempt: first.attempt,
        from: Timestamp::from_millisecond(first.from)?,
        until: Timestamp::from_millisecond(last.until)?,
        wall_ms: last.until - first.from,
        parts: stretches
            .iter()
            .map(|stretch| parts_of(stretch, steps, waits))
            .sum(),
    })
}

pub(crate) fn in_words(ms: i64) -> String {
    format!("{:#}", SignedDuration::from_secs(ms / 1000))
}

impl UnitSpent {
    pub fn human(&self) -> String {
        let named = format!("{} (unit {})", self.title, self.unit);
        if self.attempts.is_empty() {
            return format!("{named} was never claimed");
        }
        let upto = if self.ended { "its end" } else { "now" };
        let mut header = vec![String::from("TIME")];
        header.extend(
            self.attempts
                .iter()
                .map(|attempt| format!("ATTEMPT {}", attempt.attempt)),
        );
        header.push(String::from("TOTAL"));
        let mut rows = vec![header];
        for part in Part::iter() {
            let running = self
                .still_running
                .as_ref()
                .is_some_and(|running| running.part == part);
            if self.parts.of(part) == 0 && !running {
                continue;
            }
            let mark = |on_the_last: bool, ms: i64| {
                let words = in_words(ms);
                if running && on_the_last {
                    format!("{words}, still running")
                } else {
                    words
                }
            };
            let last = self.attempts.len() - 1;
            let mut row = vec![part.in_words().to_owned()];
            row.extend(
                self.attempts
                    .iter()
                    .enumerate()
                    .map(|(index, attempt)| mark(index == last, attempt.parts.of(part))),
            );
            row.push(mark(true, self.parts.of(part)));
            rows.push(row);
        }
        let mut wall = vec![String::from("wall time")];
        wall.extend(
            self.attempts
                .iter()
                .map(|attempt| in_words(attempt.wall_ms)),
        );
        wall.push(in_words(self.wall_ms));
        rows.push(wall);
        let mut said = format!(
            "{named} is {}: {} from its first claim to {upto}\n\n{}",
            self.state,
            in_words(self.wall_ms),
            wf::table(&rows)
        );
        if let Some(running) = &self.still_running {
            said.push_str(&format!(
                "\n\nIts {} step has run since {} and is counted to now.",
                running.step, running.since
            ));
        }
        said
    }
}

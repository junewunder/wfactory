use std::iter::Sum;
use std::ops::AddAssign;

use anyhow::Context;
use lane::{
    CHECK_STEP, Piece, REVIEW_STEP, SESSION_STEP, Stretch, TimedStep, UnitTime, WaitedFor, is_over,
};
use rusqlite::Connection;
use serde::Serialize;
use strum::{EnumIter, IntoEnumIterator};
use tracker::WAIT_STEP;
use wf::{Scopes, SignedDuration, Timestamp, Unit, UnitId, UnitState};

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

    fn of_step(step: &TimedStep) -> Part {
        match step.kind.as_str() {
            SESSION_STEP => Part::Sessions,
            CHECK_STEP => Part::Checks,
            REVIEW_STEP => Part::Reviews,
            WAIT_STEP => step.waited_for().map_or(Part::Unaccounted, Part::from),
            _ => Part::OtherSteps,
        }
    }
}

impl From<WaitedFor> for Part {
    fn from(waited_for: WaitedFor) -> Part {
        match waited_for {
            WaitedFor::Room => Part::Room,
            WaitedFor::Build => Part::Build,
            WaitedFor::Usage => Part::Usage,
            WaitedFor::Github => Part::Github,
            WaitedFor::Owner => Part::Owner,
            WaitedFor::JobUnitOrTime => Part::JobUnitOrTime,
        }
    }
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

fn part_at(piece: &Piece<'_>) -> Part {
    match piece.state {
        UnitState::Queued => Part::BetweenAttempts,
        UnitState::Stuck | UnitState::Parked => Part::Owner,
        UnitState::ReadyToLand => Part::ToLand,
        UnitState::Done | UnitState::Dropped => Part::Unaccounted,
        UnitState::Waiting
        | UnitState::Claimed
        | UnitState::Parking
        | UnitState::Dropping
        | UnitState::Requeueing
        | UnitState::Landing
        | UnitState::Recalling => piece
            .waited_for()
            .map(Part::from)
            .or_else(|| piece.step.map(Part::of_step))
            .unwrap_or(Part::Unaccounted),
    }
}

fn parts_of(time: &UnitTime, stretch: &Stretch) -> Parts {
    let mut parts = Parts::default();
    for piece in time.pieces(stretch) {
        parts.add(part_at(&piece), piece.until - piece.from);
    }
    parts
}

fn still_running(last: &Stretch, steps: &[TimedStep]) -> anyhow::Result<Option<StillRunning>> {
    steps
        .iter()
        .rfind(|step| step.attempt == last.attempt)
        .filter(|step| step.ended_at.is_none() && last.runs_steps())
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
    let time = UnitTime::read(conn, unit.id, scopes, now)?;
    let (Some(first), Some(last)) = (time.stretches.first(), time.stretches.last()) else {
        return Ok(UnitSpent {
            title: unit.title.clone(),
            unit: unit.id,
            state: unit.state.to_string(),
            ended: is_over(unit.state),
            still_running: None,
            attempts: Vec::new(),
            wall_ms: 0,
            parts: Parts::default(),
        });
    };
    let attempts = time
        .stretches
        .chunk_by(|one, next| one.attempt == next.attempt)
        .map(|stretches| attempt_spent(&time, stretches))
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(UnitSpent {
        title: unit.title.clone(),
        unit: unit.id,
        state: last.state.to_string(),
        ended: is_over(last.state),
        still_running: still_running(last, &time.steps)?,
        wall_ms: last.until - first.from,
        parts: attempts.iter().map(|attempt| attempt.parts).sum(),
        attempts,
    })
}

fn attempt_spent(time: &UnitTime, stretches: &[Stretch]) -> anyhow::Result<AttemptSpent> {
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
            .map(|stretch| parts_of(time, stretch))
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

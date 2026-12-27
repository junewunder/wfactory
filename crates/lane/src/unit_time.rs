use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use machines::Machine;
use machines::unit::{Event, State};
use rusqlite::{Connection, params};
use serde::Serialize;
use tracker::{LaneWait, On, UnitId, WAIT_STEP, WaitInput, WaitsOn};

use crate::pull_request::{PR_PROBE, STACK_LANDER_PR_PROBE};
use crate::review::REVIEW_STEP;
use crate::session::SESSION_STEP;
use crate::{Error, LanderOf, Scopes};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitedFor {
    Room,
    Build,
    Usage,
    Github,
    Owner,
    JobUnitOrTime,
}

impl WaitedFor {
    pub fn in_words(self) -> &'static str {
        match self {
            WaitedFor::Room => "room",
            WaitedFor::Build => "a build",
            WaitedFor::Usage => "usage",
            WaitedFor::Github => "GitHub",
            WaitedFor::Owner => "a person",
            WaitedFor::JobUnitOrTime => "a job, another unit or a time",
        }
    }
}

impl From<WaitsOn> for WaitedFor {
    fn from(waits_on: WaitsOn) -> WaitedFor {
        match waits_on {
            WaitsOn::Room => WaitedFor::Room,
            WaitsOn::Build => WaitedFor::Build,
            WaitsOn::Usage => WaitedFor::Usage,
        }
    }
}

fn waits_on_github(on: &On) -> bool {
    matches!(on, On::Probe { name, .. } if [PR_PROBE, STACK_LANDER_PR_PROBE].contains(&name.as_str()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stretch {
    pub attempt: u32,
    pub state: State,
    pub holder: String,
    pub from: i64,
    pub until: i64,
}

impl Stretch {
    pub fn runs_steps(&self) -> bool {
        matches!(
            self.state,
            State::Claimed
                | State::Parking
                | State::Dropping
                | State::Requeueing
                | State::Waiting
                | State::Landing
                | State::Recalling
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimedStep {
    pub attempt: u32,
    pub seq: u32,
    pub kind: String,
    pub waits_on: Option<Vec<On>>,
    pub from: i64,
    pub ended_at: Option<i64>,
    pub until: i64,
}

impl TimedStep {
    pub fn needs_a_plan(&self) -> bool {
        matches!(self.kind.as_str(), SESSION_STEP | REVIEW_STEP)
    }

    pub fn waited_for(&self) -> Option<WaitedFor> {
        let on = self.waits_on.as_deref()?;
        Some(if on.iter().any(On::waits_on_the_operator) {
            WaitedFor::Owner
        } else if on.iter().any(waits_on_github) {
            WaitedFor::Github
        } else {
            WaitedFor::JobUnitOrTime
        })
    }
}

pub fn covers(from: i64, until: i64, at: i64) -> bool {
    from <= at && at < until
}

pub fn is_over(state: State) -> bool {
    !State::TABLE.iter().any(|(from, _, _)| *from == state)
}

fn landers_by_attempt(
    conn: &Connection,
    unit: UnitId,
    scopes: Option<&Scopes>,
) -> Result<BTreeMap<u32, LanderOf>, Error> {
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
) -> Result<Vec<Stretch>, Error> {
    let landers = landers_by_attempt(conn, unit, scopes)?;
    let corrupt = |column, value: &str| tracker::Error::Corrupt {
        id: unit,
        column,
        value: value.to_owned(),
    };
    let mut stretches: Vec<Stretch> = Vec::new();
    for moved in store::transitions(conn, State::NAME, unit.0)? {
        let event: Event = moved
            .event
            .parse()
            .map_err(|_| corrupt("transition.event", &moved.event))?;
        if stretches.is_empty() && event != Event::Claim {
            continue;
        }
        let state: State = moved
            .to
            .parse()
            .map_err(|_| corrupt("transition.to_state", &moved.to))?;
        let mut at = moved.at.as_millisecond();
        let mut attempt = 1;
        if let Some(before) = stretches.last_mut() {
            if before.state == state {
                continue;
            }
            at = at.max(before.from);
            before.until = at;
            attempt = before.attempt + u32::from(event == Event::Claim);
        }
        let holder = match state {
            State::Parking | State::Dropping | State::Requeueing => stretches
                .last()
                .map_or(moved.actor, |before| before.holder.clone()),
            State::Landing | State::Recalling => {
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
    if let Some(last) = stretches.last_mut().filter(|last| !is_over(last.state)) {
        last.until = now.as_millisecond().max(last.from);
    }
    Ok(stretches)
}

pub fn timed_steps(conn: &Connection, unit: UnitId, until: i64) -> Result<Vec<TimedStep>, Error> {
    let mut steps: Vec<TimedStep> = conn
        .prepare(
            "SELECT attempt, seq, kind, CASE kind WHEN ?2 THEN input END, started_at, ended_at
             FROM effect WHERE unit = ?1 ORDER BY attempt, started_at, id",
        )?
        .query_map(params![unit.0, WAIT_STEP], |row| {
            let input: Option<String> = row.get(3)?;
            let ended_at: Option<i64> = row.get(5)?;
            Ok(TimedStep {
                attempt: row.get(0)?,
                seq: row.get(1)?,
                kind: row.get(2)?,
                waits_on: input
                    .and_then(|input| serde_json::from_str::<WaitInput>(&input).ok())
                    .map(|input| input.on),
                from: row.get(4)?,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Piece<'a> {
    pub state: State,
    pub from: i64,
    pub until: i64,
    pub step: Option<&'a TimedStep>,
    pub held_up_by: Option<WaitsOn>,
}

impl Piece<'_> {
    pub fn waited_for(&self) -> Option<WaitedFor> {
        self.held_up_by
            .map(WaitedFor::from)
            .or_else(|| self.step.and_then(TimedStep::waited_for))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitTime {
    pub stretches: Vec<Stretch>,
    pub steps: Vec<TimedStep>,
    waits: Vec<LaneWait>,
}

impl UnitTime {
    pub fn read(
        conn: &Connection,
        unit: UnitId,
        scopes: Option<&Scopes>,
        now: Timestamp,
    ) -> Result<UnitTime, Error> {
        let stretches = stretches(conn, unit, scopes, now)?;
        let (Some(first), Some(last)) = (stretches.first(), stretches.last()) else {
            return Ok(UnitTime {
                stretches,
                steps: Vec::new(),
                waits: Vec::new(),
            });
        };
        let time = |ms: i64| {
            Timestamp::from_millisecond(ms).map_err(|_| tracker::Error::Corrupt {
                id: unit,
                column: "transition.at",
                value: ms.to_string(),
            })
        };
        Ok(UnitTime {
            steps: timed_steps(conn, unit, last.until)?,
            waits: tracker::lane_waits_during(conn, unit, time(first.from)?, time(last.until)?)?,
            stretches,
        })
    }

    pub fn pieces(&self, stretch: &Stretch) -> Vec<Piece<'_>> {
        let steps: Vec<&TimedStep> = self
            .steps
            .iter()
            .filter(|step| step.attempt == stretch.attempt)
            .collect();
        let bounds: BTreeSet<i64> = steps
            .iter()
            .flat_map(|step| [step.from, step.until])
            .chain(self.waits.iter().flat_map(|wait| {
                let (from, until) = self.lasted(wait);
                [from, until]
            }))
            .filter(|at| covers(stretch.from, stretch.until, *at))
            .chain([stretch.from, stretch.until])
            .collect();
        bounds
            .iter()
            .zip(bounds.iter().skip(1))
            .map(|(from, until)| {
                let step = steps
                    .iter()
                    .rfind(|step| covers(step.from, step.until, *from))
                    .copied();
                Piece {
                    state: stretch.state,
                    from: *from,
                    until: *until,
                    step,
                    held_up_by: self.held_up_by(*from, stretch, step),
                }
            })
            .collect()
    }

    fn lasted(&self, wait: &LaneWait) -> (i64, i64) {
        let to_the_end = self.stretches.last().map_or(0, |last| last.until);
        (
            wait.started_at.as_millisecond(),
            wait.ended_at.map_or(to_the_end, Timestamp::as_millisecond),
        )
    }

    fn held_up_by(&self, at: i64, stretch: &Stretch, step: Option<&TimedStep>) -> Option<WaitsOn> {
        if !stretch.runs_steps() || stretch.state == State::Waiting {
            return None;
        }
        self.waits
            .iter()
            .rfind(|wait| {
                let (from, until) = self.lasted(wait);
                covers(from, until, at)
                    && match wait.waits_on {
                        WaitsOn::Room | WaitsOn::Build => wait.attempt == Some(stretch.attempt),
                        WaitsOn::Usage => {
                            wait.holder == stretch.holder
                                && step.is_some_and(TimedStep::needs_a_plan)
                        }
                    }
            })
            .map(|wait| wait.waits_on)
    }
}

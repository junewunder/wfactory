use std::collections::BTreeMap;

use jiff::Timestamp;
use machines::Machine;
use machines::goal_lane::{Event, State};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use store::Change;

use crate::acting::{Stood, log_owner_action};
use crate::runs::{Run, RunId, Runs, corrupt_time, open_run};
use crate::{Acting, Error, KEEPER_ACTOR, LabelFilter, OwnerAction, STACK_LANDER_SEAT};

pub const GOAL_SEATS_FROM: u32 = 900_000;

pub fn is_goal_seat(seat: u32) -> bool {
    (GOAL_SEATS_FROM..STACK_LANDER_SEAT).contains(&seat)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reading {
    pub value: f64,
    pub at: Timestamp,
    pub by: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Goal {
    pub text: String,
    pub set_by: String,
    pub set_at: Timestamp,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalSeat {
    pub seat: u32,
    pub name: String,
    pub label: String,
    pub kind: Option<String>,
    pub state: State,
}

impl GoalSeat {
    pub fn labels(&self) -> LabelFilter {
        LabelFilter::only(std::slice::from_ref(&self.label))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GoalLane {
    pub run: RunId,
    pub name: String,
    pub holder: String,
    pub label: String,
    pub kind: Option<String>,
    #[serde(serialize_with = "in_words")]
    pub state: State,
    pub started_by: String,
    pub started_at: Timestamp,
    pub goal: Goal,
    pub first_reading: Option<Reading>,
    pub latest_reading: Option<Reading>,
    #[serde(skip)]
    pub seat: u32,
}

fn in_words<S: serde::Serializer>(state: &State, to: S) -> Result<S::Ok, S::Error> {
    to.collect_str(state)
}

impl GoalLane {
    fn seat(&self) -> GoalSeat {
        GoalSeat {
            seat: self.seat,
            name: self.name.clone(),
            label: self.label.clone(),
            kind: self.kind.clone(),
            state: self.state,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct NewGoalLane<'a> {
    pub name: &'a str,
    pub label: &'a str,
    pub kind: Option<&'a str>,
    pub goal: &'a str,
    pub reading: Option<f64>,
}

impl NewGoalLane<'_> {
    pub fn check(&self, acting: &Acting) -> Result<String, Error> {
        if !crate::is_label_name(self.name) {
            return Err(Error::BadGoalLaneName(self.name.to_owned()));
        }
        if !crate::is_label_name(self.label) {
            return Err(Error::BadLabelName(self.label.to_owned()));
        }
        check_goal(self.goal, acting)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct NewGoal<'a> {
    pub text: &'a str,
    pub same_number: bool,
    pub reading: Option<f64>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Detail {
    run: RunId,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    goal: Option<String>,
    #[serde(default)]
    same_number: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reading: Option<f64>,
}

impl Detail {
    fn of(run: RunId) -> Detail {
        Detail {
            run,
            name: None,
            label: None,
            kind: None,
            goal: None,
            same_number: false,
            reading: None,
        }
    }
}

struct Moved {
    seat: u32,
    at: Timestamp,
    event: Event,
    to: State,
    by: String,
    why: String,
    detail: Detail,
}

impl Moved {
    fn reading(&self) -> Option<Reading> {
        Some(Reading {
            value: self.detail.reading?,
            at: self.at,
            by: self.by.clone(),
        })
    }

    fn goal(&self) -> Goal {
        Goal {
            text: self.detail.goal.clone().unwrap_or_default(),
            set_by: self.by.clone(),
            set_at: self.at,
            why: self.why.clone(),
        }
    }

    fn started(self) -> GoalLane {
        let (goal, reading) = (self.goal(), self.reading());
        GoalLane {
            run: self.detail.run,
            holder: crate::lane_holder(self.seat),
            seat: self.seat,
            name: self.detail.name.unwrap_or_default(),
            label: self.detail.label.unwrap_or_default(),
            kind: self.detail.kind,
            state: self.to,
            started_by: self.by,
            started_at: self.at,
            goal,
            first_reading: reading.clone(),
            latest_reading: reading,
        }
    }

    fn onto(&self, lane: &mut GoalLane) {
        lane.state = self.to;
        if self.event == Event::SetGoal {
            lane.goal = self.goal();
            if !self.detail.same_number {
                lane.first_reading = None;
                lane.latest_reading = None;
            }
        }
        if let Some(reading) = self.reading() {
            lane.first_reading.get_or_insert_with(|| reading.clone());
            lane.latest_reading = Some(reading);
        }
    }
}

fn unread(run: RunId, value: String) -> Error {
    Error::CorruptRun {
        id: run,
        column: "a move of a goal lane",
        value,
    }
}

fn moves(conn: &Connection, run: RunId) -> Result<Vec<Moved>, Error> {
    type Row = (u32, i64, String, String, String, String, String);
    let rows: Vec<Row> = conn
        .prepare_cached(
            "SELECT subject + ?3, at, event, to_state, actor, note, detail FROM transition
             WHERE machine = ?1 AND json_extract(detail, '$.run') = ?2 ORDER BY id",
        )?
        .query_map(params![State::NAME, run.0, GOAL_SEATS_FROM], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    rows.into_iter()
        .map(|(seat, at, event, to, by, why, detail)| {
            Ok(Moved {
                seat,
                at: corrupt_time(run, "the time a goal lane moved", at)?,
                event: event.parse().map_err(|_| unread(run, event))?,
                to: to.parse().map_err(|_| unread(run, to))?,
                by,
                why,
                detail: serde_json::from_str(&detail).map_err(|_| unread(run, detail))?,
            })
        })
        .collect()
}

pub fn goal_lanes_of(conn: &Connection, run: RunId) -> Result<Vec<GoalLane>, Error> {
    let mut lanes: BTreeMap<u32, GoalLane> = BTreeMap::new();
    for moved in moves(conn, run)? {
        match lanes.get_mut(&moved.seat) {
            Some(lane) => moved.onto(lane),
            None => {
                lanes.insert(moved.seat, moved.started());
            }
        }
    }
    Ok(lanes.into_values().collect())
}

fn standing(conn: &Connection, run: RunId) -> Result<Vec<GoalLane>, Error> {
    let mut lanes = goal_lanes_of(conn, run)?;
    lanes.retain(|lane| !lane.state.is_final());
    Ok(lanes)
}

pub(crate) fn read_into(conn: &Connection, run: &mut Run) -> Result<(), Error> {
    run.goal_lanes = standing(conn, run.id)?.iter().map(GoalLane::seat).collect();
    Ok(())
}

pub(crate) fn name_of_goal_seat(conn: &Connection, seat: u32) -> Result<Option<String>, Error> {
    if !is_goal_seat(seat) {
        return Ok(None);
    }
    Ok(conn
        .prepare_cached(
            "SELECT json_extract(detail, '$.name') FROM transition
             WHERE machine = ?1 AND subject = ?2 AND event = ?3",
        )?
        .query_row(
            params![State::NAME, id_of(seat), Event::Start.to_string()],
            |row| row.get(0),
        )
        .optional()?)
}

fn id_of(seat: u32) -> i64 {
    i64::from(seat) - i64::from(GOAL_SEATS_FROM)
}

fn named(conn: &Connection, run: RunId, name: &str) -> Result<GoalLane, Error> {
    let mut lanes = standing(conn, run)?;
    match lanes.iter().position(|lane| lane.name == name) {
        Some(at) => Ok(lanes.swap_remove(at)),
        None => Err(Error::NoSuchGoalLane {
            run,
            name: name.to_owned(),
            has: if lanes.is_empty() {
                String::from("none")
            } else {
                let names: Vec<String> = lanes.into_iter().map(|lane| lane.name).collect();
                names.join(", ")
            },
        }),
    }
}

fn one_line_goal(text: &str) -> Result<String, Error> {
    let text = text.trim();
    if text.is_empty() || text.chars().any(char::is_control) {
        return Err(Error::BadGoal(text.to_owned()));
    }
    Ok(text.to_owned())
}

pub fn check_goal(text: &str, acting: &Acting) -> Result<String, Error> {
    let goal = one_line_goal(text)?;
    with_a_reason(acting)?;
    Ok(goal)
}

fn with_a_reason(acting: &Acting) -> Result<(), Error> {
    if acting.reason().trim().is_empty() {
        return Err(Error::GoalWithoutReason);
    }
    Ok(())
}

pub(crate) fn end_with_their_run(
    change: &mut Change<'_>,
    run: RunId,
    now: Timestamp,
) -> Result<(), Error> {
    for lane in standing(change.sql(), run)? {
        change.transition(
            id_of(lane.seat),
            lane.state,
            Event::RunClosed,
            KEEPER_ACTOR,
            "its run closed",
            serde_json::to_value(Detail::of(run))?,
            now,
        )?;
    }
    Ok(())
}

impl Runs<'_> {
    pub fn goal_lanes(&self, run: RunId) -> Result<Vec<GoalLane>, Error> {
        goal_lanes_of(self.store.sql()?, run)
    }

    pub fn start_goal_lane(
        &mut self,
        new: &NewGoalLane<'_>,
        now: Timestamp,
    ) -> Result<GoalLane, Error> {
        let goal = new.check(&self.acting)?;
        let mut change = self.store.change()?;
        let run = open_run(change.sql())?.ok_or(Error::NoOpenRun)?;
        if run.past_until(now) {
            return Err(Error::GoalLaneAfterStopTime(run.id));
        }
        if run.goal_lanes.iter().any(|lane| lane.name == new.name) {
            return Err(Error::GoalLaneExists {
                run: run.id,
                name: new.name.to_owned(),
            });
        }
        let id: i64 = change.sql().query_row(
            "SELECT coalesce(max(subject), 0) + 1 FROM transition WHERE machine = ?1",
            params![State::NAME],
            |row| row.get(0),
        )?;
        let detail = Detail {
            name: Some(new.name.to_owned()),
            label: Some(new.label.to_owned()),
            kind: new.kind.map(str::to_owned),
            goal: Some(goal),
            reading: new.reading,
            ..Detail::of(run.id)
        };
        change.transition(
            id,
            State::INITIAL,
            Event::Start,
            self.acting.name(),
            self.acting.reason(),
            serde_json::to_value(detail)?,
            now,
        )?;
        let lane = named(change.sql(), run.id, new.name)?;
        change.commit()?;
        self.log_goal_lane(OwnerAction::StartGoalLane, None, &lane);
        Ok(lane)
    }

    pub fn set_lane_goal(
        &mut self,
        name: &str,
        new: &NewGoal<'_>,
        now: Timestamp,
    ) -> Result<GoalLane, Error> {
        let goal = check_goal(new.text, &self.acting)?;
        let asked = |run| Detail {
            goal: Some(goal),
            same_number: new.same_number,
            reading: new.reading,
            ..Detail::of(run)
        };
        self.move_goal_lane(name, (Event::SetGoal, OwnerAction::SetLaneGoal), asked, now)
    }

    pub fn read_lane_goal(
        &mut self,
        name: &str,
        value: f64,
        now: Timestamp,
    ) -> Result<GoalLane, Error> {
        let asked = |run| Detail {
            reading: Some(value),
            ..Detail::of(run)
        };
        self.move_goal_lane(name, (Event::Read, OwnerAction::ReadLaneGoal), asked, now)
    }

    pub fn end_goal_lane(&mut self, name: &str, now: Timestamp) -> Result<GoalLane, Error> {
        self.move_goal_lane(
            name,
            (Event::End, OwnerAction::EndGoalLane),
            Detail::of,
            now,
        )
    }

    fn move_goal_lane(
        &mut self,
        name: &str,
        (event, action): (Event, OwnerAction),
        detail: impl FnOnce(RunId) -> Detail,
        now: Timestamp,
    ) -> Result<GoalLane, Error> {
        let mut change = self.store.change()?;
        let run = open_run(change.sql())?.ok_or(Error::NoOpenRun)?.id;
        let before = named(change.sql(), run, name)?;
        change.transition(
            id_of(before.seat),
            before.state,
            event,
            self.acting.name(),
            self.acting.reason(),
            serde_json::to_value(detail(run))?,
            now,
        )?;
        let after = named(change.sql(), run, name)?;
        change.commit()?;
        self.log_goal_lane(action, Some(&before), &after);
        Ok(after)
    }

    fn log_goal_lane(&self, action: OwnerAction, before: Option<&GoalLane>, after: &GoalLane) {
        log_owner_action(
            self.acting.name(),
            action,
            self.acting.reason(),
            &[],
            &Stood::GoalLane { before, after },
        );
    }

    pub fn goal_lane_gone(&mut self, run: RunId, seat: u32, now: Timestamp) -> Result<bool, Error> {
        let mut change = self.store.change()?;
        let ending = standing(change.sql(), run)?
            .into_iter()
            .find(|lane| lane.seat == seat && lane.state == State::Ending);
        let Some(lane) = ending else {
            return Ok(false);
        };
        change.transition(
            id_of(seat),
            lane.state,
            Event::LaneGone,
            KEEPER_ACTOR,
            "it holds no unit and has stopped",
            serde_json::to_value(Detail::of(run))?,
            now,
        )?;
        change.commit()?;
        Ok(true)
    }
}

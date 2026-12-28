use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;

use jiff::{SignedDuration, Timestamp};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use store::Store;

use crate::acting::{Stood, log_owner_action};
use crate::grants::{grants, grants_used, needed_to_change};
use crate::last_run::{ThisStore, keep_started_with, last_run};
use crate::session_settings::{
    SettingsChanged, keep_setting, log_settings_changed, settings_at, write_settings,
};
use crate::{
    Acting, ClaimHours, Error, GoalSeat, Grant, Grantable, Hours, LabelFilter, NewQueueCap,
    NewSetting, Onto, OwnerAction, PassedVariables, Restart, Retrying, RunFinish, RunMove, Setting,
    SettingPlace, UnitId,
};

pub const DEFAULT_GRACE: SignedDuration = SignedDuration::from_mins(20);
pub const LANE_HOLDER_PREFIX: &str = "lane-";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RunId(pub i64);

impl std::fmt::Display for RunId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeftDown {
    pub why: String,
    pub at: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunBuild {
    pub build: os::Build,
    pub since: Timestamp,
    pub schema: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunEnvironment {
    pub sha256: String,
    pub since: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Run {
    pub id: RunId,
    pub started_at: Timestamp,
    pub upped_at: Timestamp,
    pub lanes: u32,
    pub only: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub mine: bool,
    pub kinds: Vec<String>,
    pub stack_lander: bool,
    pub until: Option<Timestamp>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub until_empty: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub out_of_work_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finish: Option<RunFinish>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hours: Option<Hours>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_cap: Option<NonZeroU32>,
    #[serde(with = "grace_ms")]
    pub grace: SignedDuration,
    pub ended_at: Option<Timestamp>,
    pub left_down: BTreeMap<u32, LeftDown>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub retrying: BTreeMap<u32, Retrying>,
    #[serde(skip)]
    pub restarts: BTreeMap<u32, Restart>,
    pub build: Option<RunBuild>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moving: Option<RunMove>,
    #[serde(skip)]
    pub environment: Option<RunEnvironment>,
    #[serde(skip)]
    pub goal_lanes: Vec<GoalSeat>,
}

mod grace_ms {
    use jiff::SignedDuration;
    use serde::Serializer;

    pub fn serialize<S: Serializer>(grace: &SignedDuration, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_i64(i64::try_from(grace.as_millis()).unwrap_or(i64::MAX))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopsClaiming {
    RunClosed,
    StopTime,
    LaneRemoved,
    GoalLaneEnded,
}

impl std::fmt::Display for StopsClaiming {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            StopsClaiming::RunClosed => "its run is closed",
            StopsClaiming::StopTime => "its run reached its stop time",
            StopsClaiming::LaneRemoved => "its run no longer has this many lanes",
            StopsClaiming::GoalLaneEnded => "it worked for one goal and was ended",
        })
    }
}

impl Run {
    pub fn settings(&self) -> RunSettings {
        RunSettings {
            lanes: self.lanes,
            only: self.only.clone(),
            mine: self.mine,
            until: self.until,
            until_empty: self.until_empty,
            hours: self.hours,
            queue_cap: self.queue_cap,
            grace: self.grace,
            kinds: self.kinds.clone(),
            stack_lander: self.stack_lander,
        }
    }

    pub fn labels(&self) -> LabelFilter {
        LabelFilter {
            only: self.only.clone(),
            not: Vec::new(),
        }
    }

    pub fn labels_of(&self, lane: u32) -> LabelFilter {
        self.goal_lane(lane)
            .map_or_else(|| self.labels(), GoalSeat::labels)
    }

    pub fn goal_lane(&self, lane: u32) -> Option<&GoalSeat> {
        self.goal_lanes.iter().find(|goal| goal.seat == lane)
    }

    pub fn wanted_lanes(&self) -> impl Iterator<Item = u32> + '_ {
        let working = |goal: &&GoalSeat| goal.state == machines::goal_lane::State::Working;
        (1..=self.lanes).chain(self.goal_lanes.iter().filter(working).map(|goal| goal.seat))
    }

    pub fn on_build(&self, build: &os::Build) -> bool {
        self.build.as_ref().is_some_and(|run| run.build == *build)
    }

    pub fn passes_on(&self, environment_sha256: &str) -> bool {
        self.environment
            .as_ref()
            .is_some_and(|run| run.sha256 == environment_sha256)
    }

    pub fn members_start_since(&self) -> Option<Timestamp> {
        let moved = self.build.as_ref().map(|build| build.since);
        let changed = self.environment.as_ref().map(|passed| passed.since);
        moved.max(changed)
    }

    pub fn stranded_below(&self, schema: i64) -> Option<&RunBuild> {
        self.build.as_ref().filter(|run| {
            self.ended_at.is_none() && run.schema.is_none_or(|understood| understood < schema)
        })
    }

    pub fn past_until(&self, now: Timestamp) -> bool {
        self.until.is_some_and(|until| now >= until)
    }

    pub fn grace_ends(&self) -> Option<Timestamp> {
        let until = self.until?;
        Some(until.saturating_add(self.grace).unwrap_or(until))
    }

    pub fn downed(&self, grace: Option<SignedDuration>, now: Timestamp) -> Run {
        Run {
            until: Some(self.until.map_or(now, |until| until.min(now))),
            grace: grace.unwrap_or(self.grace),
            finish: None,
            ..self.clone()
        }
    }

    pub fn stops_claiming(&self, lane: u32, now: Timestamp) -> Option<StopsClaiming> {
        if self.ended_at.is_some() {
            Some(StopsClaiming::RunClosed)
        } else if !self.wanted_lanes().any(|wanted| wanted == lane) {
            Some(if crate::is_goal_seat(lane) {
                StopsClaiming::GoalLaneEnded
            } else {
                StopsClaiming::LaneRemoved
            })
        } else if self.past_until(now) {
            Some(StopsClaiming::StopTime)
        } else {
            None
        }
    }

    pub fn fits(&self, expected: SignedDuration, now: Timestamp) -> bool {
        self.until
            .is_none_or(|until| now.checked_add(expected).is_ok_and(|done| done <= until))
    }
}

impl Run {
    pub fn kind_of(&self, lane: u32) -> Option<&str> {
        if let Some(goal) = self.goal_lane(lane) {
            return goal.kind.as_deref();
        }
        let seat = usize::try_from(lane.checked_sub(1)?).ok()?;
        self.kinds.get(seat).map(String::as_str)
    }
}

pub fn lane_holder(lane: u32) -> String {
    format!("{LANE_HOLDER_PREFIX}{lane}")
}

pub fn lane_of_holder(holder: &str) -> Option<u32> {
    let digits = holder.strip_prefix(LANE_HOLDER_PREFIX)?;
    if digits.starts_with('0') || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|lane| *lane > 0)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StopTime {
    #[default]
    Keep,
    At(Timestamp),
    Clear,
}

impl StopTime {
    pub fn passed(self, now: Timestamp) -> Option<Timestamp> {
        match self {
            StopTime::At(until) if now >= until => Some(until),
            StopTime::At(_) | StopTime::Keep | StopTime::Clear => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Waited {
    pub saw_claiming: Option<RunId>,
}

impl Waited {
    pub fn saw(&mut self, open: Option<&Run>, at: Timestamp) {
        if let Some(run) = open.filter(|run| !run.past_until(at) && run.finish.is_none()) {
            self.saw_claiming = Some(run.id);
        }
    }

    pub fn stopped(self, open: Option<&Run>, now: Timestamp) -> Option<RunId> {
        self.saw_claiming
            .filter(|_| open.is_none_or(|run| run.past_until(now) || run.finish.is_some()))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Only {
    #[default]
    Keep,
    Labels(Vec<String>),
    Every,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Up {
    pub lanes: Option<u32>,
    pub until: StopTime,
    pub until_empty: Option<bool>,
    pub hours: ClaimHours,
    pub queue_cap: NewQueueCap,
    pub only: Only,
    pub mine: Option<bool>,
    pub lane_kinds: Option<LaneKinds>,
    pub kinds: Option<Vec<String>>,
    pub grace: Option<SignedDuration>,
    pub stack_lander: Option<bool>,
    pub session_settings: Vec<NewSetting>,
    pub like_last: Option<RunId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneKinds {
    pub first: String,
    pub with_issue_queue: BTreeSet<String>,
}

impl LaneKinds {
    fn selected<'a>(
        &'a self,
        settings: &'a RunSettings,
        open: Option<&'a Run>,
    ) -> BTreeSet<&'a str> {
        let lanes = usize::try_from(settings.lanes).unwrap_or(usize::MAX);
        let named = settings.kinds.iter().take(lanes).map(String::as_str);
        let first = (lanes > settings.kinds.len()).then_some(self.first.as_str());
        let goals = open
            .into_iter()
            .flat_map(|run| &run.goal_lanes)
            .filter(|goal| goal.state == machines::goal_lane::State::Working)
            .map(|goal| goal.kind.as_deref().unwrap_or(&self.first));
        named.chain(first).chain(goals).collect()
    }

    pub fn outside_mine(&self, settings: &RunSettings, open: Option<&Run>) -> Vec<String> {
        if !settings.mine {
            return Vec::new();
        }
        self.selected(settings, open)
            .into_iter()
            .filter(|name| !self.with_issue_queue.contains(*name))
            .map(str::to_owned)
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunSettings {
    pub lanes: u32,
    pub only: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub mine: bool,
    pub until: Option<Timestamp>,
    pub until_empty: bool,
    pub hours: Option<Hours>,
    pub queue_cap: Option<NonZeroU32>,
    #[serde(with = "grace_ms")]
    pub grace: SignedDuration,
    pub kinds: Vec<String>,
    pub stack_lander: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedUp {
    pub settings: RunSettings,
    pub used: Vec<Grantable>,
}

impl Up {
    pub fn changes(&self, open: &Run, now: Timestamp) -> Result<Run, Error> {
        let RunSettings {
            lanes,
            only,
            mine,
            until,
            until_empty,
            hours,
            queue_cap,
            grace,
            kinds,
            stack_lander,
        } = self.settings(Some(open), now)?;
        Ok(Run {
            lanes,
            only,
            mine,
            until,
            until_empty,
            out_of_work_at: None,
            finish: None,
            hours,
            queue_cap,
            grace,
            kinds,
            stack_lander,
            ..open.clone()
        })
    }

    pub fn grants_needed(&self, open: &Run, now: Timestamp) -> Result<Vec<Grantable>, Error> {
        Ok(needed_to_change(open, &self.settings(Some(open), now)?))
    }

    pub fn allowed(
        &self,
        (open, starts_from): (Option<&Run>, Option<&Run>),
        (acting, held): (&Acting, &[Grant]),
        now: Timestamp,
    ) -> Result<AllowedUp, Error> {
        if let Only::Labels(only) = &self.only
            && let Some(label) = only.iter().find(|label| !crate::is_label_name(label))
        {
            return Err(Error::BadLabelName(label.clone()));
        }
        crate::refuse_bad_settings(&self.session_settings, acting)?;
        let settings = self.settings(open.or(starts_from), now)?;
        let used = match open {
            Some(open) => grants_used(acting, open.id, &needed_to_change(open, &settings), held)?,
            None => Vec::new(),
        };
        Ok(AllowedUp { settings, used })
    }

    fn settings(&self, open: Option<&Run>, now: Timestamp) -> Result<RunSettings, Error> {
        let undoes_down = open.is_some_and(|run| run.past_until(now));
        let until = match (self.until, open) {
            (StopTime::At(until), _) => Some(until),
            (StopTime::Clear, _) | (StopTime::Keep, None) => None,
            (StopTime::Keep, Some(run)) => run.until.filter(|_| !undoes_down),
        };
        let until_empty = self
            .until_empty
            .unwrap_or_else(|| open.is_some_and(|run| run.until_empty));
        let hours = match self.hours {
            ClaimHours::Within(hours) => Some(hours),
            ClaimHours::AllDay => None,
            ClaimHours::Keep => open.and_then(|run| run.hours),
        };
        let queue_cap = match self.queue_cap {
            NewQueueCap::Runs(cap) => Some(cap),
            NewQueueCap::Factorys => None,
            NewQueueCap::Keep => open.and_then(|run| run.queue_cap),
        };
        let grace = match (self.grace, open) {
            (Some(grace), _) => grace,
            (None, Some(run)) if !undoes_down => run.grace,
            (None, _) => DEFAULT_GRACE,
        };
        let only = match (&self.only, open) {
            (Only::Labels(only), _) => only.clone(),
            (Only::Every, _) | (Only::Keep, None) => Vec::new(),
            (Only::Keep, Some(run)) => run.only.clone(),
        };
        let mine = self
            .mine
            .unwrap_or_else(|| open.is_some_and(|run| run.mine));
        let lanes = match (self.lanes, open) {
            (Some(lanes), _) => lanes,
            (None, Some(run)) => run.lanes,
            (None, None) => return Err(Error::FirstUpNeedsLanes),
        };
        let kinds = match (&self.kinds, open) {
            (Some(kinds), _) => kinds.clone(),
            (None, Some(run)) => run.kinds.clone(),
            (None, None) => Vec::new(),
        };
        let stack_lander = self
            .stack_lander
            .unwrap_or_else(|| open.is_some_and(|run| run.stack_lander));
        let settings = RunSettings {
            lanes,
            only,
            mine,
            until,
            until_empty,
            hours,
            queue_cap,
            grace,
            kinds,
            stack_lander,
        };
        if mine && let Some(kinds) = &self.lane_kinds {
            let selected = kinds.selected(&settings, open);
            if !selected.is_empty()
                && !selected
                    .into_iter()
                    .any(|name| kinds.with_issue_queue.contains(name))
            {
                return Err(Error::MineNeedsIssueLane);
            }
        }
        Ok(settings)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunSpan {
    pub id: RunId,
    pub started_at: Timestamp,
    pub ended_at: Option<Timestamp>,
    #[serde(skip)]
    pub next_started_at: Option<Timestamp>,
}

impl RunSpan {
    pub fn holds(&self, at: Timestamp) -> bool {
        at >= self.started_at && self.next_started_at.is_none_or(|next| at < next)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub run: Run,
    pub new: bool,
    pub session_settings: Vec<Setting>,
}

pub struct Runs<'store> {
    pub(crate) store: &'store mut Store,
    pub(crate) acting: Acting,
    pub(crate) onto: Option<Onto>,
    pub(crate) passing: Option<PassedVariables>,
}

impl<'store> Runs<'store> {
    pub fn new(store: &'store mut Store) -> Runs<'store> {
        Runs {
            store,
            acting: Acting::default(),
            onto: None,
            passing: None,
        }
    }

    pub fn acting(mut self, acting: &Acting) -> Runs<'store> {
        self.acting = acting.clone();
        self
    }

    pub(crate) fn log(
        &self,
        action: OwnerAction,
        used: &[Grantable],
        before: Option<&Run>,
        after: &Run,
    ) {
        log_owner_action(
            self.acting.name(),
            action,
            self.acting.reason(),
            used,
            &Stood::Run { before, after },
        );
    }

    pub fn open_run(&self) -> Result<Option<Run>, Error> {
        open_run(self.store.sql()?)
    }

    pub fn get(&self, id: RunId) -> Result<Run, Error> {
        load(self.store.sql()?, id)?.ok_or(Error::NoSuchRun(id))
    }

    pub fn latest_span(&self) -> Result<Option<RunSpan>, Error> {
        crate::attendance::latest_run(self.store.sql()?)?
            .map(|latest| self.span(latest.id))
            .transpose()
    }

    pub fn span(&self, id: RunId) -> Result<RunSpan, Error> {
        let Run {
            started_at,
            ended_at,
            ..
        } = self.get(id)?;
        let next: Option<i64> = self
            .store
            .sql()?
            .query_row(
                "SELECT id FROM run WHERE id > ?1 ORDER BY id LIMIT 1",
                params![id.0],
                |row| row.get(0),
            )
            .optional()?;
        let next_started_at = next
            .map(|next| self.get(RunId(next)).map(|run| run.started_at))
            .transpose()?;
        Ok(RunSpan {
            id,
            started_at,
            ended_at,
            next_started_at,
        })
    }

    pub fn resize(
        &mut self,
        id: RunId,
        from: u32,
        lanes: u32,
        now: Timestamp,
    ) -> Result<Run, Error> {
        let change = self.store.change()?;
        let run = open_run(change.sql())?.ok_or(Error::Resize)?;
        if run.id != id
            || run.lanes != from
            || run.past_until(now)
            || lanes == 0
            || !run.kinds.is_empty()
        {
            return Err(Error::Resize);
        }
        change.sql().execute(
            "UPDATE run SET lanes = ?2 WHERE id = ?1",
            params![id.0, lanes],
        )?;
        let resized = load(change.sql(), id)?.ok_or(Error::NoSuchRun(id))?;
        change.commit()?;
        tracing::info!(name: "run.resized", run = id.0, from, lanes, "run.resized");
        self.log(OwnerAction::Resize, &[], Some(&run), &resized);
        Ok(resized)
    }

    pub fn keep_stack_lander(&mut self, keeps: bool, now: Timestamp) -> Result<Run, Error> {
        let mut change = self.store.change()?;
        let before = open_run(change.sql())?.ok_or(Error::NoOpenRun)?;
        change.sql().execute(
            "UPDATE run SET stack_lander = ?2 WHERE id = ?1",
            params![before.id.0, keeps],
        )?;
        if keeps {
            let actor = self.acting.name();
            crate::seats::merging_brings_back_the_stack_lander(&mut change, before.id, actor, now)?;
        }
        let run = load(change.sql(), before.id)?.ok_or(Error::NoSuchRun(before.id))?;
        change.commit()?;
        tracing::info!(name: "run.stack_lander_told", run = run.id.0, keeps, kept_before = before.stack_lander, "run.stack_lander_told");
        let action = if keeps {
            OwnerAction::MergeHere
        } else {
            OwnerAction::StopMerging
        };
        self.log(action, &[], Some(&before), &run);
        Ok(run)
    }

    pub fn up(&mut self, up: &Up, now: Timestamp) -> Result<Opened, Error> {
        self.open_or_change(up, None, || now)
    }

    pub fn up_after_a_wait(
        &mut self,
        up: &Up,
        waited: Waited,
        stamp: impl FnOnce() -> Timestamp,
    ) -> Result<Opened, Error> {
        self.open_or_change(up, Some(waited), stamp)
    }

    fn open_or_change(
        &mut self,
        up: &Up,
        waited: Option<Waited>,
        stamp: impl FnOnce() -> Timestamp,
    ) -> Result<Opened, Error> {
        let this_store = ThisStore::of(self.store);
        let mut change = self.store.change()?;
        let now = stamp();
        let found = open_run(change.sql())?;
        if let Some(waited) = waited {
            if let Some(run) = waited.stopped(found.as_ref(), now) {
                return Err(Error::RunStoppedInTheWait(run));
            }
            if let Some(until) = up.until.passed(now) {
                return Err(Error::StopTimePassedInTheWait(until));
            }
        }
        let undid_down = found.as_ref().is_some_and(|run| run.past_until(now));
        let last = match up.like_last {
            None => None,
            Some(read) => {
                let last = last_run(change.sql(), &this_store)?;
                if last.starts_from.id != read {
                    return Err(Error::NoLongerTheLastRun(read));
                }
                Some(last)
            }
        };
        let starts_from = last.as_ref().map(|last| &last.starts_from);
        let held = grants(change.sql())?;
        let AllowedUp { settings, used } =
            up.allowed((found.as_ref(), starts_from), (&self.acting, &held), now)?;
        let only = serde_json::json!(settings.only).to_string();
        let until = settings.until.map(Timestamp::as_millisecond);
        let hours = settings.hours.map(|hours| hours.to_string());
        let queue_cap = settings.queue_cap.map(NonZeroU32::get);
        let grace = grace_millis(settings.grace);
        let kinds = serde_json::json!(settings.kinds).to_string();
        let (id, new) = match &found {
            None => {
                change.sql().execute(
                    "INSERT INTO run (started_at, upped_at, lanes, only_labels, until, grace_ms, lane_kinds, stack_lander, hours, queue_cap, until_empty, mine)
                     VALUES (?1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    params![
                        now.as_millisecond(),
                        settings.lanes,
                        only,
                        until,
                        grace,
                        kinds,
                        settings.stack_lander,
                        hours,
                        queue_cap,
                        settings.until_empty,
                        settings.mine
                    ],
                )?;
                (RunId(change.sql().last_insert_rowid()), true)
            }
            Some(run) => {
                crate::run_finish::call_off(&mut change, run, self.acting.name(), now)?;
                change.sql().execute(
                    "UPDATE run SET upped_at = max(?2, started_at), lanes = ?3, only_labels = ?4,
                       until = ?5, grace_ms = ?6, lane_kinds = ?7, stack_lander = ?8, hours = ?9, queue_cap = ?10,
                       until_empty = ?11, mine = ?12, out_of_work_at = NULL WHERE id = ?1",
                    params![
                        run.id.0,
                        now.as_millisecond(),
                        settings.lanes,
                        only,
                        until,
                        grace,
                        kinds,
                        settings.stack_lander,
                        hours,
                        queue_cap,
                        settings.until_empty,
                        settings.mine
                    ],
                )?;
                if let Some(onto) = &self.onto {
                    crate::run_move::tell(&mut change, run, onto, self.acting.name(), now)?;
                }
                crate::seats::up_brings_back(&mut change, run.id, self.acting.name(), now)?;
                (run.id, false)
            }
        };
        let place = SettingPlace::Run(id);
        let taken_over: Vec<Setting> = last
            .iter()
            .flat_map(|last| last.settings_beside(&up.session_settings))
            .map(|kept| Setting {
                place: place.clone(),
                at: now,
                ..kept.clone()
            })
            .collect();
        let settings_changed = (!up.session_settings.is_empty() || !taken_over.is_empty())
            .then(|| -> Result<SettingsChanged, Error> {
                let before = settings_at(change.sql(), &place)?;
                for setting in &taken_over {
                    keep_setting(change.sql(), setting)?;
                }
                let new = &up.session_settings;
                let changed = write_settings(change.sql(), &self.acting, &place, new, now)?;
                Ok(SettingsChanged { before, ..changed })
            })
            .transpose()?;
        if let Some(variables) = &self.passing {
            keep_started_with(change.sql(), id, variables, settings.grace, &this_store)?;
        }
        let session_settings = settings_at(change.sql(), &place)?;
        let run = load(change.sql(), id)?.ok_or(Error::NoSuchRun(id))?;
        change.commit()?;
        let until = run.until.map(|until| until.to_string());
        let hours = run.hours.map(|hours| hours.to_string());
        if new {
            tracing::info!(
                name: "run.opened",
                run = run.id.0,
                lanes = run.lanes,
                until,
                until_empty = run.until_empty,
                hours,
                queue_cap = run.queue_cap.map(NonZeroU32::get),
                grace_ms = grace_millis(run.grace),
                only = ?run.only,
                mine = run.mine,
                kinds = ?run.kinds,
                stack_lander = run.stack_lander,
                like = up.like_last.map(|last| last.0),
                "run.opened"
            );
        } else {
            tracing::info!(
                name: "run.changed",
                run = run.id.0,
                lanes = run.lanes,
                until,
                until_empty = run.until_empty,
                hours,
                queue_cap = run.queue_cap.map(NonZeroU32::get),
                grace_ms = grace_millis(run.grace),
                only = ?run.only,
                mine = run.mine,
                kinds = ?run.kinds,
                stack_lander = run.stack_lander,
                undid_down,
                "run.changed"
            );
        }
        self.log(OwnerAction::Up, &used, found.as_ref(), &run);
        if let Some(changed) = &settings_changed {
            log_settings_changed(&self.acting, OwnerAction::SetSettings, changed);
        }
        Ok(Opened {
            run,
            new,
            session_settings,
        })
    }

    pub fn down(&mut self, grace: Option<SignedDuration>, now: Timestamp) -> Result<Run, Error> {
        let mut change = self.store.change()?;
        let before = open_run(change.sql())?.ok_or(Error::NoOpenRun)?;
        let downed = before.downed(grace, now);
        crate::run_finish::call_off(&mut change, &before, self.acting.name(), now)?;
        change.sql().execute(
            "UPDATE run SET until = ?2, grace_ms = ?3 WHERE id = ?1",
            params![
                before.id.0,
                downed.until.map(Timestamp::as_millisecond),
                grace_millis(downed.grace)
            ],
        )?;
        let run = load(change.sql(), before.id)?.ok_or(Error::NoSuchRun(before.id))?;
        change.commit()?;
        tracing::info!(
            name: "run.down",
            run = run.id.0,
            until = run.until.map(|until| until.to_string()),
            grace_ms = grace_millis(run.grace),
            grace_ms_before = grace_millis(before.grace),
            "run.down"
        );
        self.log(OwnerAction::Down, &[], Some(&before), &run);
        Ok(run)
    }

    pub fn close(&mut self, seen: &Run, stamp: impl FnOnce() -> Timestamp) -> Result<bool, Error> {
        let mut change = self.store.change()?;
        let now = stamp();
        let closed = change.sql().execute(
            "UPDATE run SET ended_at = max(?2, started_at)
             WHERE id = ?1 AND ended_at IS NULL AND upped_at = ?3 AND lanes = ?4
               AND until IS ?5 AND grace_ms = ?6",
            params![
                seen.id.0,
                now.as_millisecond(),
                seen.upped_at.as_millisecond(),
                seen.lanes,
                seen.until.map(|until| until.as_millisecond()),
                grace_millis(seen.grace)
            ],
        )? == 1;
        if closed {
            crate::left::record(change.sql(), seen, now)?;
            crate::goal_lanes::end_with_their_run(&mut change, seen.id, now)?;
        }
        change.commit()?;
        if closed {
            tracing::info!(name: "run.closed", run = seen.id.0, "run.closed");
        } else {
            tracing::info!(name: "run.not_closed", run = seen.id.0, "run.not_closed: it changed since the keeper read it");
        }
        Ok(closed)
    }

    pub fn move_to_build(
        &mut self,
        seen: &Run,
        build: &os::Build,
        stamp: impl FnOnce() -> Timestamp,
    ) -> Result<Run, Error> {
        let mut change = self.store.change()?;
        let now = stamp();
        let moved = change.sql().execute(
            "UPDATE run SET build = ?2, build_at = max(?3, started_at), build_schema = ?4
             WHERE id = ?1 AND ended_at IS NULL AND build IS NOT ?2",
            params![
                seen.id.0,
                build.hex(),
                now.as_millisecond(),
                store::SCHEMA_VERSION
            ],
        )? == 1;
        if moved {
            crate::run_move::arrive(&mut change, seen.id, build, now)?;
        }
        let run = load(change.sql(), seen.id)?.ok_or(Error::NoSuchRun(seen.id))?;
        change.commit()?;
        if moved {
            tracing::info!(
                name: "run.moved_to_build",
                run = run.id.0,
                build = %build,
                from = seen.build.as_ref().map(|from| from.build.to_string()),
                "run.moved_to_build"
            );
        }
        Ok(run)
    }

    pub fn pass_on(
        &mut self,
        seen: &Run,
        environment_sha256: &str,
        stamp: impl FnOnce() -> Timestamp,
    ) -> Result<Run, Error> {
        let change = self.store.change()?;
        let now = stamp();
        let changed = change.sql().execute(
            "UPDATE run SET environment = ?2, environment_at = max(?3, started_at)
             WHERE id = ?1 AND ended_at IS NULL AND environment IS NOT ?2",
            params![seen.id.0, environment_sha256, now.as_millisecond()],
        )? == 1;
        let run = load(change.sql(), seen.id)?.ok_or(Error::NoSuchRun(seen.id))?;
        change.commit()?;
        if changed {
            tracing::info!(
                name: "run.environment_changed",
                run = run.id.0,
                environment = environment_sha256,
                from = seen.environment.as_ref().map(|from| from.sha256.as_str()),
                "run.environment_changed"
            );
        }
        Ok(run)
    }

    pub fn do_not_count_with_cause(
        &mut self,
        unit: UnitId,
        attempt: u32,
        why: &str,
        cause: crate::Cause,
        now: Timestamp,
    ) -> Result<bool, Error> {
        self.not_counted_for(unit, attempt, why, None, cause, now)
    }
    pub fn do_not_count(
        &mut self,
        unit: UnitId,
        attempt: u32,
        why: &str,
        now: Timestamp,
    ) -> Result<bool, Error> {
        self.not_counted_for(unit, attempt, why, None, crate::Cause::Unclassified, now)
    }

    pub fn hand_back_for_another_build(
        &mut self,
        unit: UnitId,
        attempt: u32,
        why: &str,
        build: &str,
        now: Timestamp,
    ) -> Result<bool, Error> {
        self.not_counted_for(
            unit,
            attempt,
            why,
            Some(build),
            crate::Cause::AnotherBuild,
            now,
        )
    }

    fn not_counted_for(
        &mut self,
        unit: UnitId,
        attempt: u32,
        why: &str,
        build: Option<&str>,
        cause: crate::Cause,
        now: Timestamp,
    ) -> Result<bool, Error> {
        let change = self.store.change()?;
        let written = mark_not_counted(change.sql(), unit, attempt, why, build, now)?;
        if written && cause != crate::Cause::Unclassified {
            change.sql().execute(
                "INSERT INTO meta(key,value) VALUES (?1,?2)",
                params![cause_key(unit, attempt), serde_json::to_string(&cause)?],
            )?;
        }
        change.commit()?;
        if written {
            log_not_counted(unit, attempt, why);
        }
        Ok(written)
    }
}

fn cause_key(unit: UnitId, attempt: u32) -> String {
    format!("pending_cause/{unit}/{attempt}")
}

pub(crate) fn take_cause(
    conn: &Connection,
    unit: UnitId,
    attempt: u32,
) -> Result<Option<crate::Cause>, Error> {
    let saved: Option<String> = conn
        .prepare_cached("DELETE FROM meta WHERE key = ?1 RETURNING value")?
        .query_row([cause_key(unit, attempt)], |row| row.get(0))
        .optional()?;
    Ok(saved.as_deref().map(serde_json::from_str).transpose()?)
}

pub fn handed_back_by(
    conn: &Connection,
    unit: UnitId,
    attempt: u32,
) -> Result<Option<String>, Error> {
    Ok(conn
        .prepare_cached("SELECT build FROM attempt_not_counted WHERE unit = ?1 AND attempt = ?2")?
        .query_row(params![unit.0, attempt], |row| row.get(0))
        .optional()?
        .flatten())
}

pub(crate) fn mark_not_counted(
    conn: &Connection,
    unit: UnitId,
    attempt: u32,
    why: &str,
    build: Option<&str>,
    now: Timestamp,
) -> Result<bool, Error> {
    Ok(conn.execute(
        "INSERT INTO attempt_not_counted (unit, attempt, why, at, build) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (unit, attempt) DO NOTHING",
        params![unit.0, attempt, why, now.as_millisecond(), build],
    )? == 1)
}

pub(crate) fn count_after_all(conn: &Connection, unit: UnitId, attempt: u32) -> Result<(), Error> {
    let not_counted = conn.execute(
        "DELETE FROM attempt_not_counted WHERE unit = ?1 AND attempt = ?2",
        params![unit.0, attempt],
    )?;
    if not_counted > 0 {
        tracing::info!(
            name: "unit.attempt_counted_after_all",
            unit = unit.0,
            attempt,
            "unit.attempt_counted_after_all"
        );
    }
    Ok(())
}

pub(crate) fn log_not_counted(unit: UnitId, attempt: u32, why: &str) {
    tracing::info!(
        name: "unit.attempt_not_counted",
        unit = unit.0,
        attempt,
        why,
        "unit.attempt_not_counted"
    );
}

pub(crate) fn grace_millis(grace: SignedDuration) -> i64 {
    i64::try_from(grace.as_millis()).unwrap_or(i64::MAX).max(0)
}

pub fn not_counted(conn: &Connection, unit: UnitId, attempt: u32) -> Result<Option<String>, Error> {
    Ok(conn
        .prepare_cached("SELECT why FROM attempt_not_counted WHERE unit = ?1 AND attempt = ?2")?
        .query_row(params![unit.0, attempt], |row| row.get(0))
        .optional()?)
}

pub fn counted_attempts(conn: &Connection, unit: UnitId, attempt: u32) -> Result<u32, Error> {
    let not: i64 = conn
        .prepare_cached(
            "SELECT count(*) FROM attempt_not_counted WHERE unit = ?1 AND attempt <= ?2",
        )?
        .query_row(params![unit.0, attempt], |row| row.get(0))?;
    Ok(attempt.saturating_sub(u32::try_from(not).unwrap_or(u32::MAX)))
}

pub(crate) fn last_requeued_attempt(conn: &Connection, unit: UnitId) -> Result<u32, Error> {
    Ok(conn
        .prepare_cached(
            "SELECT coalesce(max(json_extract(detail, '$.attempt')), 0) FROM transition
         WHERE machine = 'unit' AND subject = ?1 AND event = 'requeue'",
        )?
        .query_row(params![unit.0], |row| row.get(0))?)
}

pub fn sessions_since_requeue(conn: &Connection, unit: UnitId) -> Result<u32, Error> {
    let started: i64 = conn.prepare_cached("SELECT count(*) FROM effect WHERE unit = ?1 AND kind IN ('session', 'review')
         AND NOT (kind = 'review' AND json_extract(input, '$.continues') IS NOT NULL) AND attempt > ?4
         AND NOT (kind = 'session' AND coalesce(json_extract(result, '$.lost_tools'), 0)) AND NOT EXISTS (
           SELECT 1 FROM (SELECT ?2 AS ended UNION ALL SELECT ?3)
           WHERE substr(coalesce(json_extract(result, '$.how'), json_extract(result, '$.why'), ''), 1, length(ended)) = ended
         )")?.query_row(
        params![
            unit.0,
            crate::PROGRAM_MISSING_ENDED,
            format!("{}: {}", crate::USAGE_LIMIT_ENDED, crate::STILL_REFUSED),
            last_requeued_attempt(conn, unit)?
        ],
        |row| row.get(0),
    )?;
    Ok(u32::try_from(started).unwrap_or(u32::MAX))
}

pub fn median_finished_attempt(
    conn: &Connection,
    kind: &str,
) -> Result<Option<SignedDuration>, Error> {
    let mut lengths: Vec<i64> = conn
        .prepare_cached(
            "SELECT ended.at - claimed.at - (
               SELECT coalesce(sum(resumed.at - suspended.at), 0) FROM transition AS suspended
               JOIN transition AS resumed ON resumed.id = (
                 SELECT min(id) FROM transition AS later
                 WHERE later.machine = 'unit' AND later.subject = suspended.subject
                   AND later.event = 'resume' AND later.id > suspended.id
               )
               WHERE suspended.machine = 'unit' AND suspended.subject = claimed.subject
                 AND suspended.event = 'suspend'
                 AND json_extract(suspended.detail, '$.attempt') = json_extract(claimed.detail, '$.attempt')
             ) FROM transition AS claimed
             JOIN unit ON unit.id = claimed.subject
             JOIN transition AS ended ON ended.machine = 'unit' AND ended.subject = claimed.subject
               AND ended.from_state = 'claimed' AND ended.event IN ('finish', 'hand_off')
               AND json_extract(ended.detail, '$.attempt') = json_extract(claimed.detail, '$.attempt')
             WHERE claimed.machine = 'unit' AND claimed.event = 'claim' AND unit.kind = ?1",
        )?
        .query_map(params![kind], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    if lengths.is_empty() {
        return Ok(None);
    }
    lengths.sort_unstable();
    let middle = lengths.len() / 2;
    let median = if lengths.len().is_multiple_of(2) {
        lengths[middle - 1] / 2 + lengths[middle] / 2
    } else {
        lengths[middle]
    };
    Ok(Some(SignedDuration::from_millis(median.max(0))))
}

pub fn lane_claims_since(conn: &Connection, since: Timestamp) -> Result<u32, Error> {
    let claims: Vec<(String, u32)> = conn
        .prepare_cached(
            "SELECT actor, count(*) FROM transition
             WHERE machine = 'unit' AND event = 'claim' AND at >= ?1 GROUP BY actor",
        )?
        .query_map(params![since.as_millisecond()], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<Result<_, _>>()?;
    Ok(claims
        .iter()
        .filter(|(actor, _)| lane_of_holder(actor).is_some())
        .map(|(_, count)| count)
        .sum())
}

pub fn queued_kinds(conn: &Connection) -> Result<Vec<String>, Error> {
    Ok(conn
        .prepare_cached("SELECT DISTINCT kind FROM unit WHERE state = 'queued' ORDER BY kind")?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

const RUN_COLUMNS: &str = "id, started_at, lanes, only_labels, until, grace_ms, ended_at, upped_at, lane_kinds, build, build_at, build_schema, stack_lander, environment, environment_at, hours, queue_cap, moving_to, moving_since, until_empty, out_of_work_at, finishing_since, finish_by, finished_at, mine";

pub fn open_run(conn: &Connection) -> Result<Option<Run>, Error> {
    let id: Option<i64> = conn
        .prepare_cached("SELECT id FROM run WHERE ended_at IS NULL")?
        .query_row([], |row| row.get(0))
        .optional()?;
    match id {
        None => Ok(None),
        Some(id) => load(conn, RunId(id)),
    }
}

pub fn last_ended_run(conn: &Connection) -> Result<Option<RunId>, Error> {
    Ok(conn
        .prepare_cached("SELECT id FROM run WHERE ended_at IS NOT NULL ORDER BY id DESC LIMIT 1")?
        .query_row([], |row| row.get(0).map(RunId))
        .optional()?)
}

pub(crate) fn load(conn: &Connection, id: RunId) -> Result<Option<Run>, Error> {
    let Some(found) = conn
        .prepare_cached(&format!("SELECT {RUN_COLUMNS} FROM run WHERE id = ?1"))?
        .query_row(params![id.0], read)
        .optional()?
    else {
        return Ok(None);
    };
    let mut run = found?;
    crate::seats::read_into(conn, &mut run)?;
    crate::goal_lanes::read_into(conn, &mut run)?;
    Ok(Some(run))
}

fn read(row: &Row<'_>) -> rusqlite::Result<Result<Run, Error>> {
    let id = RunId(row.get(0)?);
    let started_at: i64 = row.get(1)?;
    let lanes: i64 = row.get(2)?;
    let only: String = row.get(3)?;
    let until: Option<i64> = row.get(4)?;
    let grace: i64 = row.get(5)?;
    let ended_at: Option<i64> = row.get(6)?;
    let upped_at: i64 = row.get(7)?;
    let kinds: String = row.get(8)?;
    let build: Option<String> = row.get(9)?;
    let build_at: Option<i64> = row.get(10)?;
    let build_schema: Option<i64> = row.get(11)?;
    let stack_lander: bool = row.get(12)?;
    let environment: Option<String> = row.get(13)?;
    let environment_at: Option<i64> = row.get(14)?;
    let hours: Option<String> = row.get(15)?;
    let queue_cap: Option<i64> = row.get(16)?;
    let moving_to: Option<String> = row.get(17)?;
    let moving_since: Option<i64> = row.get(18)?;
    let until_empty: bool = row.get(19)?;
    let out_of_work_at: Option<i64> = row.get(20)?;
    let finishing_since: Option<i64> = row.get(21)?;
    let finish_by: Option<i64> = row.get(22)?;
    let finished_at: Option<i64> = row.get(23)?;
    let mine: bool = row.get(24)?;
    Ok((|| {
        Ok(Run {
            id,
            started_at: corrupt_time(id, "started_at", started_at)?,
            upped_at: corrupt_time(id, "upped_at", upped_at)?,
            lanes: corrupt_count(id, "lanes", lanes)?,
            only: serde_json::from_str(&only).map_err(|_| Error::CorruptRun {
                id,
                column: "only_labels",
                value: only.clone(),
            })?,
            mine,
            kinds: serde_json::from_str(&kinds).map_err(|_| Error::CorruptRun {
                id,
                column: "lane_kinds",
                value: kinds.clone(),
            })?,
            stack_lander,
            until: until
                .map(|until| corrupt_time(id, "until", until))
                .transpose()?,
            until_empty,
            out_of_work_at: out_of_work_at
                .map(|at| corrupt_time(id, "out_of_work_at", at))
                .transpose()?,
            finish: finishing_since
                .map(|since| {
                    Ok::<_, Error>(RunFinish {
                        since: corrupt_time(id, "finishing_since", since)?,
                        by: finish_by
                            .map(|by| corrupt_time(id, "finish_by", by))
                            .transpose()?,
                        finished_at: finished_at
                            .map(|at| corrupt_time(id, "finished_at", at))
                            .transpose()?,
                    })
                })
                .transpose()?,
            hours: hours
                .map(|hours| {
                    hours.parse().map_err(|_| Error::CorruptRun {
                        id,
                        column: "hours",
                        value: hours,
                    })
                })
                .transpose()?,
            queue_cap: queue_cap
                .map(|cap| {
                    corrupt_count(id, "queue_cap", cap).and_then(|count| {
                        NonZeroU32::new(count).ok_or_else(|| Error::CorruptRun {
                            id,
                            column: "queue_cap",
                            value: cap.to_string(),
                        })
                    })
                })
                .transpose()?,
            grace: SignedDuration::from_millis(grace),
            ended_at: ended_at
                .map(|ended| corrupt_time(id, "ended_at", ended))
                .transpose()?,
            left_down: BTreeMap::new(),
            retrying: BTreeMap::new(),
            restarts: BTreeMap::new(),
            goal_lanes: Vec::new(),
            build: match (build, build_at) {
                (Some(build), Some(since)) => Some(RunBuild {
                    build: os::Build::parse(&build).ok_or_else(|| Error::CorruptRun {
                        id,
                        column: "build",
                        value: build.clone(),
                    })?,
                    since: corrupt_time(id, "build_at", since)?,
                    schema: build_schema,
                }),
                _ => None,
            },
            moving: match (moving_to, moving_since) {
                (Some(to), Some(since)) => Some(RunMove {
                    to: os::Build::parse(&to).ok_or_else(|| Error::CorruptRun {
                        id,
                        column: "moving_to",
                        value: to.clone(),
                    })?,
                    since: corrupt_time(id, "moving_since", since)?,
                }),
                _ => None,
            },
            environment: match (environment, environment_at) {
                (Some(sha256), Some(since)) => Some(RunEnvironment {
                    sha256,
                    since: corrupt_time(id, "environment_at", since)?,
                }),
                _ => None,
            },
        })
    })())
}

pub(crate) fn corrupt_count(id: RunId, column: &'static str, value: i64) -> Result<u32, Error> {
    u32::try_from(value).map_err(|_| Error::CorruptRun {
        id,
        column,
        value: value.to_string(),
    })
}

pub(crate) fn corrupt_time(id: RunId, column: &'static str, ms: i64) -> Result<Timestamp, Error> {
    Timestamp::from_millisecond(ms).map_err(|_| Error::CorruptRun {
        id,
        column,
        value: ms.to_string(),
    })
}

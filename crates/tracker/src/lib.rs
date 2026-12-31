#![deny(clippy::print_stdout, clippy::print_stderr)]

mod acting;
mod added;
mod ahead;
mod as_of;
mod attempts_left;
mod attendance;
mod before_attempt;
mod blocked;
mod branch_turns;
mod branches;
mod brought;
mod carried;
mod check_by_eye;
mod checks;
mod children;
mod come_to;
mod conflicts_again;
mod edits;
mod effort;
mod end_value;
mod error;
mod exemptions;
mod failed_stacks;
mod fences;
mod find;
mod first_looks;
mod flaky_tests;
mod goal_lanes;
mod grants;
mod held_by_level;
mod held_watch;
mod hours;
mod incidents;
mod keeper_watch;
mod labels;
mod lander_takes;
mod landing_watch;
mod landings;
mod lane_waits;
mod last_looks;
mod last_run;
mod latest_moves;
mod left;
mod left_running;
mod lengths;
mod made_like;
mod manager_watch;
mod message_about;
mod messages;
mod named_in_sessions;
mod needs;
mod news;
mod opened_sessions;
mod out_of_work;
mod outside;
mod over_budget;
mod overload_watch;
mod parked_issues;
mod plan;
mod planned_commands;
mod play;
mod priorities;
mod probes;
mod question_defaults;
mod questions;
mod queue_cap;
mod queued_drops;
mod quiet_hours;
mod replies;
mod requeues;
mod restored;
mod run_finish;
mod run_move;
mod runs;
mod schedule;
mod scope_seats;
mod seats;
mod session_settings;
mod session_used;
mod settled;
mod started_at;
mod take_unit;
mod told_messages;
mod types;
mod undoes;
mod units_of_issue;
mod wait_input;
mod waits;
mod when;
mod wishes;

use std::collections::BTreeSet;
use std::num::NonZeroU32;
use std::str::FromStr;

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::unit::{
    Event, State, after_refusal, holds_a_candidate, is_called_off, is_held,
    leaves_the_unit_where_it_is,
};
use rusqlite::{Connection, OptionalExtension, Row, named_params, params};
use serde::Deserialize;
use serde_json::{Value, json};
use store::{Change, Store};

use crate::acting::{Stood, UnitStood, log_owner_action};
use crate::attempts_left::{ATTEMPTS, event_after_attempt};
use crate::grants::drop_grants_used;
use crate::held_by_level::NOT_HELD_BY_LEVEL;
use crate::labels::set_labels;
use crate::lander_takes::{NOT_ON_A_BROKEN_BASE, TAKES, TakesParams};
use crate::needs::{CLAIMABLE, OPEN_TO_LANES, WAITING_ON_BROKEN_BASE};
use crate::run_move::held_for_a_move;
use crate::waits::{moving_without_the_owner, waiting_taken};

pub use crate::acting::{
    Acting, HoldChanged, LimitChanged, NO_STOP_TIME, OWNER_ACTED_EVENT, OwnerAction, RepairNoted,
    log_hold_changed, log_limit_changed, log_repair_noted,
};
pub use crate::attempts_left::{AttemptsLeft, CountedSince};
pub use crate::attendance::{
    Attendance, Attended, Attends, OverseerWait, UNATTENDED_AFTER, attended, superseded_by,
};
pub use crate::before_attempt::{BeforeAttempt, EndedAttempt, before_attempt};
pub use crate::blocked::{Above, Blocker, StuckUnit, Tried, WaitGraph, WaitsBy, stuck_units};
pub use crate::branch_turns::{BranchTurns, Turn, TurnAsked, TurnId};
pub use crate::branches::{
    BRANCH_PREFIX, KEY_CLASHING_WITH_STORE_UNITS, STORE_UNIT_WORD, branch_from_key,
    branch_in_store, branch_of, branch_owners, branch_tag,
};
pub use crate::brought::{Brought, brought_at, unit_of_each_brought_head};
pub use crate::carried::{
    CarriedUnit, LANDING_PUSH_STEP, Settles, becomes, bring_back_seats, carried_unit,
    last_pull_request, live_job_tags, log_moved_back, recorded_pull_requests, settle_carried,
    state_in_the_kept_store,
};
pub use crate::check_by_eye::{AnsweredByEye, AskedByEye};
pub use crate::checks::{
    CheckVerdict, CommitTree, LatestCheck, NoVerdictRun, OnTree, RunOnTree, RunUnderKey,
    VerdictRun, verdict_at_commit,
};
pub use crate::children::{
    ADD_UNIT_STEP, AddUnitInput, Child, Filed, Parent, children, file_child, parent_of,
};
pub use crate::come_to::{ComeTo, come_to};
pub use crate::edits::{EarlierText, Edited, NewText};
pub use crate::effort::{Effort, UnknownEffort};
pub use crate::end_value::{
    DEEPEST_END_VALUE_LEVELS, EndValue, HandedValue, LARGEST_END_VALUE_BYTES, ValueMisfit,
    ValueRefused,
};
pub use crate::error::Error;
pub use crate::exemptions::{Exemption, exemptions};
pub use crate::failed_stacks::{FailedCheck, FailedStack, FailedStacks, last_failed_stack};
pub use crate::fences::{Fence, FencePullRequest, NewFence, fence_of, pull_requests_beside_claim};
pub use crate::find::{Found, Place, Search, Subject, Where};
pub use crate::first_looks::{
    Content, FirstLook, FirstLookId, FirstLooks, FoundChanged, Looked, first_look,
    found_any_changed, found_changed, trees_looked_at,
};
pub use crate::flaky_tests::{FlakyTest, PassingOutput, TOLD_AGAIN_AFTER};
pub use crate::goal_lanes::{
    GOAL_SEATS_FROM, Goal, GoalLane, GoalSeat, NewGoal, NewGoalLane, Reading, check_goal,
    goal_lanes_of, is_goal_seat,
};
pub use crate::grants::{Grant, Grantable, NotGranted, grants_used};
pub use crate::held_by_level::{HeldByLevel, PassedOverForLevel};
pub use crate::held_watch::HELD_LONG;
pub use crate::hours::{ClaimHours, Closed, Hours};
pub use crate::incidents::{INCIDENT_GAP, IncidentUnit};
pub use crate::keeper_watch::{KEEPER_PREFIX, KeeperTold, KeeperWatch};
pub use crate::lander_takes::{HandedToALander, LanderTakes, handed_to_a_lander, scopes_to_land};
pub use crate::landing_watch::{LandingWatch, StalledLanding, stalled_landing};
pub use crate::landings::{LandingStep, landings, unanswered_pushes};
pub use crate::lane_waits::{
    BuildWait, LEFT_UNDER_LEVEL, LaneWait, LaneWaitId, LaneWaits, PROGRAM_MISSING_ENDED, RoomWait,
    STILL_REFUSED, USAGE_LIMIT_ENDED, WaitsOn, lane_waits_during, open_lane_waits, pauses_started,
    waits_of_every_lane_during,
};
pub use crate::last_looks::{
    LastLook, LastLookId, LastLooks, Left, LeftBy, LeftChanged, last_look, left_changed, left_jobs,
};
pub use crate::last_run::{LastRun, PassedVariables};
pub use crate::left_running::LeftRunning;
pub use crate::lengths::{LAST_FINISHED, LEAST_FINISHED};
pub use crate::manager_watch::{ManagerWatch, SlowManagerTold};
pub use crate::messages::{
    Due, FIRST_MESSAGE_PAUSE, HandedOver, LONGEST_MESSAGE_PAUSE, Message, MessageId, MessageKind,
    MessageOption, Messages, MessagesNotTaken, REFUSAL_FORGOTTEN, messages_not_taken, pause_after,
    units_whose_questions_it_tells,
};
pub use crate::named_in_sessions::AlsoNamed;
pub use crate::news::{
    BrokenAt, Cursor, LANDER_SEAT, LONG_FOLDER_WAIT, LONG_WAIT, LandedUnit, News, NewsItem,
    NewsKind, NewsReader, NewsSources, NotAsOf, SETTLED_AFTER, SIGN_IN_REFUSED, Tier,
    broken_branch, failing_checks, landed_since, last_run_start, news, news_up_to, run_start_as_of,
};
pub use crate::opened_sessions::{
    Identity, OpenedSession, OpenedSessionId, OpenedSessions, Reached, ReachedBy,
    SEEN_WRITTEN_EVERY, SILENT_AFTER, ServerWas, opened_session, opened_session_of,
    opened_sessions, other_session_running_in_its_thread, session_that_started, sessions_held_open,
    sessions_of_process,
};
pub use crate::out_of_work::{Look, OUT_OF_WORK_AFTER, why_it_stops};
pub use crate::outside::{Outside, UnderKey, last_unit_under, under_key};
pub use crate::over_budget::{BudgetOutput, OVER_AS_LONG_AS_SEEN_WITHIN};
pub use crate::overload_watch::{
    LOAD_READ_EVERY, LOAD_READINGS_KEPT, LOAD_SHOWN_OVER, Load, LoadOver, LoadReading, Overload,
    OverloadWatch, load_over, load_readings, overload,
};
pub use crate::parked_issues::{ParkedIssue, UnitOrParkedIssue, parked_issues};
pub use crate::plan::{
    DEFAULT_KIND, PLAN_NAME_RULE, PlanEntry, PlanFault, PlanNeed, PlannedNeed, PlannedUnit,
};
pub use crate::planned_commands::{
    NotRun, PlannedCommand, PlannedCommands, RUNS_LATE_BY_LESS_THAN, SettledCommand, too_late,
};
pub use crate::priorities::{ClosedIssue, KeptPriority, NewPriority, Prioritized, kept_priorities};
pub use crate::probes::{
    NextLook, OWNER_PR_PROBE, OWNER_PROBE_PREFIX, Probe, ProbeCheck, ProbeFn, ProbeRan, Probes,
    Probing, RequestedAction, STILL_BEING_ASKED, nothing_reported_since, refuse_unregistered,
    waits_on_the_owner,
};
pub use crate::question_defaults::log_time_changed_by_asker;
pub use crate::questions::{
    Asked, QuestionChange, Recipient, Sought, answers, ask_in_session, asked_in, asked_of,
    check_resolution, insert_question, load_question, log_question_added, past_answers,
    plain_question, question_approver, question_changes, record_question_comments,
    record_question_recipient, same_question,
};
pub use crate::queue_cap::{NewQueueCap, QueueCap};
pub use crate::queued_drops::QueuedDrop;
pub use crate::quiet_hours::{QuietHours, RINGS_ANYWAY};
pub use crate::replies::{Replies, replies_read_up_to, take_replies};
pub use crate::requeues::Requeued;
pub use crate::restored::{HandedBack, settle_restored};
pub use crate::run_finish::{InFlight, RunFinish, ToFinish};
pub use crate::run_move::{Onto, ReplayedUpTo, RunMove};
pub use crate::runs::open_run as open_run_in;
pub use crate::runs::{
    AllowedUp, DEFAULT_GRACE, LANE_HOLDER_PREFIX, LaneKinds, LeftDown, Only, Opened, Run, RunBuild,
    RunEnvironment, RunId, RunSettings, RunSpan, Runs, StopTime, StopsClaiming, Up, Waited,
    counted_attempts, handed_back_by, lane_claims_since, lane_holder, lane_of_holder,
    last_ended_run, median_finished_attempt, not_counted, queued_kinds, sessions_since_requeue,
};
pub use crate::schedule::{
    Every, SCHEDULE_NAME_RULE, Schedule, ScheduleRow, TakenRun, is_schedule_name,
};
pub use crate::scope_seats::{
    SCOPE_SEATS_FROM, SHARED_SCOPE, STACK_LANDER_SEAT, ScopeSeats, lander_holder,
};
pub use crate::seats::{FIRST_PAUSE, LONGEST_PAUSE, Restart, RestartsAsked, Retrying};
pub use crate::session_settings::{
    ClearedSettings, DEFAULT_WORKER, NewSetting, SessionSettings, SetFor, Setting, SettingPlace,
    SettingValue, SettingsChanged, keep_started_with, pause_setting, pause_settings,
    refuse_bad_settings, session_settings, settings_in_force, started_with, worker_setting,
};
pub use crate::session_used::{SessionUsed, UnitUsed, keep_session_used, used_since_requeue};
pub use crate::settled::{ItsLanding, SetAsideOpened, last_tries_to_land, set_aside_opened};
pub use crate::started_at::{
    FollowsSettings, ModelAndEffort, NextDiffers, StartedAt, Stated, StatedBy, keep_started_at,
    started_at,
};
pub use crate::take_unit::NotTaken;
pub use crate::told_messages::{
    GivenIn, GivenTo, LONGEST_MESSAGE_BYTES, ToSession, ToldMessage, ToldMessages, check_message,
    told_messages,
};
pub use crate::types::{
    Answer, AskedBy, Asking, Candidate, CandidateId, Cause, Claim, EVERY_LABEL, Ensured,
    GithubReply, HandOff, JOB_PREFIX, LABEL_NAME_RULE, LabelChange, LabelFilter, Need, Needed,
    NewQuestion, NewUnit, OPTION_KEY_RULE, On, PROBE_NAME_RULE, PROBE_PREFIX, PayloadMisfit,
    Probed, QUESTION_NAME_RULE, QUESTION_PREFIX, Question, QuestionId, QuestionOption, QuestionRef,
    QueueHeld, QueuePlace, Reply, Resolution, Resolved, Settled, TIME_PREFIX, Taken, TakesDefault,
    Transition, Unit, UnitId, Wait, is_commit_id, is_label_name, is_option_key, is_probe_name,
    is_question_name, is_spelled_as_no_unit,
};
pub use crate::undoes::newest_undo_of_each;
pub use crate::units_of_issue::{
    IssuePeople, UnitOfIssue, has_issue_claim, issue_people_at, units_of_issue,
};
pub use crate::waits::{
    LastLanding, Resume, StalledIn, Standing, Stands, UNREAD_WAIT, WAIT_STEP, WaitInput, Waiting,
    WaitingSince, Woke, jobs_waited_for, landed_commit, last_landing, refuse_wait_cycle,
    resolve_wait, wait_of, waiting_since,
};
pub use crate::when::{ClaimRules, Foreseen, Together, UnitForeseen, When};
pub use crate::wishes::{FiledAs, Wish};

pub const DEFAULT_MAX_ATTEMPTS: u32 = 3;
pub const DEFAULT_MAX_REFUSALS: u32 = 3;
pub const DEFAULT_MAX_PUT_BACKS: u32 = 3;
pub const DEFAULT_QUEUE_CAP: u32 = 10;
pub const TRACKER_ACTOR: &str = "tracker";
pub const LANDER_ACTOR: &str = "lander";
pub const STACK_LANDER_ACTOR: &str = "stack-lander";
pub const KEEPER_ACTOR: &str = "keeper";
pub const OWNER_ACTOR: &str = "owner";
pub const FACTORY_ACTOR: &str = "factory";
pub const TIMER_ACTOR: &str = "timer";
pub const LEASE_EXPIRED: &str = "lease expired";
pub const LANE_GONE: &str =
    "its lane was gone before the attempt ended, which says nothing about the work";
pub const LAPSED_WHILE_CALLED_OFF: &str =
    "its lane was gone before it had stopped the attempt that was called off";
pub const MAX_LAPSED_IN_A_ROW: usize = 3;

pub fn actor_in_words(actor: &str) -> &str {
    match actor {
        OWNER_ACTOR => "the operator",
        name => name,
    }
}

pub struct Tracker<'store> {
    store: &'store mut Store,
    max_attempts: u32,
    max_refusals: u32,
    max_put_backs: u32,
    queue_cap: QueueCap,
    labels: LabelFilter,
    too_long: Vec<String>,
    fenced_keys: Option<String>,
    only_kinds: Option<String>,
    only_units: Option<Vec<UnitId>>,
    works_on: Option<os::Build>,
    takes_parked_issues: bool,
    held_by_level: HeldByLevel,
    brings: Option<Brought>,
    issue_people: Option<IssuePeople>,
    acting: Acting,
}

struct Hold {
    holder: String,
    until: Timestamp,
}

enum Keeps {
    Cause(Cause),
    Nothing,
    Lease(Hold),
    Issue(Hold, IssuePeople),
    Candidate(CandidateId),
    Attempts(NonZeroU32),
    Value(EndValue),
}

impl Keeps {
    fn claim(holder: &str, until: Timestamp, people: Option<IssuePeople>) -> Self {
        let hold = Hold {
            holder: holder.to_owned(),
            until,
        };
        match people {
            Some(people) => Self::Issue(hold, people),
            None => Self::Lease(hold),
        }
    }
}

impl<'store> Tracker<'store> {
    pub fn new(store: &'store mut Store) -> Tracker<'store> {
        Tracker {
            store,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            max_refusals: DEFAULT_MAX_REFUSALS,
            max_put_backs: DEFAULT_MAX_PUT_BACKS,
            queue_cap: QueueCap::Factorys(DEFAULT_QUEUE_CAP),
            labels: LabelFilter::default(),
            too_long: Vec::new(),
            fenced_keys: None,
            only_kinds: None,
            only_units: None,
            works_on: None,
            takes_parked_issues: false,
            held_by_level: HeldByLevel::default(),
            brings: None,
            issue_people: None,
            acting: Acting::default(),
        }
    }

    pub fn acting(mut self, acting: &Acting) -> Tracker<'store> {
        self.acting = acting.clone();
        self
    }

    pub fn with_fenced_keys(mut self, prefix: &str) -> Tracker<'store> {
        self.fenced_keys = Some(prefix.to_owned());
        self
    }

    pub fn with_only_kinds(mut self, kinds: Option<&[String]>) -> Tracker<'store> {
        self.only_kinds = kinds.map(|kinds| json!(kinds).to_string());
        self
    }

    pub fn with_only_units(mut self, units: Option<&[UnitId]>) -> Tracker<'store> {
        self.only_units = units.map(<[UnitId]>::to_vec);
        self
    }

    pub fn working_on(mut self, build: Option<os::Build>) -> Tracker<'store> {
        self.works_on = build;
        self
    }

    pub fn with_parked_issues(mut self, takes_them: bool) -> Tracker<'store> {
        self.takes_parked_issues = takes_them;
        self
    }

    fn only_units(&self) -> Option<String> {
        self.only_units
            .as_ref()
            .map(|units| json!(units).to_string())
    }

    pub fn queued_unfenced(&self, prefix: &str, now: Timestamp) -> Result<Vec<Unit>, Error> {
        let held = self.held_by_level.units_held(self.store.sql()?)?;
        let (only, not) = label_params(&self.labels);
        let too_long = json!(self.too_long).to_string();
        let rows: Vec<UnitRow> = self
            .store
            .sql()?
            .prepare_cached(&format!(
                "SELECT {UNIT_COLUMNS} FROM unit WHERE {CLAIMABLE} AND {TAKEN} AND {OF_KINDS} AND {OF_UNITS} AND {FITS} AND {NOT_HELD_BY_LEVEL} AND {UNFENCED_UNDER} ORDER BY {QUEUE_ORDER}"
            ))?
            .query_map(
                named_params! {":only": only, ":not": not, ":too_long": too_long, ":now": now.as_millisecond(), ":fenced": prefix, ":kinds": self.only_kinds, ":units": self.only_units(), ":held_by_level": held},
                UnitRow::read,
            )?
            .collect::<Result<_, _>>()?;
        rows.into_iter().map(UnitRow::into_unit).collect()
    }

    pub fn with_too_long(mut self, kinds: Vec<String>) -> Tracker<'store> {
        self.too_long = kinds;
        self
    }

    pub fn with_labels(mut self, labels: LabelFilter) -> Tracker<'store> {
        self.labels = labels;
        self
    }

    pub fn with_max_refusals(mut self, max_refusals: u32) -> Tracker<'store> {
        self.max_refusals = max_refusals;
        self
    }

    pub fn with_max_put_backs(mut self, max_put_backs: u32) -> Tracker<'store> {
        self.max_put_backs = max_put_backs;
        self
    }

    pub fn with_queue_cap(mut self, queue_cap: impl Into<QueueCap>) -> Tracker<'store> {
        self.queue_cap = queue_cap.into();
        self
    }

    pub fn with_max_attempts(mut self, max_attempts: u32) -> Tracker<'store> {
        self.max_attempts = max_attempts;
        self
    }

    pub fn max_attempts(&self) -> u32 {
        self.max_attempts
    }

    fn begin(&mut self) -> Result<Change<'_>, Error> {
        Ok(self.store.change()?)
    }

    pub fn add(
        &mut self,
        title: &str,
        body: &str,
        kind: &str,
        now: Timestamp,
    ) -> Result<UnitId, Error> {
        self.add_unit(
            &NewUnit {
                title,
                body,
                kind,
                ..NewUnit::default()
            },
            now,
        )
    }

    pub fn expire(
        &mut self,
        now: Timestamp,
        gone: &dyn Fn(&str) -> bool,
    ) -> Result<Vec<Unit>, Error> {
        let max_attempts = self.max_attempts;
        let mut change = self.begin()?;
        let lapsed: Vec<(i64, i64, Option<String>)> = change
            .sql()
            .prepare_cached(
                &format!("SELECT id, attempt, holder FROM unit WHERE {HELD} AND lease_until <= ?1 ORDER BY id"),
            )?
            .query_map(params![now.as_millisecond()], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?
            .collect::<Result<_, _>>()?;
        let mut expired = Vec::new();
        let mut gone_attempts = Vec::new();
        let mut forgotten = Vec::new();
        for (id, attempt, holder) in lapsed {
            if !holder.as_deref().is_none_or(gone) {
                tracing::info!(
                    name: "unit.lapsed_holder_alive",
                    machine = State::NAME,
                    id,
                    attempt,
                    holder,
                    "unit.lapsed_holder_alive"
                );
                continue;
            }
            let id = UnitId(id);
            let attempt = count(id, "attempt", attempt)?;
            let lapsed_unit = load(change.sql(), id)?;
            if let Some(ended) = settle_called_off(
                &mut change,
                &lapsed_unit,
                TRACKER_ACTOR,
                LAPSED_WHILE_CALLED_OFF,
                now,
            )? {
                expired.push(ended);
                continue;
            }
            if runs::mark_not_counted(change.sql(), id, attempt, LANE_GONE, None, now)? {
                gone_attempts.push((id, attempt));
            }
            let event = match event_after_attempt(change.sql(), id, attempt, max_attempts)? {
                Event::Escalate => Event::Escalate,
                _ => Event::Expire,
            };
            let unit = apply(
                &mut change,
                id,
                event,
                TRACKER_ACTOR,
                LEASE_EXPIRED,
                now,
                Keeps::Cause(Cause::Harness),
            )?;
            let lapsed_leases = lapsed_in_a_row(change.sql(), id, attempt)?;
            if unit.state == State::Queued && lapsed_leases.len() >= MAX_LAPSED_IN_A_ROW {
                forgotten.push((
                    id,
                    attempt,
                    crate::fences::forget_fence_pull_request(change.sql(), id)?,
                ));
                expired.push(apply(
                    &mut change,
                    id,
                    Event::Park,
                    TRACKER_ACTOR,
                    &parked_after_lapses(&lapsed_leases),
                    now,
                    Keeps::Nothing,
                )?);
            } else {
                expired.push(unit);
            }
        }
        change.commit()?;
        for (id, attempt) in gone_attempts {
            runs::log_not_counted(id, attempt, LANE_GONE);
        }
        for (id, attempt, forgotten) in forgotten {
            crate::fences::log_forgotten(id, attempt, forgotten.as_ref());
        }
        Ok(expired)
    }

    pub fn claim(
        &mut self,
        holder: &str,
        ttl: SignedDuration,
        now: Timestamp,
    ) -> Result<Result<Claim, Wait>, Error> {
        let until = lease_until(now, ttl)?;
        let queue_cap = self.queue_cap;
        let (only, not) = label_params(&self.labels);
        let too_long = json!(self.too_long).to_string();
        let fit_rule_applies = !self.too_long.is_empty();
        let fenced = self.fenced_keys.clone();
        let kinds = self.only_kinds.clone();
        let units = self.only_units();
        let works_on = self.works_on.clone();
        let held_by_level = self.held_by_level.clone();
        let mut change = self.begin()?;
        if let Some(moves) = held_for_a_move(change.sql(), works_on.as_ref())? {
            return Ok(Err(moves));
        }
        let held = held_by_level.units_held(change.sql())?;
        let next: Option<(UnitId, u32)> = change
            .sql()
            .query_row(
                &format!(
                    "SELECT id, attempt FROM unit WHERE {CLAIMABLE} AND {TAKEN} AND {OF_KINDS} AND {OF_UNITS} AND {FITS} AND {NOT_HELD_BY_LEVEL} AND (:fenced IS NULL OR NOT {UNFENCED_UNDER}) ORDER BY {QUEUE_ORDER} LIMIT 1"
                ),
                named_params! {":only": only, ":not": not, ":too_long": too_long, ":now": now.as_millisecond(), ":fenced": fenced, ":kinds": kinds, ":units": units, ":held_by_level": held},
                |row| Ok((UnitId(row.get(0)?), row.get(1)?)),
            )
            .optional()?;
        let wont_fit: i64 = if next.is_none() && fit_rule_applies {
            change.sql().query_row(
                &format!("SELECT count(*) FROM unit WHERE {CLAIMABLE} AND {TAKEN} AND {OF_KINDS} AND {OF_UNITS} AND {NOT_HELD_BY_LEVEL}"),
                named_params! {":only": only, ":not": not, ":now": now.as_millisecond(), ":kinds": kinds, ":units": units, ":held_by_level": held},
                |row| row.get(0),
            )?
        } else {
            0
        };
        let waiting = waiting_to_land(change.sql())?;
        let outcome = match next {
            None if wont_fit > 0 => Err(Wait::NothingFits {
                queued: u32::try_from(wont_fit).unwrap_or(u32::MAX),
            }),
            None => Err(
                match none_of_kinds(change.sql(), &only, &not, kinds.as_deref())? {
                    Some(wait) => wait,
                    None => blocked_or_empty(change.sql(), &only, &not, now)?,
                },
            ),
            Some(_) if waiting.held_by.fills(queue_cap) => {
                Err(queue_full(change.sql(), &waiting, queue_cap, now)?)
            }
            Some((id, previous_attempt)) => {
                let people = match previous_attempt {
                    0 => None,
                    attempt => issue_people_at(change.sql(), id, Some(attempt))?,
                };
                let unit = apply(
                    &mut change,
                    id,
                    Event::Claim,
                    holder,
                    "",
                    now,
                    Keeps::claim(holder, until, people),
                )?;
                Ok(Claim {
                    attempt: unit.attempt,
                    unit,
                })
            }
        };
        change.commit()?;
        Ok(outcome)
    }

    pub fn landing_queue_full(&self, now: Timestamp) -> Result<Option<Wait>, Error> {
        let snapshot = self.store.sql()?.unchecked_transaction()?;
        let waiting = waiting_to_land(&snapshot)?;
        if !waiting.held_by.fills(self.queue_cap) {
            return Ok(None);
        }
        queue_full(&snapshot, &waiting, self.queue_cap, now).map(Some)
    }

    pub fn renew(
        &mut self,
        id: UnitId,
        attempt: u32,
        ttl: SignedDuration,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        let until = lease_until(now, ttl)?;
        let mut change = self.begin()?;
        let (unit, holder) = fenced(change.sql(), id, attempt)?;
        let hold = Hold {
            holder: holder.clone(),
            until,
        };
        let unit = apply(
            &mut change,
            unit.id,
            Event::Renew,
            &holder,
            "",
            now,
            Keeps::Lease(hold),
        )?;
        change.commit()?;
        Ok(unit)
    }

    pub fn finish(
        &mut self,
        id: UnitId,
        attempt: u32,
        note: &str,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        self.finish_with(id, attempt, note, None, now)
    }

    pub fn finish_with(
        &mut self,
        id: UnitId,
        attempt: u32,
        note: &str,
        value: Option<EndValue>,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        let mut change = self.begin()?;
        let (unit, holder) = fenced(change.sql(), id, attempt)?;
        let unit = apply(
            &mut change,
            unit.id,
            Event::Finish,
            &holder,
            note,
            now,
            value.map_or(Keeps::Nothing, Keeps::Value),
        )?;
        change.commit()?;
        Ok(unit)
    }

    pub fn release(
        &mut self,
        id: UnitId,
        attempt: u32,
        reason: &str,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        self.release_with_cause(id, attempt, reason, Cause::Unclassified, now)
    }

    pub fn release_with_cause(
        &mut self,
        id: UnitId,
        attempt: u32,
        reason: &str,
        cause: Cause,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        let max_attempts = self.max_attempts;
        self.hand_back(
            id,
            attempt,
            |conn, unit| event_after_attempt(conn, unit.id, unit.attempt, max_attempts),
            reason,
            cause,
            now,
        )
    }

    pub fn let_go(
        &mut self,
        id: UnitId,
        attempt: u32,
        reason: &str,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        self.let_go_with_cause(id, attempt, reason, Cause::Unclassified, now)
    }

    pub fn let_go_with_cause(
        &mut self,
        id: UnitId,
        attempt: u32,
        reason: &str,
        cause: Cause,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        self.hand_back(id, attempt, |_, _| Ok(Event::Release), reason, cause, now)
    }

    pub fn escalate(
        &mut self,
        id: UnitId,
        attempt: u32,
        reason: &str,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        self.escalate_with_cause(id, attempt, reason, Cause::Unclassified, now)
    }

    pub fn escalate_with_cause(
        &mut self,
        id: UnitId,
        attempt: u32,
        reason: &str,
        cause: Cause,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        self.hand_back(id, attempt, |_, _| Ok(Event::Escalate), reason, cause, now)
    }

    pub fn set_aside(
        &mut self,
        id: UnitId,
        attempt: u32,
        note: &str,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        self.set_aside_with_cause(id, attempt, note, Cause::Unclassified, now)
    }

    pub fn set_aside_with_cause(
        &mut self,
        id: UnitId,
        attempt: u32,
        note: &str,
        cause: Cause,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        let mut change = self.begin()?;
        let (unit, holder) = fenced(change.sql(), id, attempt)?;
        let forgotten = crate::fences::forget_fence_pull_request(change.sql(), unit.id)?;
        if let Some(ended) = settle_called_off(&mut change, &unit, &holder, note, now)? {
            change.commit()?;
            crate::fences::log_forgotten(unit.id, attempt, forgotten.as_ref());
            return Ok(ended);
        }
        apply(
            &mut change,
            unit.id,
            Event::Release,
            &holder,
            note,
            now,
            Keeps::Cause(cause),
        )?;
        let unit = apply(
            &mut change,
            unit.id,
            Event::Park,
            &holder,
            note,
            now,
            Keeps::Nothing,
        )?;
        change.commit()?;
        crate::fences::log_forgotten(unit.id, attempt, forgotten.as_ref());
        Ok(unit)
    }

    fn hand_back(
        &mut self,
        id: UnitId,
        attempt: u32,
        pick: impl FnOnce(&Connection, &Unit) -> Result<Event, Error>,
        note: &str,
        cause: Cause,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        let mut change = self.begin()?;
        let (unit, holder) = fenced(change.sql(), id, attempt)?;
        let event = pick(change.sql(), &unit)?;
        if event != Event::Finish
            && let Some(ended) = settle_called_off(&mut change, &unit, &holder, note, now)?
        {
            change.commit()?;
            return Ok(ended);
        }
        let unit = apply(
            &mut change,
            unit.id,
            event,
            &holder,
            note,
            now,
            Keeps::Cause(cause),
        )?;
        change.commit()?;
        Ok(unit)
    }

    pub fn hand_off(
        &mut self,
        id: UnitId,
        attempt: u32,
        hand_off: &HandOff,
        now: Timestamp,
    ) -> Result<(Unit, CandidateId), Error> {
        let mut change = self.begin()?;
        let (unit, holder) = fenced_and_wanted(change.sql(), id, attempt)?;
        change.sql().execute(
            "INSERT INTO candidate (unit, attempt, commit_sha, base, handed_at, checked, checks, scope)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                unit.id.0,
                attempt,
                hand_off.commit,
                hand_off.base,
                now.as_millisecond(),
                hand_off.checked.to_string(),
                hand_off.checks.to_string(),
                hand_off.scope
            ],
        )?;
        let candidate = CandidateId(change.sql().last_insert_rowid());
        let note = format!("candidate {candidate} at {}", hand_off.commit);
        let unit = apply(
            &mut change,
            unit.id,
            Event::HandOff,
            &holder,
            &note,
            now,
            Keeps::Candidate(candidate),
        )?;
        change.commit()?;
        Ok((unit, candidate))
    }

    pub fn take(
        &mut self,
        now: Timestamp,
        tip: Option<&str>,
        takes: &LanderTakes,
    ) -> Result<Option<Taken>, Error> {
        Ok(self.take_or_wait(now, tip, takes)?.ok())
    }

    pub fn next_to_take(
        &self,
        tip: Option<&str>,
        takes: &LanderTakes,
    ) -> Result<Option<Taken>, Error> {
        let conn = self.store.sql()?;
        let held = self.held_by_level.units_held(conn)?;
        first_ready_to_land(conn, &takes.params(), tip, &held)?
            .map(|(unit, _, candidate)| {
                Ok(Taken {
                    unit: load(conn, UnitId(unit))?,
                    candidate: load_candidate(conn, CandidateId(candidate))?,
                })
            })
            .transpose()
    }

    pub fn take_or_wait(
        &mut self,
        now: Timestamp,
        tip: Option<&str>,
        takes: &LanderTakes,
    ) -> Result<Result<Taken, Wait>, Error> {
        let works_on = self.works_on.clone();
        let held_by_level = self.held_by_level.clone();
        let mut change = self.begin()?;
        if let Some(moves) = held_for_a_move(change.sql(), works_on.as_ref())? {
            tracing::info!(name: "lander.run_moves", waits = %moves, "lander.run_moves");
            return Ok(Err(moves));
        }
        let takes = takes.params();
        let held = held_by_level.units_held(change.sql())?;
        let next = first_ready_to_land(change.sql(), &takes, tip, &held)?;
        let Some((id, attempt, candidate)) = next else {
            let passed_over = held_by_level.candidates_held(change.sql(), &takes, tip)?;
            change.commit()?;
            return Ok(Err(match passed_over.first() {
                Some(first) => Wait::UnderTheirLevel {
                    queued: u32::try_from(passed_over.len()).unwrap_or(u32::MAX),
                    why: first.why.clone(),
                },
                None => Wait::Empty,
            }));
        };
        change.sql().execute(
            "UPDATE candidate SET steps_from = (
               SELECT coalesce(max(seq) + 1, 0) FROM effect WHERE unit = ?1 AND attempt = ?2
             ) WHERE id = ?3",
            params![id, attempt, candidate],
        )?;
        let unit = apply(
            &mut change,
            UnitId(id),
            Event::Take,
            LANDER_ACTOR,
            "",
            now,
            Keeps::Nothing,
        )?;
        let candidate = load_candidate(change.sql(), CandidateId(candidate))?;
        change.commit()?;
        Ok(Ok(Taken { unit, candidate }))
    }

    pub fn landing(&self, takes: &LanderTakes) -> Result<Vec<Taken>, Error> {
        let conn = self.store.sql()?;
        let takes = takes.params();
        let rows: Vec<UnitRow> = conn
            .prepare_cached(&format!(
                "SELECT {UNIT_COLUMNS} FROM unit WHERE state IN ('landing', 'recalling')
                   AND candidate IN (SELECT candidate.id FROM candidate WHERE {TAKES})
                 ORDER BY candidate"
            ))?
            .query_map(takes.named().as_slice(), UnitRow::read)?
            .collect::<Result<_, _>>()?;
        rows.into_iter()
            .map(|row| {
                let unit = row.into_unit()?;
                let id = unit.candidate.ok_or(Error::LandingWithoutCandidate {
                    id: unit.id,
                    event: Event::Take,
                    state: unit.state,
                })?;
                Ok(Taken {
                    candidate: load_candidate(conn, id)?,
                    unit,
                })
            })
            .collect()
    }

    pub fn land(
        &mut self,
        id: UnitId,
        candidate: CandidateId,
        commit: &str,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        let mut change = self.begin()?;
        fence_candidate(change.sql(), id, candidate)?;
        change.sql().execute(
            "UPDATE candidate SET landed = ?1 WHERE id = ?2",
            params![commit, candidate.0],
        )?;
        let note = format!("landed {commit}");
        let unit = apply(
            &mut change,
            id,
            Event::Land,
            LANDER_ACTOR,
            &note,
            now,
            Keeps::Nothing,
        )?;
        change.commit()?;
        Ok(unit)
    }

    pub fn refuse(
        &mut self,
        id: UnitId,
        candidate: CandidateId,
        refusal: &Value,
        note: &str,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        self.refuse_with_cause(id, candidate, refusal, note, Cause::Unclassified, now)
    }

    pub fn refuse_with_cause(
        &mut self,
        id: UnitId,
        candidate: CandidateId,
        refusal: &Value,
        note: &str,
        cause: Cause,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        let max_refusals = self.max_refusals;
        let mut change = self.begin()?;
        let unit = fence_candidate(change.sql(), id, candidate)?;
        if let Some(stopped) = stop_if_recalled(&mut change, &unit, note, now)? {
            change.commit()?;
            return Ok(stopped);
        }
        let refusals = unit.refusals.saturating_add(1);
        change.sql().execute(
            "UPDATE candidate SET refusal = ?1 WHERE id = ?2",
            params![refusal.to_string(), candidate.0],
        )?;
        change.sql().execute(
            "UPDATE unit SET refusals = ?1 WHERE id = ?2",
            params![refusals, id.0],
        )?;
        let event = after_refusal(refusals, max_refusals);
        let unit = apply(
            &mut change,
            id,
            event,
            LANDER_ACTOR,
            note,
            now,
            Keeps::Cause(cause),
        )?;
        change.commit()?;
        Ok(unit)
    }

    pub fn put_back_not_counted(
        &mut self,
        id: UnitId,
        candidate: CandidateId,
        note: &str,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        self.put_back_not_counted_with_cause(id, candidate, note, Cause::Unclassified, now)
    }

    pub fn put_back_not_counted_with_cause(
        &mut self,
        id: UnitId,
        candidate: CandidateId,
        note: &str,
        cause: Cause,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        let mut change = self.begin()?;
        let unit = fence_candidate(change.sql(), id, candidate)?;
        let unit = match stop_if_recalled(&mut change, &unit, note, now)? {
            Some(stopped) => stopped,
            None => apply(
                &mut change,
                id,
                Event::PutBack,
                LANDER_ACTOR,
                note,
                now,
                Keeps::Cause(cause),
            )?,
        };
        change.commit()?;
        Ok(unit)
    }

    pub fn put_back(
        &mut self,
        id: UnitId,
        candidate: CandidateId,
        why: &Value,
        note: &str,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        self.put_back_with_cause(id, candidate, why, note, Cause::Unclassified, now)
    }

    pub fn put_back_with_cause(
        &mut self,
        id: UnitId,
        candidate: CandidateId,
        why: &Value,
        note: &str,
        cause: Cause,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        let max_put_backs = self.max_put_backs;
        let mut change = self.begin()?;
        let unit = fence_candidate(change.sql(), id, candidate)?;
        if let Some(stopped) = stop_if_recalled(&mut change, &unit, note, now)? {
            change.commit()?;
            return Ok(stopped);
        }
        let landing = load_candidate(change.sql(), candidate)?;
        change.sql().execute(
            "UPDATE candidate SET put_backs = ?1 WHERE id = ?2",
            params![landing.put_backs_with_one_more(), candidate.0],
        )?;
        let event = if landing.sticks_at_one_more_put_back(max_put_backs) {
            change.sql().execute(
                "UPDATE candidate SET refusal = ?1 WHERE id = ?2",
                params![why.to_string(), candidate.0],
            )?;
            Event::Escalate
        } else {
            Event::PutBack
        };
        let unit = apply(
            &mut change,
            id,
            event,
            LANDER_ACTOR,
            note,
            now,
            Keeps::Cause(cause),
        )?;
        change.commit()?;
        Ok(unit)
    }

    pub fn escalate_landing(
        &mut self,
        id: UnitId,
        candidate: CandidateId,
        why: &Value,
        note: &str,
        cause: Cause,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        let mut change = self.begin()?;
        let unit = fence_candidate(change.sql(), id, candidate)?;
        if let Some(stopped) = stop_if_recalled(&mut change, &unit, note, now)? {
            change.commit()?;
            return Ok(stopped);
        }
        change.sql().execute(
            "UPDATE candidate SET refusal = ?1 WHERE id = ?2",
            params![why.to_string(), candidate.0],
        )?;
        let unit = apply(
            &mut change,
            id,
            Event::Escalate,
            LANDER_ACTOR,
            note,
            now,
            Keeps::Cause(cause),
        )?;
        change.commit()?;
        Ok(unit)
    }

    pub fn put_back_on_broken_base(
        &mut self,
        id: UnitId,
        candidate: CandidateId,
        base: &str,
        note: &str,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        let mut change = self.begin()?;
        let unit = fence_candidate(change.sql(), id, candidate)?;
        if let Some(stopped) = stop_if_recalled(&mut change, &unit, note, now)? {
            change.commit()?;
            return Ok(stopped);
        }
        change.sql().execute(
            "UPDATE candidate SET broken_base = ?1 WHERE id = ?2",
            params![base, candidate.0],
        )?;
        let unit = apply(
            &mut change,
            id,
            Event::PutBack,
            LANDER_ACTOR,
            note,
            now,
            Keeps::Cause(Cause::broken_base()),
        )?;
        change.commit()?;
        Ok(unit)
    }

    pub fn broken_bases_waiting(&self, takes: &LanderTakes) -> Result<Vec<String>, Error> {
        let takes = takes.params();
        let bases = self
            .store
            .sql()?
            .prepare_cached(&format!(
                "SELECT DISTINCT candidate.broken_base FROM unit JOIN candidate ON candidate.id = unit.candidate
                 WHERE unit.state = 'ready_to_land' AND candidate.broken_base IS NOT NULL AND {TAKES}
                 ORDER BY candidate.broken_base"
            ))?
            .query_map(takes.named().as_slice(), |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        Ok(bases)
    }

    pub fn stop(
        &mut self,
        id: UnitId,
        candidate: CandidateId,
        note: &str,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        let mut change = self.begin()?;
        fence_candidate(change.sql(), id, candidate)?;
        let unit = apply(
            &mut change,
            id,
            Event::Stop,
            LANDER_ACTOR,
            note,
            now,
            Keeps::Nothing,
        )?;
        change.commit()?;
        Ok(unit)
    }

    pub fn told(&self, id: UnitId) -> Result<Vec<ToldMessage>, Error> {
        told_messages(self.store.sql()?, id)
    }

    pub fn candidates(&self, id: UnitId) -> Result<Vec<Candidate>, Error> {
        load(self.store.sql()?, id)?;
        let rows: Vec<CandidateRow> = self
            .store
            .sql()?
            .prepare_cached(&format!(
                "SELECT {CANDIDATE_COLUMNS} FROM candidate WHERE unit = ?1 ORDER BY id"
            ))?
            .query_map(params![id.0], CandidateRow::read)?
            .collect::<Result<_, _>>()?;
        rows.into_iter().map(CandidateRow::into_candidate).collect()
    }

    pub fn requeue(&mut self, id: UnitId, note: &str, now: Timestamp) -> Result<Unit, Error> {
        self.owner(id, OwnerAction::Requeue, Event::Requeue, note, now)
            .map_err(|error| not_requeued(id, error))
    }

    pub fn requeue_by_factory(
        &mut self,
        id: UnitId,
        note: &str,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        self.move_as(FACTORY_ACTOR, id, Event::Requeue, note, now)
    }

    pub fn park_by_factory(
        &mut self,
        id: UnitId,
        note: &str,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        self.move_as(FACTORY_ACTOR, id, Event::Park, note, now)
    }

    pub fn unpark_by_factory(
        &mut self,
        id: UnitId,
        note: &str,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        self.move_as(FACTORY_ACTOR, id, Event::Unpark, note, now)
    }

    pub fn recall(&mut self, id: UnitId, note: &str, now: Timestamp) -> Result<Unit, Error> {
        self.owner(id, OwnerAction::Recall, Event::Recall, note, now)
    }

    pub fn park(&mut self, id: UnitId, note: &str, now: Timestamp) -> Result<Unit, Error> {
        self.owner(id, OwnerAction::Park, Event::Park, note, now)
    }

    pub fn unpark(&mut self, id: UnitId, note: &str, now: Timestamp) -> Result<Unit, Error> {
        self.owner(id, OwnerAction::Unpark, Event::Unpark, note, now)
    }

    pub fn drop_unit(&mut self, id: UnitId, note: &str, now: Timestamp) -> Result<Unit, Error> {
        self.owner(id, OwnerAction::Drop, Event::Drop, note, now)
    }

    pub fn note(&mut self, id: UnitId, text: &str, now: Timestamp) -> Result<Unit, Error> {
        self.owner(id, OwnerAction::Note, Event::Note, text, now)
    }

    fn owner(
        &mut self,
        id: UnitId,
        action: OwnerAction,
        event: Event,
        note: &str,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        self.owner_keeping(id, (action, event), note, now, Keeps::Nothing)
    }

    fn owner_keeping(
        &mut self,
        id: UnitId,
        (action, event): (OwnerAction, Event),
        note: &str,
        now: Timestamp,
        keeps: Keeps,
    ) -> Result<Unit, Error> {
        let acting = self.acting.clone();
        let mut change = self.begin()?;
        let stood = UnitStood::read(change.sql(), id)?;
        let used = match action {
            OwnerAction::Drop => drop_grants_used(change.sql(), &acting)?,
            _ => Vec::new(),
        };
        let unit = apply(&mut change, id, event, acting.name(), note, now, keeps)?;
        change.commit()?;
        let reason = match action {
            OwnerAction::Note => acting.reason(),
            _ => note,
        };
        log_owner_action(acting.name(), action, reason, &used, &Stood::Unit(&stood));
        Ok(unit)
    }

    fn move_as(
        &mut self,
        actor: &str,
        id: UnitId,
        event: Event,
        note: &str,
        now: Timestamp,
    ) -> Result<Unit, Error> {
        let mut change = self.begin()?;
        let state = load(change.sql(), id)?.state;
        if is_held(state) {
            return Err(Error::Illegal(machines::Illegal {
                machine: State::NAME,
                state: state.to_string(),
                event: event.to_string(),
            }));
        }
        let unit = apply(&mut change, id, event, actor, note, now, Keeps::Nothing)?;
        change.commit()?;
        Ok(unit)
    }

    pub fn unit_named(&self, id_or_key: &str) -> Result<Option<Unit>, Error> {
        self.store
            .sql()?
            .query_row(
                &format!(
                    "SELECT {UNIT_COLUMNS} FROM unit WHERE id = ?1 OR key = ?2
                     ORDER BY (id IS ?1) DESC, state = 'dropped', id DESC LIMIT 1"
                ),
                params![id_or_key.parse::<i64>().ok(), id_or_key],
                UnitRow::read,
            )
            .optional()?
            .map(UnitRow::into_unit)
            .transpose()
    }

    pub fn list(&self, state: Option<State>) -> Result<Vec<Unit>, Error> {
        self.list_labelled(state, &[])
    }

    pub fn list_labelled(
        &self,
        state: Option<State>,
        any_of: &[String],
    ) -> Result<Vec<Unit>, Error> {
        let only = json!(any_of).to_string();
        let state = state.map(|state| state.to_string());
        let rows: Vec<UnitRow> = self
            .store
            .sql()?
            .prepare_cached(&format!(
                "SELECT {UNIT_COLUMNS} FROM unit WHERE (:state IS NULL OR state = :state) AND {TAKEN} ORDER BY {QUEUE_ORDER}"
            ))?
            .query_map(
                named_params! {":state": state, ":only": only, ":not": "[]"},
                UnitRow::read,
            )?
            .collect::<Result<_, _>>()?;
        rows.into_iter().map(UnitRow::into_unit).collect()
    }

    pub fn ended_since(&self, since: Timestamp) -> Result<BTreeSet<UnitId>, Error> {
        Ok(self
            .store
            .sql()?
            .prepare(
                "SELECT subject FROM transition WHERE machine = 'unit' AND to_state IN ('done', 'dropped') AND at >= ?1",
            )?
            .query_map(params![since.as_millisecond()], |row| row.get(0).map(UnitId))?
            .collect::<Result<_, _>>()?)
    }

    pub fn held(&self) -> Result<Vec<Unit>, Error> {
        let rows: Vec<UnitRow> = self
            .store
            .sql()?
            .prepare_cached(&format!(
                "SELECT {UNIT_COLUMNS} FROM unit WHERE {HELD} ORDER BY {QUEUE_ORDER}"
            ))?
            .query_map([], UnitRow::read)?
            .collect::<Result<_, _>>()?;
        rows.into_iter().map(UnitRow::into_unit).collect()
    }

    pub fn held_by(&self, holder: &str) -> Result<Vec<Claim>, Error> {
        let (only, not) = label_params(&self.labels);
        let rows: Vec<UnitRow> = self
            .store
            .sql()?
            .prepare_cached(&format!(
                "SELECT {UNIT_COLUMNS} FROM unit WHERE {HELD} AND holder = :holder AND {TAKEN} ORDER BY id"
            ))?
            .query_map(
                named_params! {":holder": holder, ":only": only, ":not": not},
                UnitRow::read,
            )?
            .collect::<Result<_, _>>()?;
        rows.into_iter()
            .map(|row| {
                let unit = row.into_unit()?;
                Ok(Claim {
                    attempt: unit.attempt,
                    unit,
                })
            })
            .collect()
    }

    pub fn show(&self, id: UnitId) -> Result<(Unit, Vec<Transition>), Error> {
        let unit = load(self.store.sql()?, id)?;
        Ok((unit, transitions_of(self.store.sql()?, id)?))
    }
}

fn label_params(labels: &LabelFilter) -> (String, String) {
    (
        json!(labels.only).to_string(),
        json!(labels.not).to_string(),
    )
}

pub(crate) const TAKEN: &str = "(json_array_length(:only) = 0 OR id IN (SELECT unit FROM label WHERE name IN (SELECT value FROM json_each(:only)))) AND id NOT IN (SELECT unit FROM label WHERE name IN (SELECT value FROM json_each(:not)))";

macro_rules! requeued_at_work {
    () => {
        "(state = 'queued' AND coalesce((SELECT moved.from_state FROM transition AS moved
    WHERE moved.machine = 'unit' AND moved.subject = unit.id AND moved.event NOT IN ('note', 'edit')
    ORDER BY moved.id DESC LIMIT 1) = 'requeueing', 0))"
    };
}

const OF_KINDS: &str = "(:kinds IS NULL OR kind IN (SELECT value FROM json_each(:kinds)))";

const OF_UNITS: &str = "(:units IS NULL OR id IN (SELECT value FROM json_each(:units)))";

const FITS: &str = "kind NOT IN (SELECT value FROM json_each(:too_long))";

pub(crate) const HELD: &str = "state IN ('claimed', 'parking', 'dropping', 'requeueing')";

const QUEUE_ORDER: &str = concat!("priority DESC, ", requeued_at_work!(), " DESC, id");

const UNFENCED_UNDER: &str = "(key IS NOT NULL AND substr(key, 1, length(:fenced)) = :fenced AND id NOT IN (SELECT unit FROM fence))";

pub const PULL_REQUEST_STEP: &str = "pull_request";
pub const AT_BASE_STEP: &str = "at_base";
pub const GATE_BASE_STEP: &str = "gate_base";
pub const PULL_REQUEST_LANDED_STEP: &str = "pull_request_landed";
pub const PULL_REQUEST_SYNC_STEP: &str = "pull_request_sync";

struct WaitingToLand {
    units: Vec<UnitId>,
    held_by: QueueHeld,
}

fn waiting_to_land(conn: &Connection) -> Result<WaitingToLand, Error> {
    let rows: Vec<(UnitId, bool)> = conn
        .prepare_cached(&format!(
            "SELECT id, ({HELD} OR state = 'waiting') FROM unit WHERE (state IN ('ready_to_land', 'landing', 'recalling') AND NOT {WAITING_ON_BROKEN_BASE})
               OR (({HELD} OR state = 'waiting') AND EXISTS (SELECT 1 FROM effect WHERE effect.unit = unit.id
                   AND effect.attempt = unit.attempt AND effect.kind = ?1 AND effect.result IS NOT NULL))
             ORDER BY id"
        ))?
        .query_map(params![PULL_REQUEST_STEP], |row| {
            Ok((UnitId(row.get(0)?), row.get(1)?))
        })?
        .collect::<Result<_, _>>()?;
    let count = |by_pull_request: bool| {
        let units = rows.iter().filter(|(_, by)| *by == by_pull_request).count();
        u32::try_from(units).unwrap_or(u32::MAX)
    };
    Ok(WaitingToLand {
        held_by: QueueHeld {
            open_pull_requests: count(true),
            lander_candidates: count(false),
        },
        units: rows.iter().map(|(unit, _)| *unit).collect(),
    })
}

#[derive(Default)]
struct WaitLines {
    on_the_owner: Vec<String>,
    on_others: Vec<String>,
    unconfirmed: Vec<String>,
}

impl WaitLines {
    fn add(&mut self, waiting: &Waiting, prefix: &str) {
        for thing in waiting.things.iter().filter(|thing| !thing.stands.ended()) {
            let lines = if thing.unconfirmed_pull_request() {
                &mut self.unconfirmed
            } else if matches!(thing.stands, Stands::WaitsFor { you: false, .. }) {
                &mut self.on_others
            } else {
                &mut self.on_the_owner
            };
            lines.push(format!("{prefix}{}", thing.for_the_operator()));
        }
    }
}

fn queue_full(
    conn: &Connection,
    waiting: &WaitingToLand,
    cap: QueueCap,
    now: Timestamp,
) -> Result<Wait, Error> {
    let held_by = waiting.held_by;
    let moving = moving_without_the_owner(conn, now)?;
    if waiting.units.iter().any(|unit| moving.contains(unit)) {
        return Ok(Wait::QueueFull { cap, held_by });
    }
    let mut lines = WaitLines::default();
    for unit in &waiting.units {
        if let Some(waits) = waits::wait_of(conn, *unit, now)? {
            if let Some(session) = wishes::kept_for(conn, *unit)?.filter(|_| waits.over) {
                lines.on_the_owner.push(format!(
                    "unit {unit}: its wait is over, and it goes on once the session {session}, which asked for it, takes it again"
                ));
                continue;
            }
            lines.add(&waits, &format!("unit {unit}: "));
        }
    }
    Ok(Wait::QueueFullOnTheOwner {
        cap,
        held_by,
        on_the_owner: lines.on_the_owner,
        on_others: lines.on_others,
        unconfirmed: lines.unconfirmed,
    })
}

fn none_of_kinds(
    conn: &Connection,
    only: &str,
    not: &str,
    kinds: Option<&str>,
) -> Result<Option<Wait>, Error> {
    let Some(kinds) = kinds else {
        return Ok(None);
    };
    let (queued, taken): (i64, i64) = conn.query_row(
        &format!(
            "SELECT (SELECT count(*) FROM unit WHERE state = 'queued' AND {OF_KINDS} AND {OPEN_TO_LANES}), (SELECT count(*) FROM unit WHERE state IN ('queued', 'waiting') AND {OF_KINDS} AND {TAKEN} AND {OPEN_TO_LANES})"
        ),
        named_params! {":only": only, ":not": not, ":kinds": kinds},
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(match (queued, taken) {
        (_, 1..) => None,
        (0, _) => Some(Wait::Empty),
        _ => Some(Wait::OnlyOtherLabels {
            queued: u32::try_from(queued).unwrap_or(u32::MAX),
        }),
    })
}

fn blocked_or_empty(
    conn: &Connection,
    only: &str,
    not: &str,
    now: Timestamp,
) -> Result<Wait, Error> {
    let (queued, taken): (i64, i64) = conn.query_row(
        &format!(
            "SELECT (SELECT count(*) FROM unit WHERE state = 'queued' AND {OPEN_TO_LANES}), (SELECT count(*) FROM unit WHERE state = 'queued' AND {TAKEN} AND {OPEN_TO_LANES})"
        ),
        named_params! {":only": only, ":not": not},
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let moving = moving_without_the_owner(conn, now)?;
    if taken == 0 {
        let waiting = waiting_taken(conn, only, not, now)?;
        if !waiting.is_empty() {
            let (moves, blocked): (Vec<_>, Vec<_>) = waiting
                .into_iter()
                .partition(|waiting| moving.contains(&waiting.unit));
            let mut lines = WaitLines::default();
            for waiting in blocked {
                lines.add(&waiting, "");
            }
            return Ok(Wait::Waiting {
                moving: u32::try_from(moves.len()).unwrap_or(u32::MAX),
                on_the_owner: lines.on_the_owner,
                on_others: lines.on_others,
                unconfirmed: lines.unconfirmed,
            });
        }
        if queued == 0 {
            return Ok(Wait::Empty);
        }
        return Ok(Wait::OnlyOtherLabels {
            queued: u32::try_from(queued).unwrap_or(u32::MAX),
        });
    }
    let left_running = crate::left_running::left_running_taken(conn, only, not, now)?;
    if !left_running.is_empty() {
        return Ok(Wait::LeftRunning {
            waits: left_running.iter().map(ToString::to_string).collect(),
        });
    }
    let claimable: i64 = conn.query_row(
        &format!("SELECT count(*) FROM unit WHERE {CLAIMABLE}"),
        named_params! {":now": now.as_millisecond()},
        |row| row.get(0),
    )?;
    let in_flight = moving
        .len()
        .saturating_sub(usize::try_from(claimable).unwrap_or(0));
    Ok(Wait::Blocked {
        in_flight: u32::try_from(in_flight).unwrap_or(u32::MAX),
        open_questions: crate::questions::open_questions_waited_on(conn, only, not)?,
    })
}

fn lease_until(now: Timestamp, ttl: SignedDuration) -> Result<Timestamp, Error> {
    if ttl <= SignedDuration::ZERO {
        return Err(Error::BadTtl { ttl });
    }
    let until = now.checked_add(ttl).map_err(|_| Error::BadTtl { ttl })?;
    Timestamp::from_millisecond(until.as_millisecond()).map_err(|_| Error::BadTtl { ttl })
}

pub fn fence(conn: &Connection, id: UnitId, attempt: u32) -> Result<Unit, Error> {
    fenced(conn, id, attempt).map(|(unit, _)| unit)
}

pub fn fence_candidate(
    conn: &Connection,
    id: UnitId,
    candidate: CandidateId,
) -> Result<Unit, Error> {
    let unit = load(conn, id)?;
    if matches!(unit.state, State::Landing | State::Recalling) && unit.candidate == Some(candidate)
    {
        Ok(unit)
    } else {
        Err(Error::NotLanding {
            id,
            candidate,
            state: unit.state,
        })
    }
}

pub fn fence_attempt(conn: &Connection, id: UnitId, attempt: u32) -> Result<Unit, Error> {
    let unit = load(conn, id)?;
    if let Some(candidate) = unit.candidate
        && unit.state == State::Landing
        && load_candidate(conn, candidate)?.attempt == attempt
    {
        return Ok(unit);
    }
    fence(conn, id, attempt)
}

pub fn previous_candidate(
    conn: &Connection,
    id: UnitId,
    attempt: u32,
) -> Result<Option<Candidate>, Error> {
    conn.query_row(
        &format!(
            "SELECT {CANDIDATE_COLUMNS} FROM candidate WHERE unit = ?1 AND attempt < ?2 ORDER BY attempt DESC LIMIT 1"
        ),
        params![id.0, attempt],
        CandidateRow::read,
    )
    .optional()?
    .map(CandidateRow::into_candidate)
    .transpose()
}

pub fn was_stuck_for_since(
    conn: &Connection,
    id: UnitId,
    attempt: u32,
    cause: &Cause,
) -> Result<bool, Error> {
    Ok(transitions_of(conn, id)?.iter().any(|moved| {
        moved.event == Event::Escalate && moved.attempt >= attempt && moved.cause == *cause
    }))
}

fn fenced(tx: &Connection, id: UnitId, attempt: u32) -> Result<(Unit, String), Error> {
    let unit = load(tx, id)?;
    match (&unit.holder, unit.state) {
        (Some(holder), state) if is_held(state) && unit.attempt == attempt => {
            let holder = holder.clone();
            Ok((unit, holder))
        }
        _ => Err(Error::Stale {
            id,
            attempt,
            current: unit.attempt,
            state: unit.state,
        }),
    }
}

pub(crate) fn fenced_and_wanted(
    tx: &Connection,
    id: UnitId,
    attempt: u32,
) -> Result<(Unit, String), Error> {
    let held = fenced(tx, id, attempt)?;
    match called_off(tx, id, attempt)? {
        Some(why) => Err(Error::CalledOff { id, attempt, why }),
        None => Ok(held),
    }
}

pub fn called_off(conn: &Connection, id: UnitId, attempt: u32) -> Result<Option<String>, Error> {
    let unit = load(conn, id)?;
    if !is_called_off(unit.state) || unit.attempt != attempt || landed_in(conn, id, attempt)? {
        return Ok(None);
    }
    let asked = transitions_of(conn, id)?
        .into_iter()
        .rfind(|moved| moved.to == unit.state && moved.from != moved.to);
    Ok(Some(match asked {
        Some(asked) => {
            let actor = actor_in_words(&asked.actor);
            let mut why = format!("{actor} asked to {} it", asked.event);
            if !asked.note.is_empty() {
                why.push_str(": ");
                why.push_str(&asked.note);
            }
            why
        }
        None => format!("it is {}", unit.state),
    }))
}

fn first_ready_to_land(
    conn: &Connection,
    takes: &TakesParams,
    tip: Option<&str>,
    held: &str,
) -> Result<Option<(i64, i64, i64)>, Error> {
    let mut values = takes.named().to_vec();
    values.push((":tip", &tip));
    values.push((":held_by_level", &held));
    Ok(conn
        .query_row(
            &format!(
                "SELECT unit.id, unit.attempt, candidate.id FROM unit JOIN candidate ON candidate.id = unit.candidate
                 WHERE unit.state = 'ready_to_land' AND {TAKES} AND {NOT_HELD_BY_LEVEL}
                   AND {NOT_ON_A_BROKEN_BASE}
                 ORDER BY candidate.id LIMIT 1"
            ),
            values.as_slice(),
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?)
}

fn landed_in(conn: &Connection, id: UnitId, attempt: u32) -> Result<bool, Error> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM effect WHERE unit = ?1 AND attempt = ?2
           AND (kind = ?3 OR (kind = ?4 AND json_extract(result, '$.push') = 'landed')))",
        params![
            id.0,
            attempt,
            PULL_REQUEST_LANDED_STEP,
            carried::LANDING_PUSH_STEP
        ],
        |row| row.get(0),
    )?)
}

pub fn holders_of_attempt(
    conn: &Connection,
    id: UnitId,
    attempt: u32,
) -> Result<Vec<String>, Error> {
    let mut query = conn.prepare_cached(
        "SELECT DISTINCT actor FROM transition WHERE machine = 'unit' AND subject = ?1
         AND event IN ('claim', 'resume') AND json_extract(detail, '$.attempt') = ?2",
    )?;
    let holders = query
        .query_map(params![id.0, attempt], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(holders)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LapsedLease {
    pub attempt: u32,
    pub holder: Option<String>,
}

pub fn lapsed_in_a_row(
    conn: &Connection,
    id: UnitId,
    attempt: u32,
) -> Result<Vec<LapsedLease>, Error> {
    let owner_moved_it: i64 = conn.query_row(
        "SELECT coalesce(max(json_extract(detail, '$.attempt')), 0) FROM transition
         WHERE machine = 'unit' AND subject = ?1 AND event IN ('unpark', 'requeue')",
        params![id.0],
        |row| row.get(0),
    )?;
    let since = u32::try_from(owner_moved_it).unwrap_or(0);
    let mut lapsed = Vec::new();
    for earlier in (since.saturating_add(1)..=attempt).rev() {
        match not_counted(conn, id, earlier)?.as_deref() {
            Some(LANE_GONE) => {
                let holder = conn
                    .query_row(
                        "SELECT actor FROM transition WHERE machine = 'unit' AND subject = ?1
                         AND event = 'claim' AND json_extract(detail, '$.attempt') = ?2",
                        params![id.0, earlier],
                        |row| row.get(0),
                    )
                    .optional()?;
                lapsed.push(LapsedLease {
                    attempt: earlier,
                    holder,
                });
            }
            Some(_) => {}
            None => break,
        }
    }
    lapsed.reverse();
    Ok(lapsed)
}

pub fn parked_after_lapses(lapsed: &[LapsedLease]) -> String {
    let leases: Vec<String> = lapsed
        .iter()
        .map(|lease| match &lease.holder {
            Some(holder) => format!("attempt {} held by {holder}", lease.attempt),
            None => format!("attempt {}", lease.attempt),
        })
        .collect();
    format!(
        "parked after {} attempts in a row whose leases lapsed with their lane gone, and no judged attempt between them ({}): something in the work may be ending its lane each time, so look at it before unparking",
        lapsed.len(),
        leases.join(", ")
    )
}

pub fn recalled_while_settling(ended: &str) -> String {
    format!("recalled before the landing settled, which then ended: {ended}")
}

fn not_requeued(id: UnitId, error: Error) -> Error {
    match error {
        Error::Illegal(refused) => match parse(id, "state", &refused.state) {
            Ok(state) => Error::NotRequeued { id, state },
            Err(corrupt) => corrupt,
        },
        other => other,
    }
}

fn landed_before_called_off(ended: &str) -> String {
    format!("its work landed before it could be called off; its attempt then ended: {ended}")
}

fn settle_called_off(
    change: &mut Change<'_>,
    unit: &Unit,
    holder: &str,
    note: &str,
    now: Timestamp,
) -> Result<Option<Unit>, Error> {
    if !is_called_off(unit.state) {
        return Ok(None);
    }
    if landed_in(change.sql(), unit.id, unit.attempt)? {
        runs::count_after_all(change.sql(), unit.id, unit.attempt)?;
        return apply(
            change,
            unit.id,
            Event::Finish,
            holder,
            &landed_before_called_off(note),
            now,
            Keeps::Nothing,
        )
        .map(Some);
    }
    if runs::mark_not_counted(change.sql(), unit.id, unit.attempt, note, None, now)? {
        runs::log_not_counted(unit.id, unit.attempt, note);
    }
    apply(
        change,
        unit.id,
        Event::Stop,
        holder,
        note,
        now,
        Keeps::Nothing,
    )
    .map(Some)
}

fn stop_if_recalled(
    change: &mut Change<'_>,
    unit: &Unit,
    ended: &str,
    now: Timestamp,
) -> Result<Option<Unit>, Error> {
    if unit.state != State::Recalling {
        return Ok(None);
    }
    apply(
        change,
        unit.id,
        Event::Stop,
        LANDER_ACTOR,
        &recalled_while_settling(ended),
        now,
        Keeps::Nothing,
    )
    .map(Some)
}

fn apply(
    change: &mut Change<'_>,
    id: UnitId,
    event: Event,
    actor: &str,
    note: &str,
    now: Timestamp,
    keeps: Keeps,
) -> Result<Unit, Error> {
    let before = load(change.sql(), id)?;
    let attempt = match event {
        Event::Claim => before.attempt.saturating_add(1),
        _ => before.attempt,
    };
    let to = machines::step(before.state, event).map_err(Error::Illegal)?;
    let cause = match &keeps {
        Keeps::Cause(cause) => cause.clone(),
        _ => Cause::Unclassified,
    };
    let given = match &keeps {
        Keeps::Attempts(attempts) => Some(*attempts),
        _ => None,
    };
    let value = match &keeps {
        Keeps::Value(value) => Some(value.clone().into_json()),
        _ => None,
    };
    let mut detail = json!({ ATTEMPT: attempt });
    if let Keeps::Issue(_, people) = &keeps {
        detail["issue_people"] = json!(people);
    }
    let (holder, lease_until, candidate) = match (to, keeps) {
        (to, Keeps::Lease(hold) | Keeps::Issue(hold, _)) if is_held(to) => {
            (Some(hold.holder), Some(hold.until), None)
        }
        (State::Claimed, _) => return Err(Error::ClaimWithoutLease { id, event }),
        (to, _) if is_called_off(to) => (before.holder.clone(), before.lease_until, None),
        (to, Keeps::Candidate(candidate)) if holds_a_candidate(to) => (None, None, Some(candidate)),
        (to, _) if holds_a_candidate(to) => match before.candidate {
            Some(candidate) => (None, None, Some(candidate)),
            None => {
                return Err(Error::LandingWithoutCandidate {
                    id,
                    event,
                    state: to,
                });
            }
        },
        _ => (None, None, None),
    };
    if let Some(attempts) = given {
        detail[ATTEMPTS] = json!(attempts);
    }
    if let Some(value) = value {
        detail[end_value::VALUE] = value;
    }
    let pending = if is_held(before.state) && !is_held(to) && to != State::Waiting {
        runs::take_cause(change.sql(), id, attempt)?
    } else {
        None
    };
    if matches!(
        event,
        Event::Release | Event::Escalate | Event::Expire | Event::Refuse | Event::PutBack
    ) {
        detail["cause"] = json!(pending.unwrap_or(cause));
    }
    if let Some(shown) = candidate.or(before.candidate) {
        detail[CANDIDATE] = json!(shown.0);
    }
    change.transition(id.0, before.state, event, actor, note, detail, now)?;
    change.keep_out_of_the_log(store::Unlogged::EndValue);
    change.sql().execute(
        "UPDATE unit SET state = ?1, attempt = ?2, holder = ?3, lease_until = ?4, candidate = ?5 WHERE id = ?6",
        params![
            to.to_string(),
            attempt,
            holder,
            lease_until.map(Timestamp::as_millisecond),
            candidate.map(|candidate| candidate.0),
            id.0
        ],
    )?;
    Ok(Unit {
        state: to,
        attempt,
        holder,
        lease_until,
        candidate,
        requeued_at_work: match before.state {
            State::Requeueing => to == State::Queued,
            _ => leaves_the_unit_where_it_is(event) && before.requeued_at_work,
        },
        ..before
    })
}

const ATTEMPT: &str = "attempt";
const CANDIDATE: &str = "candidate";

const UNIT_COLUMNS: &str = concat!(
    "id, title, body, kind, state, attempt, holder, lease_until, created_at, refusals, candidate, starts_from, payload, key, priority,
  (SELECT json_group_array(name) FROM (SELECT name FROM label WHERE label.unit = unit.id ORDER BY name)), ",
    requeued_at_work!()
);

const CANDIDATE_COLUMNS: &str = "id, unit, attempt, commit_sha, base, handed_at, checked, checks, refusal, landed, put_backs, steps_from, broken_base, scope";

pub fn load_candidate(conn: &Connection, id: CandidateId) -> Result<Candidate, Error> {
    conn.query_row(
        &format!("SELECT {CANDIDATE_COLUMNS} FROM candidate WHERE id = ?1"),
        params![id.0],
        CandidateRow::read,
    )
    .optional()?
    .ok_or(Error::NoSuchCandidate(id))?
    .into_candidate()
}

struct CandidateRow {
    id: i64,
    unit: i64,
    attempt: i64,
    commit: String,
    base: String,
    handed_at: i64,
    checked: String,
    checks: String,
    refusal: Option<String>,
    landed: Option<String>,
    put_backs: i64,
    steps_from: Option<i64>,
    broken_base: Option<String>,
    scope: Option<String>,
}

impl CandidateRow {
    fn read(row: &Row<'_>) -> rusqlite::Result<CandidateRow> {
        Ok(CandidateRow {
            id: row.get(0)?,
            unit: row.get(1)?,
            attempt: row.get(2)?,
            commit: row.get(3)?,
            base: row.get(4)?,
            handed_at: row.get(5)?,
            checked: row.get(6)?,
            checks: row.get(7)?,
            refusal: row.get(8)?,
            landed: row.get(9)?,
            put_backs: row.get(10)?,
            steps_from: row.get(11)?,
            broken_base: row.get(12)?,
            scope: row.get(13)?,
        })
    }

    fn into_candidate(self) -> Result<Candidate, Error> {
        let unit = UnitId(self.unit);
        Ok(Candidate {
            id: CandidateId(self.id),
            unit,
            attempt: count(unit, "candidate.attempt", self.attempt)?,
            handed_at: timestamp(unit, "candidate.handed_at", self.handed_at)?,
            checked: json_of(unit, "candidate.checked", &self.checked)?,
            checks: json_of(unit, "candidate.checks", &self.checks)?,
            refusal: self
                .refusal
                .map(|text| json_of(unit, "candidate.refusal", &text))
                .transpose()?,
            put_backs: count(unit, "candidate.put_backs", self.put_backs)?,
            steps_from: self
                .steps_from
                .map(|seq| count(unit, "candidate.steps_from", seq))
                .transpose()?,
            commit: self.commit,
            base: self.base,
            landed: self.landed,
            broken_base: self.broken_base,
            scope: self.scope,
        })
    }
}

fn json_of(id: UnitId, column: &'static str, text: &str) -> Result<Value, Error> {
    serde_json::from_str(text).map_err(|_| Error::Corrupt {
        id,
        column,
        value: text.to_owned(),
    })
}

fn load(conn: &Connection, id: UnitId) -> Result<Unit, Error> {
    conn.query_row(
        &format!("SELECT {UNIT_COLUMNS} FROM unit WHERE id = ?1"),
        params![id.0],
        UnitRow::read,
    )
    .optional()?
    .ok_or(Error::NoSuchUnit(id))?
    .into_unit()
}

struct UnitRow {
    id: i64,
    title: String,
    body: String,
    kind: String,
    state: String,
    attempt: i64,
    holder: Option<String>,
    lease_until: Option<i64>,
    created_at: i64,
    refusals: i64,
    candidate: Option<i64>,
    starts_from: Option<String>,
    payload: String,
    key: Option<String>,
    priority: i64,
    labels: String,
    requeued_at_work: bool,
}

impl UnitRow {
    fn read(row: &Row<'_>) -> rusqlite::Result<UnitRow> {
        Ok(UnitRow {
            id: row.get(0)?,
            title: row.get(1)?,
            body: row.get(2)?,
            kind: row.get(3)?,
            state: row.get(4)?,
            attempt: row.get(5)?,
            holder: row.get(6)?,
            lease_until: row.get(7)?,
            created_at: row.get(8)?,
            refusals: row.get(9)?,
            candidate: row.get(10)?,
            starts_from: row.get(11)?,
            payload: row.get(12)?,
            key: row.get(13)?,
            priority: row.get(14)?,
            labels: row.get(15)?,
            requeued_at_work: row.get(16)?,
        })
    }

    fn into_unit(self) -> Result<Unit, Error> {
        let id = UnitId(self.id);
        Ok(Unit {
            id,
            state: parse(id, "state", &self.state)?,
            attempt: count(id, "attempt", self.attempt)?,
            lease_until: self
                .lease_until
                .map(|ms| timestamp(id, "lease_until", ms))
                .transpose()?,
            created_at: timestamp(id, "created_at", self.created_at)?,
            refusals: count(id, "refusals", self.refusals)?,
            candidate: self.candidate.map(CandidateId),
            title: self.title,
            body: self.body,
            kind: self.kind,
            holder: self.holder,
            starts_from: self.starts_from,
            payload: json_of(id, "payload", &self.payload)?,
            labels: serde_json::from_str(&self.labels).map_err(|_| Error::Corrupt {
                id,
                column: "label.name",
                value: self.labels.clone(),
            })?,
            key: self.key,
            priority: self.priority,
            requeued_at_work: self.requeued_at_work,
        })
    }
}

pub(crate) fn transitions_of(conn: &Connection, id: UnitId) -> Result<Vec<Transition>, Error> {
    store::transitions(conn, State::NAME, id.0)?
        .into_iter()
        .map(|row| typed_transition(id, row))
        .collect()
}

fn typed_transition(unit: UnitId, row: store::Transition) -> Result<Transition, Error> {
    let attempt = row
        .detail
        .get(ATTEMPT)
        .and_then(serde_json::Value::as_i64)
        .ok_or_else(|| Error::Corrupt {
            id: unit,
            column: "transition.detail",
            value: row.detail.to_string(),
        })?;
    Ok(Transition {
        issue_people: row
            .detail
            .get("issue_people")
            .map(IssuePeople::deserialize)
            .transpose()?,
        cause: row
            .detail
            .get("cause")
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()?
            .unwrap_or_default(),
        id: row.id,
        unit,
        at: row.at,
        from: parse(unit, "transition.from_state", &row.from)?,
        event: parse(unit, "transition.event", &row.event)?,
        to: parse(unit, "transition.to_state", &row.to)?,
        attempt: count(unit, "transition.detail", attempt)?,
        actor: row.actor,
        note: row.note,
        attempts: row
            .detail
            .get(ATTEMPTS)
            .map(|attempts| serde_json::from_value(attempts.clone()))
            .transpose()?,
        was: row
            .detail
            .get(edits::WAS)
            .map(|was| serde_json::from_value(was.clone()))
            .transpose()?,
    })
}

fn parse<T: FromStr>(id: UnitId, column: &'static str, value: &str) -> Result<T, Error> {
    value.parse().map_err(|_| Error::Corrupt {
        id,
        column,
        value: value.to_owned(),
    })
}

fn count(id: UnitId, column: &'static str, value: i64) -> Result<u32, Error> {
    u32::try_from(value).map_err(|_| Error::Corrupt {
        id,
        column,
        value: value.to_string(),
    })
}

fn timestamp(id: UnitId, column: &'static str, ms: i64) -> Result<Timestamp, Error> {
    Timestamp::from_millisecond(ms).map_err(|_| Error::Corrupt {
        id,
        column,
        value: ms.to_string(),
    })
}

#[test]
fn a_release_before_causes_is_unclassified() -> Result<(), Error> {
    let transition = typed_transition(
        UnitId(1),
        store::Transition {
            id: 1,
            machine: "unit".into(),
            subject: 1,
            at: Timestamp::UNIX_EPOCH,
            from: "claimed".into(),
            event: "release".into(),
            to: "queued".into(),
            actor: "lane".into(),
            note: "database is locked".into(),
            detail: json!({"attempt":1}),
        },
    )?;
    assert_eq!(transition.cause, Cause::Unclassified);
    Ok(())
}

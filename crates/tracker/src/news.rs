use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;
use std::path::PathBuf;
use std::str::FromStr;

use jiff::{SignedDuration, Timestamp};
use jobs::JobId;
use machines::Machine;
use machines::unit::{Event, State};
use rusqlite::{
    Connection, ErrorCode, OptionalExtension, Transaction, TransactionBehavior, named_params,
    params,
};
use serde::{Serialize, Serializer};
use store::Store;
use strum::EnumCount;

use crate::as_of::as_of;
use crate::blocked::{Blocker, WaitGraph};
use crate::conflicts_again::met_conflicts_again;
use crate::failed_stacks::failures_told;
use crate::flaky_tests::told_flaky;
use crate::held_watch::holds_told;
use crate::incidents::{Incident, IncidentUnit, incidents};
use crate::keeper_watch::keepers_still_failing;
use crate::landing_watch::stalls_not_over;
use crate::lane_waits::{
    LaneWait, PROGRAM_MISSING_ENDED, paused_for_the_missing_program, pauses_started,
};
use crate::manager_watch::manager_still_slow;
use crate::over_budget::told_over_budget;
use crate::planned_commands::went_wrong;
use crate::probes::Reminder;
use crate::questions::load_question;
use crate::requeues::{RequeueEnds, Requeued, StuckAgain, requeue_ends};
use crate::runs::{LANE_HOLDER_PREFIX, RunId};
use crate::waits::{Waiting, moving_without_the_owner, wait_of, waiting_since};
use crate::{Cause, Error, On, QuestionId, QuestionRef, Stands, UnitId};

pub const LONG_WAIT: SignedDuration = SignedDuration::from_mins(30);
pub(crate) const REMIND_AFTER: SignedDuration = SignedDuration::from_hours(3 * 24);
pub const LONG_FOLDER_WAIT: SignedDuration = SignedDuration::from_mins(5);
pub const SETTLED_AFTER: SignedDuration = SignedDuration::from_secs(5);
pub const LANDER_SEAT: u32 = 0;
pub const SIGN_IN_REFUSED: &str = "the provider refuses the sign-in";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, EnumCount, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NewsKind {
    QuestionAsked,
    UnitStuck,
    StuckAgain,
    BranchBroken,
    LaneLeftDown,
    RunEnded,
    LandingStalled,
    StackCheckFailed,
    #[deprecated(note = "use NewsKind::AllWaitOnTheOperator")]
    #[serde(rename = "all_wait_on_the_owner")]
    AllWaitOnTheOwner,
    WaitingOnPeople,
    HeldLong,
    PlannedCommandFailed,
    PlannedCommandMissed,
    KeeperFailing,
    ServiceManagerSlow,
    BranchOverBudget,
    ConflictsAgain,
    Landed,
    Finished,
    Refused,
    HandedBack,
    BranchMended,
    UsageLimit,
    LongWait,
    UsagePause,
    SignInRefused,
    RequeueWorked,
    FlakyTest,
    FolderWait,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Wake,
    Summary,
}

impl NewsKind {
    #[expect(
        deprecated,
        non_upper_case_globals,
        reason = "keep the old variant importable by factories that import NewsKind::AllWaitOnTheOwner directly"
    )]
    pub const AllWaitOnTheOperator: Self = Self::AllWaitOnTheOwner;

    pub const ALL: [NewsKind; NewsKind::COUNT] = [
        NewsKind::QuestionAsked,
        NewsKind::UnitStuck,
        NewsKind::StuckAgain,
        NewsKind::BranchBroken,
        NewsKind::LaneLeftDown,
        NewsKind::RunEnded,
        NewsKind::LandingStalled,
        NewsKind::StackCheckFailed,
        NewsKind::AllWaitOnTheOperator,
        NewsKind::WaitingOnPeople,
        NewsKind::HeldLong,
        NewsKind::PlannedCommandFailed,
        NewsKind::PlannedCommandMissed,
        NewsKind::KeeperFailing,
        NewsKind::ServiceManagerSlow,
        NewsKind::BranchOverBudget,
        NewsKind::ConflictsAgain,
        NewsKind::Landed,
        NewsKind::Finished,
        NewsKind::Refused,
        NewsKind::HandedBack,
        NewsKind::BranchMended,
        NewsKind::UsageLimit,
        NewsKind::LongWait,
        NewsKind::UsagePause,
        NewsKind::SignInRefused,
        NewsKind::RequeueWorked,
        NewsKind::FlakyTest,
        NewsKind::FolderWait,
    ];

    pub fn tier(self) -> Tier {
        match self {
            NewsKind::QuestionAsked
            | NewsKind::UnitStuck
            | NewsKind::StuckAgain
            | NewsKind::BranchBroken
            | NewsKind::LaneLeftDown
            | NewsKind::RunEnded
            | NewsKind::LandingStalled
            | NewsKind::StackCheckFailed
            | NewsKind::AllWaitOnTheOperator
            | NewsKind::WaitingOnPeople
            | NewsKind::HeldLong
            | NewsKind::PlannedCommandFailed
            | NewsKind::PlannedCommandMissed
            | NewsKind::KeeperFailing
            | NewsKind::ServiceManagerSlow
            | NewsKind::BranchOverBudget => Tier::Wake,
            NewsKind::ConflictsAgain
            | NewsKind::Landed
            | NewsKind::Finished
            | NewsKind::Refused
            | NewsKind::HandedBack
            | NewsKind::BranchMended
            | NewsKind::UsageLimit
            | NewsKind::LongWait
            | NewsKind::UsagePause
            | NewsKind::SignInRefused
            | NewsKind::RequeueWorked
            | NewsKind::FlakyTest
            | NewsKind::FolderWait => Tier::Summary,
        }
    }

    pub fn named(name: &str) -> Option<NewsKind> {
        NewsKind::ALL.into_iter().find(|kind| kind.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            NewsKind::QuestionAsked => "question_asked",
            NewsKind::UnitStuck => "unit_stuck",
            NewsKind::StuckAgain => "stuck_again",
            NewsKind::BranchBroken => "branch_broken",
            NewsKind::LaneLeftDown => "lane_left_down",
            NewsKind::RunEnded => "run_ended",
            NewsKind::LandingStalled => "landing_stalled",
            NewsKind::StackCheckFailed => "stack_check_failed",
            NewsKind::AllWaitOnTheOperator => "all_wait_on_the_owner",
            NewsKind::WaitingOnPeople => "waiting_on_people",
            NewsKind::HeldLong => "held_long",
            NewsKind::PlannedCommandFailed => "planned_command_failed",
            NewsKind::PlannedCommandMissed => "planned_command_missed",
            NewsKind::KeeperFailing => "keeper_failing",
            NewsKind::ServiceManagerSlow => "service_manager_slow",
            NewsKind::BranchOverBudget => "branch_over_budget",
            NewsKind::ConflictsAgain => "conflicts_again",
            NewsKind::Landed => "landed",
            NewsKind::Finished => "finished",
            NewsKind::Refused => "refused",
            NewsKind::HandedBack => "handed_back",
            NewsKind::BranchMended => "branch_mended",
            NewsKind::UsageLimit => "usage_limit",
            NewsKind::LongWait => "long_wait",
            NewsKind::UsagePause => "usage_pause",
            NewsKind::SignInRefused => "sign_in_refused",
            NewsKind::RequeueWorked => "requeue_worked",
            NewsKind::FlakyTest => "flaky_test",
            NewsKind::FolderWait => "folder_wait",
        }
    }

    pub fn told_when(self) -> &'static str {
        match self {
            NewsKind::QuestionAsked => {
                "a question is asked of you, with how many units wait on it. If the factory posts questions to an approver, it tells you when the question is posted to you or kept local. It treats an unposted question as yours after six minutes or when the run ends, whichever comes first"
            }
            NewsKind::UnitStuck => {
                "a unit gets stuck; units stuck for one machine-wide cause, each within 30 minutes of the one before, are one incident, and share an item that names those stuck since the last read"
            }
            NewsKind::StuckAgain => {
                "a unit gets stuck again for the cause it had before its latest requeue: told in place of unit_stuck; in an incident, its unit is marked instead"
            }
            NewsKind::BranchBroken => "the branch is found broken",
            NewsKind::LaneLeftDown => "a lane is left down",
            NewsKind::RunEnded => {
                "the run ends: with each unit it left waiting and on what, and how many it left ready to land, stuck and queued"
            }
            NewsKind::LandingStalled => {
                "finished pull requests have waited 45 minutes, and the time the factory lets a lone one wait for company on top, for one to land and none has: told once, by a run without a stack lander of its own, and again only if it stalls again after one landed or no late one was left; one a lane has taken back to repair is still left"
            }
            NewsKind::StackCheckFailed => {
                "a check of the stack lander fails on a group of pull requests or on one: told by the run that keeps the stack lander, with the pull requests in it, the tests that failed or the first error, and where its output is; the same failure is told once while the group is split, and again only when another test or error shows or once those pull requests passed, went back or changed"
            }
            NewsKind::AllWaitOnTheOperator => {
                "every unit left waits for a person to act, and some of them wait on you"
            }
            NewsKind::WaitingOnPeople => {
                "a pull request waits on you, or a pull request or question has waited three days on someone else, once per wait"
            }
            NewsKind::HeldLong => {
                "the factory has held back the unit first in line for more than an hour: told by a factory that watches for it, once for as long as the unit stays held, with what it waits on and the command that exempts it"
            }
            NewsKind::PlannedCommandFailed => {
                "a command planned with at fails: not told once it was planned again or dismissed"
            }
            NewsKind::PlannedCommandMissed => {
                "a command planned with at is missed: told with when it should have run and why it did not, and not once it was planned again or dismissed"
            }
            NewsKind::KeeperFailing => {
                "a keeper of any factory on this machine keeps failing: told by an open run, whose keeper looks every minute, once until the failing one recovers or is removed"
            }
            NewsKind::ServiceManagerSlow => {
                "the user's service manager left several calls of wf unanswered within ten minutes: told by an open run, whose keeper looks every minute, once until it answers in time again, with how many units it held and the command that clears the failed ones"
            }
            NewsKind::BranchOverBudget => {
                "a test file costs more on the branch itself than its budget lets it, so units are not refused for it: told by a factory that keeps them, once per file until no check has seen it for a day"
            }
            NewsKind::ConflictsAgain => {
                "a finished pull request conflicts with its base branch for the second time, which a lane is then already repairing: told once per pull request, with the files in conflict both times, or those of either time if none were in both"
            }
            NewsKind::Landed => "a unit lands, by the lander or through its pull request",
            NewsKind::Finished => "a unit is done without a landing",
            NewsKind::Refused => "a unit is refused",
            NewsKind::HandedBack => "a unit is handed back to the queue",
            NewsKind::BranchMended => "the branch passes again after it was broken",
            NewsKind::UsageLimit => "the usage limit ends a session",
            NewsKind::LongWait => "a session has waited 30 minutes",
            NewsKind::UsagePause => {
                "lanes pause for their provider's usage or outage, or because their worker's program is missing: lanes that paused since the last read until the same time for the same reason share one item; a missing program is told once for as long as it stays missing, in place of the units it handed back, and by the first unit handed back when no lane has paused for it"
            }
            NewsKind::SignInRefused => {
                "a provider refuses the sign-in of its sessions: told once for as long as it stays refused, however many lanes pause for it, in place of the units it handed back"
            }
            NewsKind::RequeueWorked => {
                "a requeue worked: told once, at the unit's first hand-off, finish or landing after it, unless it got stuck first"
            }
            NewsKind::FlakyTest => {
                "a test passes only when run again alone in a passing gate: told by a factory that keeps them, each test at most once a day"
            }
            NewsKind::FolderWait => {
                "a job has waited 5 minutes for a cargo build folder that another job holds: told once for each such wait"
            }
        }
    }
}

impl Display for NewsKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub transition: i64,
    pub question: i64,
    pub at: i64,
}

impl Cursor {
    pub const START: Cursor = Cursor {
        transition: 0,
        question: 0,
        at: 0,
    };

    pub fn before(conn: &Connection, at: Timestamp) -> Result<Cursor, Error> {
        let at = at.as_millisecond();
        let max = |sql: &str| -> Result<i64, Error> {
            Ok(conn
                .prepare_cached(sql)?
                .query_row(params![at], |row| row.get::<_, Option<i64>>(0))?
                .unwrap_or(0))
        };
        Ok(Cursor {
            transition: max("SELECT max(id) FROM transition WHERE at < ?1")?,
            question: max("SELECT max(id) FROM question WHERE created_at < ?1")?,
            at: at.saturating_sub(1),
        })
    }

    pub fn now(conn: &Connection, after: Cursor, now: Timestamp) -> Result<Cursor, Error> {
        let max = |sql: &str| -> Result<i64, Error> {
            Ok(conn
                .prepare_cached(sql)?
                .query_row([], |row| row.get::<_, Option<i64>>(0))?
                .unwrap_or(0))
        };
        Ok(Cursor {
            transition: max("SELECT max(id) FROM transition")?.max(after.transition),
            question: max("SELECT max(id) FROM question")?.max(after.question),
            at: after.settled_by(now).at,
        })
    }

    pub fn settled_by(self, now: Timestamp) -> Cursor {
        let settled = now
            .checked_sub(SETTLED_AFTER)
            .map_or(0, Timestamp::as_millisecond);
        Cursor {
            at: settled.max(self.at),
            ..self
        }
    }

    pub fn next_timed_news(
        self,
        conn: &Connection,
        wakes: impl Fn(NewsKind) -> bool,
    ) -> Result<Option<Timestamp>, Error> {
        let next: Option<i64> = conn.prepare_cached(
            "SELECT min(at) FROM (
               SELECT at FROM lane_left_down
               UNION ALL SELECT ended_at FROM run
               UNION ALL SELECT at FROM budget_output_read JOIN branch_over_budget USING (job)
               UNION ALL SELECT ended_at FROM effect WHERE kind IN (:gate, :sync)
               UNION ALL SELECT started_at FROM lane_wait WHERE :pause AND waits_on = 'usage'
               UNION ALL SELECT at FROM flaky_output_read WHERE :flaky
               UNION ALL SELECT at + :long FROM transition
                 WHERE :sessions AND machine = :unit AND event = :suspend
               UNION ALL SELECT started_at + :held FROM job_folder_wait WHERE :folders
             ) WHERE at > :after"
        )?.query_row(named_params! {
            ":after": self.at,
            ":gate": crate::GATE_BASE_STEP,
            ":sync": wakes(NewsKind::ConflictsAgain).then_some(crate::PULL_REQUEST_SYNC_STEP),
            ":pause": wakes(NewsKind::UsagePause) || wakes(NewsKind::SignInRefused),
            ":flaky": wakes(NewsKind::FlakyTest),
            ":long": i64::try_from(LONG_WAIT.as_millis()).unwrap_or(i64::MAX),
            ":sessions": wakes(NewsKind::LongWait),
            ":unit": State::NAME,
            ":suspend": Event::Suspend.to_string(),
            ":held": i64::try_from(LONG_FOLDER_WAIT.as_millis()).unwrap_or(i64::MAX),
            ":folders": wakes(NewsKind::FolderWait),
        }, |row| row.get(0))?;
        Ok(next
            .and_then(|ms| Timestamp::from_millisecond(ms).ok())
            .and_then(|at| at.checked_add(SETTLED_AFTER).ok()))
    }

    pub fn newly_waiting_on_owner(
        self,
        conn: &Connection,
        after: Cursor,
        now: Timestamp,
        posts_questions: bool,
    ) -> Result<Option<NewsItem>, Error> {
        if self.transition <= after.transition && self.question <= after.question {
            return Ok(None);
        }
        let moved_to = Cursor {
            transition: last_unit_move(conn, self)?,
            ..self
        };
        if moved_to.transition > after.transition || moved_to.question > after.question {
            all_wait_on_the_owner(conn, moved_to, now, posts_questions)
        } else {
            Ok(None)
        }
    }

    pub fn has_a_person_to_tell_of(
        self,
        conn: &Connection,
        after: Cursor,
        now: Timestamp,
        posts_questions: bool,
        wakes: impl Fn(NewsKind) -> bool,
    ) -> Result<bool, Error> {
        if (wakes(NewsKind::QuestionAsked) || wakes(NewsKind::WaitingOnPeople))
            && questions_due(conn, after, self, posts_questions)?
                .iter()
                .any(|due| wakes(due.kind))
        {
            return Ok(true);
        }
        Ok(wakes(NewsKind::WaitingOnPeople)
            && !waiting_on_people(conn, after, self, now)?.is_empty())
    }
}

impl Display for Cursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.transition, self.question, self.at)
    }
}

impl FromStr for Cursor {
    type Err = Error;

    fn from_str(text: &str) -> Result<Cursor, Error> {
        let wrong = || Error::NotACursor(text.to_owned());
        let parts: Vec<i64> = text
            .split('.')
            .map(|part| part.parse::<i64>().map_err(|_| wrong()))
            .collect::<Result<_, _>>()?;
        match parts.as_slice() {
            [transition, question, at] if parts.iter().all(|part| *part >= 0) => Ok(Cursor {
                transition: *transition,
                question: *question,
                at: *at,
            }),
            _ => Err(wrong()),
        }
    }
}

impl Serialize for Cursor {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(self)
    }
}

pub struct NewsSources {
    transition: i64,
    lane_wait: i64,
    effect: i64,
    unfinished: Vec<i64>,
    question: i64,
    ended_run: Option<i64>,
    over_budget: i64,
    flaky: i64,
    folder_wait: i64,
}

impl NewsSources {
    pub fn poll(
        conn: &Connection,
        previous: Option<&Self>,
        wakes: impl Fn(NewsKind) -> bool,
    ) -> Result<(Self, bool), Error> {
        let mut sources = conn
            .prepare_cached(
                "SELECT (SELECT coalesce(max(id), 0) FROM transition),
                    (SELECT coalesce(max(id), 0) FROM lane_wait),
                    (SELECT coalesce(max(id), 0) FROM effect),
                    (SELECT coalesce(max(id), 0) FROM question),
                    (SELECT id FROM run WHERE ended_at IS NOT NULL ORDER BY id DESC LIMIT 1),
                    (SELECT coalesce(max(rowid), 0) FROM branch_over_budget),
                    (SELECT coalesce(max(rowid), 0) FROM flaky_test),
                    (SELECT coalesce(max(id), 0) FROM job_folder_wait)",
            )?
            .query_row([], |row| {
                Ok(Self {
                    transition: row.get(0)?,
                    lane_wait: row.get(1)?,
                    effect: row.get(2)?,
                    unfinished: Vec::new(),
                    question: row.get(3)?,
                    ended_run: row.get(4)?,
                    over_budget: row.get(5)?,
                    flaky: row.get(6)?,
                    folder_wait: row.get(7)?,
                })
            })?;
        let ended = sources.check_effects(conn, previous)?;
        let changed = match previous {
            None => true,
            Some(old) => ended || sources.changed_since(conn, old, wakes)?,
        };
        Ok((sources, changed))
    }

    fn check_effects(&mut self, conn: &Connection, previous: Option<&Self>) -> Result<bool, Error> {
        let mut changed = false;
        if let Some(old) = previous {
            let mut ended =
                conn.prepare_cached("SELECT ended_at IS NOT NULL FROM effect WHERE id = ?1")?;
            for &id in &old.unfinished {
                if ended.query_row([id], |row| row.get::<_, bool>(0))? {
                    changed = true;
                } else {
                    self.unfinished.push(id);
                }
            }
        }
        let from = previous.map_or(0, |old| old.effect);
        if self.effect > from {
            let mut effects = conn.prepare_cached(
                "SELECT id, ended_at IS NOT NULL FROM effect
                 WHERE id > ?1 AND id <= ?2 AND (ended_at IS NULL OR ?3)
                   AND kind IN ('check', 'rebase', 'push', ?4, ?5, ?6, ?7)",
            )?;
            let mut rows = effects.query(params![
                from,
                self.effect,
                previous.is_some(),
                crate::AT_BASE_STEP,
                crate::GATE_BASE_STEP,
                crate::PULL_REQUEST_LANDED_STEP,
                crate::PULL_REQUEST_SYNC_STEP
            ])?;
            while let Some(row) = rows.next()? {
                if row.get::<_, bool>(1)? {
                    changed = true;
                } else {
                    self.unfinished.push(row.get(0)?);
                }
            }
        }
        Ok(changed)
    }

    fn changed_since(
        &self,
        conn: &Connection,
        old: &Self,
        wakes: impl Fn(NewsKind) -> bool,
    ) -> Result<bool, Error> {
        if self.question != old.question
            || self.ended_run != old.ended_run
            || self.over_budget != old.over_budget
            || (self.flaky != old.flaky && wakes(NewsKind::FlakyTest))
            || (self.folder_wait != old.folder_wait && wakes(NewsKind::FolderWait))
        {
            return Ok(true);
        }
        if self.lane_wait != old.lane_wait
            && (wakes(NewsKind::UsagePause) || wakes(NewsKind::SignInRefused))
            && conn
                .prepare_cached(
                    "SELECT EXISTS (SELECT 1 FROM lane_wait WHERE id > ?1 AND waits_on = 'usage')",
                )?
                .query_row([old.lane_wait], |row| row.get::<_, bool>(0))?
        {
            return Ok(true);
        }
        Ok(self.transition != old.transition
            && conn
                .prepare_cached(
                    "SELECT EXISTS (SELECT 1 FROM transition NOT INDEXED WHERE id > ?1 AND
                       ((machine = ?2 AND event != ?3) OR machine IN (?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)))",
                )?
                .query_row(
                    params![
                        old.transition,
                        State::NAME,
                        Event::Renew.to_string(),
                        machines::question::State::NAME,
                        machines::seat::State::NAME,
                        machines::landing_watch::State::NAME,
                        machines::failed_stack::State::NAME,
                        machines::held_watch::State::NAME,
                        machines::planned_command::State::NAME,
                        machines::keeper_watch::State::NAME,
                        machines::manager_watch::State::NAME
                    ],
                    |row| row.get::<_, bool>(0),
                )?)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewsItem {
    pub kind: NewsKind,
    pub at: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<UnitId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lane: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lanes: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incident: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause: Option<Cause>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub units: Option<Vec<IncidentUnit>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held_before: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requeued: Option<Requeued>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job: Option<JobId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_requests: Option<Vec<u64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failures: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub planned_command: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keeper: Option<String>,
    pub says: String,
}

impl NewsItem {
    fn new(kind: NewsKind, at: Timestamp, says: String) -> NewsItem {
        NewsItem {
            kind,
            at,
            unit: None,
            title: None,
            question: None,
            waiting: None,
            run: None,
            lane: None,
            commit: None,
            lanes: None,
            until: None,
            incident: None,
            cause: None,
            units: None,
            held_before: None,
            requeued: None,
            test: None,
            job: None,
            pull_request: None,
            files: None,
            check: None,
            pull_requests: None,
            failures: None,
            output: None,
            planned_command: None,
            keeper: None,
            says,
        }
    }

    fn of_unit(mut self, unit: UnitId, title: String) -> NewsItem {
        self.unit = Some(unit);
        self.title = Some(title);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct News {
    pub after: Cursor,
    pub cursor: Cursor,
    pub items: Vec<NewsItem>,
    pub not_as_of: Vec<NotAsOf>,
    reminders: Vec<Reminder>,
}

impl News {
    pub fn keep_told(&self, conn: &Connection) -> Result<(), Error> {
        let keep = || {
            let mut untold = Vec::new();
            for reminder in &self.reminders {
                if !reminder.was_told(conn)? {
                    untold.push(reminder);
                }
            }
            if untold.is_empty() {
                return Ok(());
            }
            let change = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            for reminder in untold {
                reminder.keep_told(&change)?;
            }
            Ok(change.commit()?)
        };
        match keep() {
            Err(Error::Sqlite(refused))
                if store::is_a_refused_write(&refused)
                    || refused.sqlite_error_code() == Some(ErrorCode::ReadOnly) =>
            {
                tracing::warn!(name: "news.reminder_not_kept", why = %refused, "news.reminder_not_kept");
                Ok(())
            }
            kept => kept,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum NotAsOf {
    LaneLeftDown {
        run: RunId,
        lane: String,
        at: Timestamp,
        why: String,
    },
    ProbeCheck {
        unit: UnitId,
        probe: String,
        arg: String,
        checked_at: Timestamp,
    },
    UnitsWaiting,
    DraftClose {
        units: Vec<UnitId>,
    },
}

impl Display for NotAsOf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NotAsOf::LaneLeftDown { run, lane, at, why } => write!(
                f,
                "{lane} of run {run} was left down at {at} and brought back since, so it is not among the news: {why}"
            ),
            NotAsOf::ProbeCheck {
                unit,
                probe,
                arg,
                checked_at,
            } => write!(
                f,
                "whether probe:{probe}:{arg}, which unit {unit} had long waited on, had been checked by then, and what it said, is not kept: a probe keeps only its latest check, and that came later, at {checked_at}"
            ),
            NotAsOf::UnitsWaiting => f.write_str(
                "what each unit needs is read from the needs there are now, since a need keeps no time: how many units wait on a blocker may have differed, and a need added or removed since can add or hide the news that every unit left waits for a person to act",
            ),
            NotAsOf::DraftClose { units } => {
                let units: Vec<String> = units.iter().map(ToString::to_string).collect();
                write!(
                    f,
                    "whether a draft pull request that failed to close kept a queued unit from being claimed is read as it is now, since that keeps no time (queued then, after an earlier claim: {}): it can add or hide the news that every unit left waits for a person to act",
                    units.join(", ")
                )
            }
        }
    }
}

fn time(table: &'static str, column: &'static str, ms: i64) -> Result<Timestamp, Error> {
    Timestamp::from_millisecond(ms).map_err(|_| Error::CorruptTime {
        table,
        column,
        value: ms,
    })
}

fn seat_name(conn: &Connection, seat: u32, scope: Option<&str>) -> Result<String, Error> {
    let name = crate::goal_lanes::name_of_goal_seat(conn, seat)?;
    Ok(if let Some(name) = name {
        format!("{name} ({LANE_HOLDER_PREFIX}{seat})")
    } else if seat == LANDER_SEAT || scope.is_some() {
        crate::lander_holder(scope)
    } else if seat == crate::STACK_LANDER_SEAT {
        String::from(crate::STACK_LANDER_ACTOR)
    } else {
        format!("{LANE_HOLDER_PREFIX}{seat}")
    })
}

struct Moved {
    id: i64,
    unit: UnitId,
    title: String,
    at: Timestamp,
    event: String,
    note: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PutBack {
    id: i64,
    at: Timestamp,
    unit: UnitId,
    title: String,
    onto: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Landing {
    id: i64,
    unit: UnitId,
    title: String,
    at: Timestamp,
    commit: Option<String>,
}

const ATTEMPT_OF_TRANSITION: &str = "json_extract(transition.detail, '$.attempt')";

fn failing_at(commit: &str) -> String {
    format!(
        "SELECT check_name, ended_at, unit FROM check_run WHERE commit_id = {commit} AND verdict = 'fail'
         UNION ALL
         SELECT json_extract(input, '$.check') AS check_name, ended_at, unit FROM effect
         WHERE kind = '{}' AND json_extract(input, '$.commit') = {commit}
           AND json_extract(result, '$.at_base') = 'fail'",
        crate::AT_BASE_STEP
    )
}

fn put_backs_onto() -> String {
    format!(
        "SELECT id, at, unit, title, candidate, cause, took_at,
           (SELECT json_extract(effect.result, '$.onto') FROM effect
            WHERE effect.unit = put.unit AND effect.attempt = put.attempt
              AND effect.kind = 'rebase' AND effect.result IS NOT NULL
              AND json_extract(effect.result, '$.rebase') = 'onto' AND effect.ended_at <= put.at
              AND effect.started_at >= put.took_at
            ORDER BY effect.seq DESC LIMIT 1) AS onto
         FROM (
           SELECT transition.id, transition.at, transition.subject AS unit, unit.title,
             {ATTEMPT_OF_TRANSITION} AS attempt,
             json_extract(transition.detail, '$.candidate') AS candidate,
             json_extract(transition.detail, '$.cause') AS cause,
             coalesce((SELECT max(took.at) FROM transition AS took
               WHERE took.machine = ?1 AND took.subject = transition.subject AND took.event = ?3
                 AND took.id < transition.id), 0) AS took_at
           FROM transition JOIN unit ON unit.id = transition.subject
           WHERE transition.machine = ?1 AND transition.event = ?2) AS put"
    )
}

pub(crate) fn bases_that_put_back(conn: &Connection) -> Result<BTreeMap<i64, String>, Error> {
    Ok(conn
        .prepare_cached(&format!(
            "SELECT candidate, onto FROM ({}) AS put
             WHERE candidate IS NOT NULL AND onto IS NOT NULL
               AND coalesce(cause, ?4) IN (?4, ?5) AND EXISTS (
                 SELECT 1 FROM ({}) AS failing
                 WHERE failing.unit = put.unit AND failing.ended_at BETWEEN put.took_at AND put.at)
             ORDER BY id",
            put_backs_onto(),
            failing_at("put.onto")
        ))?
        .query_map(
            params![
                State::NAME,
                Event::PutBack.to_string(),
                Event::Take.to_string(),
                Cause::Unclassified.to_string(),
                serde_json::to_string(&Cause::broken_base())?
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?
        .collect::<Result<_, _>>()?)
}

fn broken_put_backs(conn: &Connection) -> Result<Vec<PutBack>, Error> {
    let rows: Vec<(i64, i64, i64, String, String)> = conn
        .prepare_cached(&format!(
            "SELECT id, at, unit, title, onto FROM ({}) AS put
             WHERE onto IS NOT NULL AND EXISTS (
               SELECT 1 FROM ({}) AS failing WHERE failing.ended_at <= put.at)
             ORDER BY id",
            put_backs_onto(),
            failing_at("put.onto")
        ))?
        .query_map(
            params![
                State::NAME,
                Event::PutBack.to_string(),
                Event::Take.to_string()
            ],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )?
        .collect::<Result<_, _>>()?;
    rows.into_iter()
        .map(|(id, at, unit, title, onto)| {
            Ok(PutBack {
                id,
                at: time("transition", "at", at)?,
                unit: UnitId(unit),
                title,
                onto,
            })
        })
        .collect()
}

fn landings(conn: &Connection) -> Result<Vec<Landing>, Error> {
    let landed_by_pull_request = format!(
        "SELECT json_extract(effect.input, '$.commit') FROM effect
         WHERE effect.unit = transition.subject
           AND (transition.event = ?5 OR effect.attempt = {ATTEMPT_OF_TRANSITION})
           AND effect.result IS NOT NULL
           AND (effect.kind = ?3 OR (effect.kind = 'push' AND json_extract(effect.result, '$.push') = 'landed'))
         ORDER BY effect.id DESC LIMIT 1"
    );
    let rows: Vec<(i64, i64, String, i64, Option<String>)> = conn
        .prepare_cached(&format!(
            "SELECT transition.id, transition.subject, unit.title, transition.at,
               CASE WHEN transition.event = ?2 THEN candidate.landed ELSE ({landed_by_pull_request}) END
             FROM transition JOIN unit ON unit.id = transition.subject
             LEFT JOIN candidate ON candidate.id = json_extract(transition.detail, '$.candidate')
             WHERE transition.machine = ?1
               AND (transition.event = ?2
                 OR (transition.event IN (?4, ?5) AND EXISTS ({landed_by_pull_request})))
             ORDER BY transition.id"
        ))?
        .query_map(
            params![
                State::NAME,
                Event::Land.to_string(),
                crate::PULL_REQUEST_LANDED_STEP,
                Event::Finish.to_string(),
                Event::Settle.to_string()
            ],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )?
        .collect::<Result<_, _>>()?;
    rows.into_iter()
        .map(|(id, unit, title, at, commit)| {
            Ok(Landing {
                id,
                unit: UnitId(unit),
                title,
                at: time("transition", "at", at)?,
                commit,
            })
        })
        .collect()
}

fn usage_limited(conn: &Connection, usage_limit_ended: &str) -> Result<Vec<i64>, Error> {
    Ok(conn
        .prepare_cached(&format!(
            "SELECT id FROM transition
             WHERE machine = ?1 AND event IN ('release', 'put_back', 'expire', 'escalate')
               AND (json_extract(detail,'$.cause') = 'provider_limit'
                 OR (json_type(detail,'$.cause') IS NULL AND substr(note, 1, length(?2)) = ?2))
             UNION
             SELECT min(transition.id) FROM transition
             WHERE transition.machine = ?1 AND transition.event IN ('release', 'put_back', 'expire', 'escalate')
               AND json_type(transition.detail,'$.cause') IS NULL
               AND EXISTS (SELECT 1 FROM attempt_not_counted
                 WHERE attempt_not_counted.unit = transition.subject
                   AND attempt_not_counted.attempt = {ATTEMPT_OF_TRANSITION}
                   AND substr(attempt_not_counted.why, 1, length(?2)) = ?2
                   AND attempt_not_counted.at <= transition.at)
             GROUP BY transition.subject, {ATTEMPT_OF_TRANSITION}
             ORDER BY 1"
        ))?
        .query_map(params![State::NAME, usage_limit_ended], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

struct HandedBackUnserved {
    transition: i64,
    missing: String,
}

fn handed_back_for_a_missing_program(conn: &Connection) -> Result<Vec<HandedBackUnserved>, Error> {
    Ok(conn
        .prepare_cached(&format!(
            "SELECT transition.id, attempt_not_counted.why
             FROM transition JOIN attempt_not_counted
               ON attempt_not_counted.unit = transition.subject
              AND attempt_not_counted.attempt = {ATTEMPT_OF_TRANSITION}
             WHERE transition.machine = ?1 AND transition.event = 'release'
               AND substr(attempt_not_counted.why, 1, length(?2)) = ?2
             ORDER BY transition.id"
        ))?
        .query_map(params![State::NAME, PROGRAM_MISSING_ENDED], |row| {
            Ok(HandedBackUnserved {
                transition: row.get(0)?,
                missing: row.get(1)?,
            })
        })?
        .collect::<Result<_, _>>()?)
}

fn refused_for_the_sign_in(conn: &Connection) -> Result<Vec<i64>, Error> {
    Ok(conn
        .prepare_cached(
            "SELECT id FROM transition WHERE machine = ?1 AND event = ?2
               AND json_extract(detail, '$.cause') = 'provider_sign_in'",
        )?
        .query_map(params![State::NAME, Event::Release.to_string()], |row| {
            row.get(0)
        })?
        .collect::<Result<_, _>>()?)
}

fn told_elsewhere(
    conn: &Connection,
    unserved: &[HandedBackUnserved],
    transition: i64,
    cursor: Cursor,
) -> Result<bool, Error> {
    let Some(this) = unserved.iter().find(|back| back.transition == transition) else {
        return Ok(false);
    };
    Ok(unserved
        .iter()
        .any(|back| back.transition < transition && back.missing == this.missing)
        || paused_for_the_missing_program(conn, &this.missing, cursor.at)?)
}

struct RedBase {
    at: Timestamp,
    unit: UnitId,
    title: String,
    base: String,
    check: String,
}

fn red_bases(conn: &Connection) -> Result<Vec<RedBase>, Error> {
    let rows: Vec<(i64, i64, String, String, String)> = conn
        .prepare_cached(
            "SELECT at, unit, title, base, check_name FROM (
               SELECT effect.id, effect.ended_at AS at, effect.unit, unit.title,
                 json_extract(effect.result, '$.base') AS base,
                 json_extract(effect.input, '$.check') AS check_name,
                 json_extract(effect.result, '$.known.verdict') AS known
               FROM effect JOIN unit ON unit.id = effect.unit
               WHERE effect.kind = ?1 AND effect.result IS NOT NULL) AS gate
             WHERE base IS NOT NULL AND check_name IS NOT NULL
               AND (known = 'fail' OR EXISTS (SELECT 1 FROM check_run AS failed
                 WHERE failed.commit_id = gate.base AND failed.check_name = gate.check_name
                   AND failed.verdict = 'fail'))
               AND NOT EXISTS (SELECT 1 FROM check_run AS passed
                 WHERE passed.check_name = gate.check_name AND passed.verdict = 'pass'
                   AND passed.ended_at > gate.at)
             ORDER BY id",
        )?
        .query_map(params![crate::GATE_BASE_STEP], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    let mut seen = BTreeSet::new();
    rows.into_iter()
        .filter(|(_, _, _, _, check)| seen.insert(check.clone()))
        .map(|(at, unit, title, base, check)| {
            Ok(RedBase {
                at: time("effect", "ended_at", at)?,
                unit: UnitId(unit),
                title,
                base,
                check,
            })
        })
        .collect()
}

fn first_of_each_break(put_backs: &[PutBack]) -> Vec<&PutBack> {
    let mut seen = BTreeSet::new();
    put_backs
        .iter()
        .filter(|put_back| seen.insert(put_back.onto.as_str()))
        .collect()
}

pub fn news(
    conn: &Connection,
    after: Cursor,
    now: Timestamp,
    usage_limit_ended: &str,
) -> Result<News, Error> {
    let news = NewsReader {
        usage_limit_ended,
        posts_questions: false,
    }
    .read(conn, after, now)?;
    news.keep_told(conn)?;
    Ok(news)
}

pub fn news_up_to(
    store: &Store,
    after: Cursor,
    upto: Timestamp,
    now: Timestamp,
    usage_limit_ended: &str,
) -> Result<News, Error> {
    let news = NewsReader {
        usage_limit_ended,
        posts_questions: false,
    }
    .up_to(store, after, upto, now)?;
    news.keep_told(store.sql()?)?;
    Ok(news)
}

pub struct NewsReader<'a> {
    pub usage_limit_ended: &'a str,
    pub posts_questions: bool,
}

impl NewsReader<'_> {
    pub fn read(&self, conn: &Connection, after: Cursor, now: Timestamp) -> Result<News, Error> {
        read(
            conn,
            after,
            Cursor::now(conn, after, now)?,
            now,
            self.usage_limit_ended,
            self.posts_questions,
        )
    }

    pub fn up_to(
        &self,
        store: &Store,
        after: Cursor,
        upto: Timestamp,
        now: Timestamp,
    ) -> Result<News, Error> {
        if now.duration_since(upto) < SETTLED_AFTER {
            return Err(Error::NewsNotSettled { at: upto, now });
        }
        let (conn, last) = as_of(store, upto)?;
        let cursor = Cursor {
            transition: last.transition.max(after.transition),
            question: last.question.max(after.question),
            at: last.at.max(after.at),
        };
        let mut news = read(
            &conn,
            after,
            cursor,
            upto,
            self.usage_limit_ended,
            self.posts_questions,
        )?;
        news.not_as_of
            .splice(0..0, lanes_brought_back(&conn, after, cursor)?);
        news.not_as_of.push(NotAsOf::UnitsWaiting);
        let units = queued_after_a_fence(&conn, upto)?;
        if !units.is_empty() {
            news.not_as_of.push(NotAsOf::DraftClose { units });
        }
        Ok(news)
    }
}

fn queued_after_a_fence(conn: &Connection, upto: Timestamp) -> Result<Vec<UnitId>, Error> {
    Ok(conn
        .prepare_cached(
            "SELECT unit.id FROM unit JOIN fence ON fence.unit = unit.id
             WHERE unit.state = ?1 AND fence.at < ?2 ORDER BY unit.id",
        )?
        .query_map(
            params![State::Queued.to_string(), upto.as_millisecond()],
            |row| row.get(0).map(UnitId),
        )?
        .collect::<Result<_, _>>()?)
}

fn lanes_brought_back(
    conn: &Connection,
    after: Cursor,
    cursor: Cursor,
) -> Result<Vec<NotAsOf>, Error> {
    use machines::seat::{Event, State};
    let rows: Vec<(i64, u32, i64, String, Option<String>)> = conn
        .prepare_cached(
            "SELECT json_extract(downed.detail, '$.run') AS run, downed.subject, downed.at, downed.note,
               (SELECT scope FROM scope_seat WHERE seat = downed.subject)
             FROM main.transition AS downed
             WHERE downed.machine = ?1 AND downed.event IN (?2, ?3) AND downed.at > ?4 AND downed.at <= ?5
               AND NOT EXISTS (SELECT 1 FROM lane_left_down AS kept
                 WHERE kept.run = json_extract(downed.detail, '$.run') AND kept.lane = downed.subject
                   AND kept.at = downed.at)
               AND NOT EXISTS (SELECT 1 FROM transition AS back
                 WHERE back.machine = ?1 AND back.subject = downed.subject AND back.id > downed.id
                   AND json_extract(back.detail, '$.run') = json_extract(downed.detail, '$.run')
                   AND back.event IN (?6, ?7, ?8))
             ORDER BY downed.at, downed.id",
        )?
        .query_map(
            params![
                State::NAME,
                Event::DiedFast.to_string(),
                Event::BuildUnread.to_string(),
                after.at,
                cursor.at,
                Event::Up.to_string(),
                Event::Retry.to_string(),
                Event::Restart.to_string()
            ],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )?
        .collect::<Result<_, _>>()?;
    rows.into_iter()
        .map(|(run, seat, at, why, scope)| {
            Ok(NotAsOf::LaneLeftDown {
                run: RunId(run),
                lane: seat_name(conn, seat, scope.as_deref())?,
                at: time("transition", "at", at)?,
                why,
            })
        })
        .collect()
}

struct QuestionDue {
    question: crate::Question,
    kind: NewsKind,
    at: Timestamp,
    action: String,
}

fn questions_due(
    conn: &Connection,
    after: Cursor,
    cursor: Cursor,
    posts_questions: bool,
) -> Result<Vec<QuestionDue>, Error> {
    let questions: Vec<(i64, Option<String>, Option<i64>)> = conn
        .prepare_cached(&format!(
            "SELECT id, CASE WHEN asked_you = 0 THEN recipient END,
                 CASE WHEN asked_you = 0 THEN posted_at + ?3
                      ELSE {} END AS tell_at
             FROM question WHERE id <= ?2 AND resolved_at IS NULL
               AND ((asked_you IS NOT 0 AND id > ?1)
                 OR (tell_at > ?4 AND tell_at <= ?5))
             ORDER BY id",
            crate::questions::tell_question_at()
        ))?
        .query_map(
            params![
                after.question,
                cursor.question,
                REMIND_AFTER.as_secs() * 1000,
                after.at,
                cursor.at
            ],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?
        .collect::<Result<_, _>>()?;
    let mut due = Vec::new();
    for (id, other, tell_at) in questions {
        let question = load_question(conn, &QuestionRef::Id(QuestionId(id)))?;
        let (kind, at, action) = if let Some(login) = other {
            let Some(at) = tell_at else { continue };
            (
                NewsKind::WaitingOnPeople,
                time("question", "posted_at", at)?,
                format!("has waited three days for an answer from {login}"),
            )
        } else {
            let at = if posts_questions
                && tell_at != Some(question.created_at.as_millisecond())
                && crate::question_approver(conn, question.asked_by)?.is_some()
            {
                let Some(at) = tell_at.filter(|at| *at > after.at && *at <= cursor.at) else {
                    continue;
                };
                time("question", "posted_at", at)?
            } else if id > after.question {
                question.created_at
            } else {
                continue;
            };
            (NewsKind::QuestionAsked, at, String::from("is asked"))
        };
        due.push(QuestionDue {
            question,
            kind,
            at,
            action,
        });
    }
    Ok(due)
}

fn read(
    conn: &Connection,
    after: Cursor,
    cursor: Cursor,
    now: Timestamp,
    usage_limit_ended: &str,
    posts_questions: bool,
) -> Result<News, Error> {
    let window = |id: i64| id > after.transition && id <= cursor.transition;
    let mut items = Vec::new();
    let mut not_as_of = Vec::new();
    let graph = WaitGraph::read(conn)?;
    for QuestionDue {
        question,
        kind,
        at,
        action,
    } in questions_due(conn, after, cursor, posts_questions)?
    {
        let waiting = graph.count_above(Blocker::Question(question.id));
        let count = if waiting == 1 {
            String::from("1 unit waits")
        } else {
            format!("{waiting} units wait")
        };
        let says = format!(
            "{} {:?} {action}, and {count} on it",
            question.reference(),
            question.title
        );
        let mut item = NewsItem::new(kind, at, says);
        item.question = Some(question.reference().to_string());
        item.title = Some(question.title);
        item.waiting = Some(waiting);
        items.push(item);
    }
    let put_backs = broken_put_backs(conn)?;
    for first in first_of_each_break(&put_backs) {
        if !window(first.id) {
            continue;
        }
        let failing = failing_checks(conn, &first.onto)?;
        let mut item = NewsItem::new(
            NewsKind::BranchBroken,
            first.at,
            if failing.is_empty() {
                format!("the branch is broken at {}", first.onto)
            } else {
                format!(
                    "the branch is broken at {}: {} fails",
                    first.onto,
                    failing.join(", ")
                )
            },
        )
        .of_unit(first.unit, first.title.clone());
        item.commit = Some(first.onto.clone());
        items.push(item);
    }
    for red in red_bases(conn)? {
        let at = red.at.as_millisecond();
        if at <= after.at || at > cursor.at {
            continue;
        }
        let mut item = NewsItem::new(
            NewsKind::BranchBroken,
            red.at,
            format!(
                "the branch is broken at {}: {} fails there, so the gate passes work that adds no failure to it",
                red.base, red.check
            ),
        )
        .of_unit(red.unit, red.title.clone());
        item.commit = Some(red.base.clone());
        items.push(item);
    }
    let landed = landings(conn)?;
    let mut previous = 0;
    for landing in &landed {
        if window(landing.id) {
            let mut item = NewsItem::new(NewsKind::Landed, landing.at, landed_in_words(landing))
                .of_unit(landing.unit, landing.title.clone());
            item.commit.clone_from(&landing.commit);
            items.push(item);
            if let Some(broken) = put_backs
                .iter()
                .find(|put_back| put_back.id > previous && put_back.id < landing.id)
            {
                let mut item = NewsItem::new(
                    NewsKind::BranchMended,
                    landing.at,
                    format!("the branch passes again, broken since {}", broken.onto),
                )
                .of_unit(landing.unit, landing.title.clone());
                item.commit.clone_from(&landing.commit);
                items.push(item);
            }
        }
        previous = landing.id;
    }
    let limited = usage_limited(conn, usage_limit_ended)?;
    let unserved = handed_back_for_a_missing_program(conn)?;
    let not_signed_in = refused_for_the_sign_in(conn)?;
    let moved: Vec<Moved> = conn
        .prepare_cached(
            "SELECT transition.id, transition.subject, unit.title, transition.at, transition.event, transition.note
             FROM transition JOIN unit ON unit.id = transition.subject
             WHERE transition.machine = ?1 AND transition.id > ?2 AND transition.id <= ?3
               AND transition.event IN ('escalate', 'finish', 'refuse', 'release', 'put_back', 'expire', 'hand_off', 'land', 'vouch')
             ORDER BY transition.id",
        )?
        .query_map(
            params![State::NAME, after.transition, cursor.transition],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                ))
            },
        )?
        .map(|row| {
            let (id, unit, title, at, event, note) = row?;
            Ok(Moved {
                id,
                unit: UnitId(unit),
                title,
                at: time("transition", "at", at)?,
                event,
                note,
            })
        })
        .collect::<Result<_, Error>>()?;
    let incidents = incidents(conn)?;
    let requeues = requeue_ends(conn, after.transition, cursor.transition)?;
    for moved in moved {
        let usage = limited.contains(&moved.id);
        let event = |event: Event| moved.event == event.to_string();
        let mut kinds = Vec::new();
        if usage {
            kinds.push(NewsKind::UsageLimit);
        }
        if event(Event::Escalate) {
            if !incidents.iter().any(|incident| incident.holds(moved.id)) {
                match requeues.stuck_again.get(&moved.id) {
                    Some(again) => items.push(stuck_again(&moved, again)),
                    None => kinds.push(NewsKind::UnitStuck),
                }
            }
        } else if event(Event::Refuse) {
            kinds.push(NewsKind::Refused);
        } else if event(Event::Release)
            && !usage
            && !not_signed_in.contains(&moved.id)
            && !told_elsewhere(conn, &unserved, moved.id, cursor)?
        {
            kinds.push(NewsKind::HandedBack);
        } else if event(Event::Vouch)
            || (event(Event::Finish) && !landed.iter().any(|landing| landing.id == moved.id))
        {
            kinds.push(NewsKind::Finished);
        }
        for kind in kinds {
            items.push(
                NewsItem::new(kind, moved.at, moved.note.clone())
                    .of_unit(moved.unit, moved.title.clone()),
            );
        }
        if let Some(requeued) = requeues.worked.get(&moved.id) {
            let landing = landed.iter().find(|landing| landing.id == moved.id);
            items.push(requeue_worked(&moved, landing, requeued));
        }
    }
    items.extend(
        incidents
            .iter()
            .filter_map(|incident| incident_in_window(incident, &requeues, after, cursor)),
    );
    items.extend(long_waits(conn, after, cursor, &mut not_as_of)?);
    let mut reminders = Vec::new();
    for wait in waiting_on_people(conn, after, cursor, now)? {
        items.push(wait.item);
        reminders.extend(wait.reminders);
    }
    let left_down: Vec<(i64, u32, String, i64, Option<String>)> = conn
        .prepare_cached(
            "SELECT run, lane, why, at, (SELECT scope FROM scope_seat WHERE seat = lane_left_down.lane)
             FROM lane_left_down WHERE at > ?1 AND at <= ?2",
        )?
        .query_map(params![after.at, cursor.at], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    for (run, seat, why, at, scope) in left_down {
        let lane = seat_name(conn, seat, scope.as_deref())?;
        let mut item = NewsItem::new(
            NewsKind::LaneLeftDown,
            time("lane_left_down", "at", at)?,
            format!("{lane} is left down: {why}"),
        );
        item.run = Some(RunId(run));
        item.lane = Some(lane);
        items.push(item);
    }
    for stall in stalls_not_over(conn, after.transition, cursor.transition)? {
        let mut item = NewsItem::new(
            NewsKind::LandingStalled,
            time("transition", "at", stall.at)?,
            stall.says,
        );
        item.run = Some(stall.run);
        items.push(item);
    }
    for told in failures_told(conn, after.transition, cursor.transition)? {
        let mut item = NewsItem::new(
            NewsKind::StackCheckFailed,
            time("transition", "at", told.at)?,
            told.says,
        );
        item.job = Some(told.failed.job);
        item.check = Some(told.failed.check);
        item.pull_requests = Some(told.failed.pull_requests);
        item.failures = Some(told.failed.failures);
        item.output = Some(told.failed.output);
        items.push(item);
    }
    for told in holds_told(conn, after.transition, cursor.transition)? {
        items.push(
            NewsItem::new(
                NewsKind::HeldLong,
                time("transition", "at", told.at)?,
                told.says,
            )
            .of_unit(told.unit, told.title),
        );
    }
    for wrong in went_wrong(conn, after.transition, cursor.transition)? {
        let kind = match wrong.command.state {
            machines::planned_command::State::Missed => NewsKind::PlannedCommandMissed,
            _ => NewsKind::PlannedCommandFailed,
        };
        let mut item = NewsItem::new(kind, wrong.at, wrong.says);
        item.planned_command = Some(wrong.command.id);
        items.push(item);
    }
    for told in keepers_still_failing(conn, after.transition, cursor.transition)? {
        let mut item = NewsItem::new(
            NewsKind::KeeperFailing,
            time("transition", "at", told.at)?,
            told.says,
        );
        item.keeper = Some(told.keeper);
        items.push(item);
    }
    for told in manager_still_slow(conn, after.transition, cursor.transition)? {
        items.push(NewsItem::new(
            NewsKind::ServiceManagerSlow,
            time("transition", "at", told.at)?,
            told.says,
        ));
    }
    items.extend(usage_pauses(conn, &unserved, after, cursor)?);
    items.extend(flaky_tests(conn, after, cursor)?);
    items.extend(over_budget(conn, after, cursor)?);
    items.extend(folder_waits(conn, after, cursor)?);
    items.extend(conflicts_again(conn, after, cursor)?);
    let ended: Vec<(i64, i64, bool, bool)> = conn
        .prepare_cached("SELECT id, ended_at, out_of_work_at IS NOT NULL, finished_at IS NOT NULL FROM run WHERE ended_at > ?1 AND ended_at <= ?2")?
        .query_map(params![after.at, cursor.at], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<Result<_, _>>()?;
    for (run, at, out_of_work, finished) in ended {
        let ended = if out_of_work {
            "ran out of work and ended"
        } else if finished {
            "finished what was in flight and ended"
        } else {
            "ended"
        };
        let mut item = NewsItem::new(
            NewsKind::RunEnded,
            time("run", "ended_at", at)?,
            match crate::left::read(conn, RunId(run))? {
                Some(left) => format!("run {run} {ended}. {left}"),
                None => format!("run {run} {ended}"),
            },
        );
        item.run = Some(RunId(run));
        items.push(item);
    }
    if let Some(item) = cursor.newly_waiting_on_owner(conn, after, now, posts_questions)? {
        items.push(item);
    }
    items.sort_by_key(|item| item.at);
    Ok(News {
        after,
        cursor,
        items,
        not_as_of,
        reminders,
    })
}

fn stuck_again(moved: &Moved, again: &StuckAgain) -> NewsItem {
    let StuckAgain { cause, requeued } = again;
    let mut item = NewsItem::new(
        NewsKind::StuckAgain,
        moved.at,
        format!(
            "stuck again for the same cause, {cause}, after {requeued}: {}",
            moved.note
        ),
    )
    .of_unit(moved.unit, moved.title.clone());
    item.cause = Some(cause.clone());
    item.requeued = Some(requeued.clone());
    item
}

fn requeue_worked(moved: &Moved, landing: Option<&Landing>, requeued: &Requeued) -> NewsItem {
    let did = match landing {
        Some(landing) => landed_in_words(landing),
        None if moved.event == Event::Finish.to_string() => String::from("finished"),
        None => String::from("handed off"),
    };
    let mut item = NewsItem::new(
        NewsKind::RequeueWorked,
        moved.at,
        format!("{did} after {requeued}"),
    )
    .of_unit(moved.unit, moved.title.clone());
    item.requeued = Some(requeued.clone());
    item
}

fn landed_in_words(landing: &Landing) -> String {
    match &landing.commit {
        Some(commit) => format!("landed {commit}"),
        None => String::from("landed"),
    }
}

fn incident_in_window(
    incident: &Incident,
    requeues: &RequeueEnds,
    after: Cursor,
    cursor: Cursor,
) -> Option<NewsItem> {
    let mut at = None;
    let mut joined: Vec<IncidentUnit> = Vec::new();
    let mut before = BTreeSet::new();
    for escalation in &incident.escalations {
        if escalation.id <= after.transition {
            before.insert(escalation.stuck.unit);
        } else if escalation.id <= cursor.transition {
            at.get_or_insert(escalation.at);
            let stuck = IncidentUnit {
                stuck_again: requeues
                    .stuck_again
                    .get(&escalation.id)
                    .map(|again| again.requeued.clone()),
                ..escalation.stuck.clone()
            };
            match joined.iter_mut().find(|known| known.unit == stuck.unit) {
                Some(known) => *known = stuck,
                None => joined.push(stuck),
            }
        }
    }
    for again in &joined {
        before.remove(&again.unit);
    }
    let held_before = u32::try_from(before.len()).unwrap_or(u32::MAX);
    let mut item = NewsItem::new(
        NewsKind::UnitStuck,
        at?,
        incident_in_words(&incident.cause, joined.len(), held_before),
    );
    item.incident = Some(incident.id);
    item.cause = Some(incident.cause.clone());
    item.units = Some(joined);
    item.held_before = Some(held_before);
    Some(item)
}

fn incident_in_words(cause: &Cause, joined: usize, held_before: u32) -> String {
    let units = match joined {
        1 => String::from("1 unit is"),
        joined => format!("{joined} units are"),
    };
    let since = match held_before {
        0 => String::new(),
        before => format!(", after {before} before in the same incident"),
    };
    format!("{units} stuck for one machine-wide cause, {cause}{since}")
}

fn usage_pauses(
    conn: &Connection,
    unserved: &[HandedBackUnserved],
    after: Cursor,
    cursor: Cursor,
) -> Result<Vec<NewsItem>, Error> {
    let mut pauses: Vec<(Timestamp, Timestamp, String, Vec<String>)> = Vec::new();
    let mut refused = BTreeSet::new();
    let mut items = Vec::new();
    for pause in pauses_started(conn, after.at, cursor.at)? {
        if let Some(refusal) = sign_in_refusal(&pause.why) {
            if refused.insert(refusal.to_owned()) && !paused_before(conn, &pause, refusal)? {
                items.push(NewsItem::new(
                    NewsKind::SignInRefused,
                    pause.started_at,
                    pause.why,
                ));
            }
            continue;
        }
        let Some(until) = pause.until else {
            continue;
        };
        let missing = pause.missing_program();
        let told_before = match missing {
            Some(missing) => {
                paused_for_the_missing_program(conn, missing, after.at)?
                    || unserved
                        .iter()
                        .any(|back| back.transition <= after.transition && back.missing == missing)
            }
            None => paused_the_same_before(conn, &pause, until, after.at)?,
        };
        if told_before {
            continue;
        }
        let retried = missing.is_some();
        match pauses
            .iter_mut()
            .find(|(_, same_until, why, _)| (retried || *same_until == until) && *why == pause.why)
        {
            Some((_, last_until, _, lanes)) => {
                *last_until = until.max(*last_until);
                if !lanes.contains(&pause.holder) {
                    lanes.push(pause.holder);
                }
            }
            None => pauses.push((pause.started_at, until, pause.why, vec![pause.holder])),
        }
    }
    items.extend(pauses.into_iter().map(|(at, until, why, lanes)| {
        let mut item = NewsItem::new(
            NewsKind::UsagePause,
            at,
            paused_in_words(&lanes, until, &why),
        );
        item.lanes = Some(lanes);
        item.until = Some(until);
        item
    }));
    Ok(items)
}

fn sign_in_refusal(why: &str) -> Option<&str> {
    let (_, said) = why.split_once(": ")?;
    said.starts_with(SIGN_IN_REFUSED)
        .then(|| why.split_once(" (").map_or(why, |(refusal, _)| refusal))
}

fn paused_the_same_before(
    conn: &Connection,
    pause: &LaneWait,
    until: Timestamp,
    upto: i64,
) -> Result<bool, Error> {
    Ok(conn.prepare_cached("SELECT EXISTS (SELECT 1 FROM lane_wait
         WHERE waits_on = 'usage' AND holder = ?1 AND until = ?2 AND why = ?3 AND started_at <= ?4)")?.query_row(
        params![pause.holder, until.as_millisecond(), pause.why, upto],
        |row| row.get(0),
    )?)
}

fn paused_before(conn: &Connection, pause: &LaneWait, refusal: &str) -> Result<bool, Error> {
    Ok(conn.prepare_cached("SELECT EXISTS (SELECT 1 FROM lane_wait
         WHERE waits_on = 'usage' AND (started_at, id) < (?1, ?2) AND substr(why, 1, length(?3)) = ?3)")?.query_row(
        params![pause.started_at.as_millisecond(), pause.id.0, refusal],
        |row| row.get(0),
    )?)
}

fn flaky_tests(conn: &Connection, after: Cursor, cursor: Cursor) -> Result<Vec<NewsItem>, Error> {
    Ok(told_flaky(conn)?
        .into_iter()
        .filter(|flaky| {
            let at = flaky.at.as_millisecond();
            at > after.at && at <= cursor.at
        })
        .map(|flaky| {
            let says = format!(
                "{} failed and then passed when run again alone, in the passing gate of job {}",
                flaky.test, flaky.job
            );
            let mut item = NewsItem::new(NewsKind::FlakyTest, flaky.at, says);
            if let Some((unit, title)) = flaky.unit {
                item = item.of_unit(unit, title);
            }
            item.test = Some(flaky.test);
            item.job = Some(flaky.job);
            item
        })
        .collect())
}

fn over_budget(conn: &Connection, after: Cursor, cursor: Cursor) -> Result<Vec<NewsItem>, Error> {
    Ok(told_over_budget(conn)?
        .into_iter()
        .filter(|over| {
            let at = over.at.as_millisecond();
            at > after.at && at <= cursor.at
        })
        .map(|over| {
            let says = format!(
                "the branch itself is over the budget of the test file {}: it {}. Units that make it no dearer pass, so nothing else brings it back within its budget",
                over.file, over.says
            );
            let mut item = NewsItem::new(NewsKind::BranchOverBudget, over.at, says);
            item.files = Some(vec![over.file]);
            item.job = Some(over.job);
            item
        })
        .collect())
}

fn folder_waits(conn: &Connection, after: Cursor, cursor: Cursor) -> Result<Vec<NewsItem>, Error> {
    let long = i64::try_from(LONG_FOLDER_WAIT.as_millis()).unwrap_or(i64::MAX);
    let rows: Vec<(i64, String, i64, String)> = conn
        .prepare_cached(
            "SELECT job, folder, started_at,
               coalesce((SELECT note FROM transition
                 WHERE machine = ?1 AND subject = waited.job AND event IN (?2, ?3)
                   AND at <= waited.started_at + ?4
                 ORDER BY id DESC LIMIT 1), held_by)
             FROM job_folder_wait AS waited
             WHERE started_at + ?4 > ?5 AND started_at + ?4 <= ?6
               AND (ended_at IS NULL OR ended_at >= started_at + ?4)
             ORDER BY id",
        )?
        .query_map(
            params![
                machines::folder_wait::State::NAME,
                machines::folder_wait::Event::Block.to_string(),
                machines::folder_wait::Event::HandOver.to_string(),
                long,
                after.at,
                cursor.at
            ],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?
        .collect::<Result<_, _>>()?;
    rows.into_iter()
        .map(|(job, folder, started_at, held_by)| {
            let since = time("job_folder_wait", "started_at", started_at)?;
            let job = jobs::load_job(conn, JobId(job))?;
            let says = format!(
                "job {} (`{}`) has waited {LONG_FOLDER_WAIT:#} since {since} for the build folder {folder}, which {held_by} holds",
                job.id,
                jobs::command_in_brief(&job.spec.command)
            );
            let long_at = since.saturating_add(LONG_FOLDER_WAIT).unwrap_or(since);
            let mut item = NewsItem::new(NewsKind::FolderWait, long_at, says);
            item.job = Some(job.id);
            Ok(item)
        })
        .collect()
}

fn conflicts_again(
    conn: &Connection,
    after: Cursor,
    cursor: Cursor,
) -> Result<Vec<NewsItem>, Error> {
    Ok(met_conflicts_again(conn)?
        .into_iter()
        .filter(|again| {
            let at = again.at.as_millisecond();
            at > after.at && at <= cursor.at
        })
        .map(|again| {
            let mut item = NewsItem::new(NewsKind::ConflictsAgain, again.at, again.to_string())
                .of_unit(again.unit, again.title);
            item.pull_request = Some(again.pull_request);
            item.files = Some(again.files);
            item
        })
        .collect())
}

fn paused_in_words(lanes: &[String], until: Timestamp, why: &str) -> String {
    format!(
        "{} {} until {until}: {why}",
        lanes.join(", "),
        if lanes.len() == 1 { "pauses" } else { "pause" }
    )
}

fn checked_only_later(
    conn: &Connection,
    name: &str,
    arg: &str,
) -> Result<Option<Timestamp>, Error> {
    conn.prepare_cached("SELECT latest.checked_at FROM main.probe AS latest JOIN probe AS stood ON stood.id = latest.id
         WHERE latest.name = ?1 AND latest.arg = ?2
           AND latest.checked_at IS NOT NULL AND stood.checked_at IS NULL")?.query_row(
        params![name, arg],
        |row| row.get::<_, i64>(0),
    )
    .optional()?
    .map(|at| time("probe", "checked_at", at))
    .transpose()
}

fn long_waits(
    conn: &Connection,
    after: Cursor,
    cursor: Cursor,
    not_as_of: &mut Vec<NotAsOf>,
) -> Result<Vec<NewsItem>, Error> {
    let long = i64::try_from(LONG_WAIT.as_millis()).unwrap_or(i64::MAX);
    let rows: Vec<(i64, String, i64)> = conn
        .prepare_cached(
            "SELECT suspended.subject, unit.title, suspended.at FROM transition AS suspended
             JOIN unit ON unit.id = suspended.subject
             WHERE suspended.machine = ?1 AND suspended.event = ?2
               AND suspended.at + ?3 > ?4 AND suspended.at + ?3 <= ?5
               AND NOT EXISTS (SELECT 1 FROM transition AS next
                 WHERE next.machine = ?1 AND next.subject = suspended.subject AND next.id > suspended.id
                   AND next.event NOT IN ('note', 'edit') AND next.at < suspended.at + ?3)
             ORDER BY suspended.id",
        )?
        .query_map(
            params![
                State::NAME,
                Event::Suspend.to_string(),
                long,
                after.at,
                cursor.at
            ],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?
        .collect::<Result<_, _>>()?;
    rows.into_iter()
        .map(|(unit, title, at)| {
            let since = time("transition", "at", at)?;
            let long_at = since.saturating_add(LONG_WAIT).unwrap_or(since);
            let waiting = crate::waits::wait_of(conn, UnitId(unit), long_at).unwrap_or_else(|error| {
                tracing::warn!(name: "news.wait_unread", unit, why = %error, "news.wait_unread");
                None
            });
            let mut going = Vec::new();
            for mut thing in waiting.into_iter().flat_map(|waiting| waiting.things) {
                if thing.stands.ended() {
                    continue;
                }
                if let On::Probe { name, arg } = &thing.on
                    && let Some(checked_at) = checked_only_later(conn, name, arg)?
                {
                    thing.stands = Stands::Going {
                        now: format!(
                            "whether it had been checked by then, and what it said, is not kept, as it was checked later, at {checked_at}"
                        ),
                    };
                    not_as_of.push(NotAsOf::ProbeCheck {
                        unit: UnitId(unit),
                        probe: name.clone(),
                        arg: arg.clone(),
                        checked_at,
                    });
                }
                going.push(thing.to_string());
            }
            let says = if going.is_empty() {
                format!("its session has waited {LONG_WAIT:#} since {since}")
            } else {
                format!(
                    "its session has waited {LONG_WAIT:#} since {since} on {}",
                    going.join("; ")
                )
            };
            Ok(NewsItem::new(NewsKind::LongWait, long_at, says).of_unit(UnitId(unit), title))
        })
        .collect()
}

fn probe_wake(waiting: &Waiting) -> Option<(Timestamp, bool)> {
    if waiting.only_the_operator_moves().is_none() && !waiting.waits_on_others() {
        return None;
    }
    waiting
        .things
        .iter()
        .filter_map(|thing| match (&thing.on, &thing.stands) {
            (On::Probe { .. }, Stands::WaitsFor { since, you, .. }) => {
                let start = (*since).max(waiting.since);
                let at = if *you {
                    start
                } else {
                    start.checked_add(REMIND_AFTER).ok()?
                };
                Some((at, *you))
            }
            _ => None,
        })
        .min_by_key(|(at, you)| (!you, *at))
}

pub(crate) fn wake_at(waiting: &Waiting) -> Option<Timestamp> {
    probe_wake(waiting).map(|(at, _)| at)
}

fn probe_in_news(thing: &crate::Standing, at: Timestamp, you: bool) -> Option<String> {
    let Stands::WaitsFor {
        you: asked,
        requested_since,
        people,
        ..
    } = &thing.stands
    else {
        return None;
    };
    if *asked != you || !matches!(thing.on, On::Probe { .. }) {
        return None;
    }
    if you {
        return Some(thing.for_the_operator());
    }
    let due: Vec<_> = people
        .iter()
        .filter(|name| {
            requested_since
                .get(*name)
                .is_some_and(|since| at.duration_since(*since) >= REMIND_AFTER)
        })
        .map(String::as_str)
        .collect();
    if due.len() == people.len() {
        Some(thing.for_the_operator())
    } else if due.is_empty() {
        None
    } else {
        Some(format!(
            "{} waits for a review by {}",
            thing.on,
            due.join(", ")
        ))
    }
}

struct WaitOnPeople {
    item: NewsItem,
    reminders: Vec<Reminder>,
}

fn reminder_of(conn: &Connection, thing: &crate::Standing) -> Result<Option<Reminder>, Error> {
    match (&thing.on, &thing.stands) {
        (On::Probe { name, arg }, Stands::WaitsFor { you: false, .. }) => {
            Reminder::now_due(conn, name, arg)
        }
        _ => Ok(None),
    }
}

fn waiting_on_people(
    conn: &Connection,
    after: Cursor,
    cursor: Cursor,
    now: Timestamp,
) -> Result<Vec<WaitOnPeople>, Error> {
    let _snapshot = match conn.is_autocommit() {
        true => Some(conn.unchecked_transaction()?),
        false => None,
    };
    let mut waits = Vec::new();
    for suspended in waiting_since(conn)? {
        let unit = suspended.unit;
        let Some(waiting) = wait_of(conn, unit, now)? else {
            continue;
        };
        let Some((at, you)) = probe_wake(&waiting) else {
            continue;
        };
        if at.as_millisecond() <= after.at || at.as_millisecond() > cursor.at {
            continue;
        }
        let who = if you {
            "waits on you"
        } else {
            "has waited three days on others"
        };
        let mut on = Vec::new();
        let mut reminders = Vec::new();
        for thing in &waiting.things {
            if let Some(says) = probe_in_news(thing, at, you) {
                on.push(says);
                reminders.extend(reminder_of(conn, thing)?);
            }
        }
        if on.is_empty() {
            continue;
        }
        let item = NewsItem::new(
            NewsKind::WaitingOnPeople,
            at,
            format!("{who}: {}", on.join("; ")),
        );
        waits.push(WaitOnPeople {
            item: item.of_unit(unit, crate::load(conn, unit)?.title),
            reminders,
        });
    }
    Ok(waits)
}

const LAST_UNIT_MOVE: &str =
    "SELECT id FROM transition NOT INDEXED WHERE id <= ?1 AND machine = ?2 AND event NOT IN (?3, ?4)
     ORDER BY id DESC LIMIT 1";

fn last_unit_move(conn: &Connection, cursor: Cursor) -> Result<i64, Error> {
    Ok(conn
        .prepare_cached(LAST_UNIT_MOVE)?
        .query_row(
            params![
                cursor.transition,
                State::NAME,
                Event::Note.to_string(),
                Event::Edit.to_string()
            ],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

fn waits_told_apart(
    conn: &Connection,
    cursor: Cursor,
    now: Timestamp,
    posts_questions: bool,
) -> Result<BTreeSet<UnitId>, Error> {
    let mut apart = BTreeSet::new();
    let mut dependencies = Vec::new();
    let mut yours = BTreeSet::new();
    for suspended in waiting_since(conn)? {
        let unit = suspended.unit;
        let Some(waiting) = wait_of(conn, unit, now)? else {
            continue;
        };
        if waiting.over {
            continue;
        }
        for thing in &waiting.things {
            match &thing.on {
                On::Question(QuestionRef::Id(id)) => {
                    if crate::questions::question_waits_on_you(conn, *id, posts_questions, cursor)?
                    {
                        yours.insert(unit);
                    } else {
                        apart.insert(unit);
                    }
                }
                On::Unit(id) if !thing.stands.stalled() => dependencies.push((unit, *id)),
                On::Probe { .. }
                    if thing.unconfirmed_pull_request()
                        || matches!(thing.stands, Stands::WaitsFor { .. }) =>
                {
                    apart.insert(unit);
                }
                _ if thing.stands.stalled() || thing.waits_on_the_operator() => {
                    yours.insert(unit);
                }
                _ => {}
            }
        }
    }
    let mut statement = conn.prepare_cached(
        "SELECT need.unit, need.on_question, need.on_unit, probe.you IS 0 OR
            (probe.name = ?1 AND probe.you IS NULL AND probe.needs_a_person IS NOT 1)
         FROM unmet_need AS need JOIN unit ON unit.id = need.unit
         LEFT JOIN probe ON probe.id = need.on_probe WHERE unit.state = 'queued'",
    )?;
    let mut rows = statement.query([crate::OWNER_PR_PROBE])?;
    while let Some(row) = rows.next()? {
        let unit = UnitId(row.get(0)?);
        if let Some(id) = row.get::<_, Option<i64>>(2)? {
            dependencies.push((unit, UnitId(id)));
            continue;
        }
        let waits_on_you = match row.get::<_, Option<i64>>(1)? {
            Some(id) => crate::questions::question_waits_on_you(
                conn,
                QuestionId(id),
                posts_questions,
                cursor,
            )?,
            None => !row.get::<_, bool>(3)?,
        };
        if waits_on_you {
            yours.insert(unit);
        } else {
            apart.insert(unit);
        }
    }
    apart.retain(|unit| !yours.contains(unit));
    loop {
        let previous = apart.len();
        for (unit, on) in &dependencies {
            if apart.contains(on) && !yours.contains(unit) {
                apart.insert(*unit);
            }
        }
        if apart.len() == previous {
            return Ok(apart);
        }
    }
}

pub(crate) fn all_wait_on_the_owner(
    conn: &Connection,
    cursor: Cursor,
    now: Timestamp,
    posts_questions: bool,
) -> Result<Option<NewsItem>, Error> {
    let mut open: BTreeSet<UnitId> = conn
        .prepare_cached("SELECT id FROM unit WHERE state NOT IN ('done', 'dropped')")?
        .query_map([], |row| row.get(0).map(UnitId))?
        .collect::<Result<_, _>>()?;
    if open.is_empty() || !moving_without_the_owner(conn, now)?.is_empty() {
        return Ok(None);
    }
    let apart = waits_told_apart(conn, cursor, now, posts_questions)?;
    open.retain(|unit| !apart.contains(unit));
    if open.is_empty() {
        return Ok(None);
    }
    let says = if apart.is_empty() {
        match open.len() {
            1 => String::from("1 unit left waits for a person to act"),
            count => format!("all {count} units left wait for a person to act"),
        }
    } else {
        let units = open
            .iter()
            .map(|id| format!("unit {id}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!("nothing moves without a person. Waiting on you: {units}")
    };
    let at: Option<i64> = conn
        .prepare_cached("SELECT max(at) FROM (SELECT at FROM transition WHERE id = ?1 UNION ALL SELECT created_at FROM question WHERE id = ?2)")?.query_row(
            params![cursor.transition, cursor.question],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    Ok(Some(NewsItem::new(
        NewsKind::AllWaitOnTheOperator,
        at.map_or(Ok(now), |at| time("transition", "at", at))?,
        says,
    )))
}

pub fn failing_checks(conn: &Connection, commit: &str) -> Result<Vec<String>, Error> {
    Ok(conn
        .prepare_cached(&format!(
            "SELECT DISTINCT check_name FROM ({}) ORDER BY check_name",
            failing_at("?1")
        ))?
        .query_map(params![commit], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LandedUnit {
    pub unit: UnitId,
    pub title: String,
    pub at: Timestamp,
    pub commit: Option<String>,
}

pub fn landed_since(conn: &Connection, since: Timestamp) -> Result<Vec<LandedUnit>, Error> {
    Ok(landings(conn)?
        .into_iter()
        .filter(|landing| landing.at >= since)
        .map(|landing| LandedUnit {
            unit: landing.unit,
            title: landing.title,
            at: landing.at,
            commit: landing.commit,
        })
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BrokenAt {
    pub commit: String,
    pub since: Timestamp,
    pub failing: Vec<String>,
}

pub fn broken_branch(conn: &Connection) -> Result<Vec<BrokenAt>, Error> {
    let last_landing = landings(conn)?.last().map_or(0, |landing| landing.id);
    let since_then: Vec<PutBack> = broken_put_backs(conn)?
        .into_iter()
        .filter(|put_back| put_back.id > last_landing)
        .collect();
    let mut broken: Vec<BrokenAt> = first_of_each_break(&since_then)
        .into_iter()
        .map(|first| {
            Ok(BrokenAt {
                failing: failing_checks(conn, &first.onto)?,
                since: first.at,
                commit: first.onto.clone(),
            })
        })
        .collect::<Result<_, Error>>()?;
    for red in red_bases(conn)? {
        match broken.iter_mut().find(|known| known.commit == red.base) {
            Some(known) => {
                known.since = known.since.min(red.at);
                if !known.failing.contains(&red.check) {
                    known.failing.push(red.check);
                    known.failing.sort();
                }
            }
            None => broken.push(BrokenAt {
                commit: red.base,
                since: red.at,
                failing: vec![red.check],
            }),
        }
    }
    broken.sort_by_key(|known| known.since);
    Ok(broken)
}

pub fn last_run_start(conn: &Connection) -> Result<Option<Timestamp>, Error> {
    conn.prepare_cached("SELECT started_at FROM run ORDER BY id DESC LIMIT 1")?
        .query_row([], |row| row.get::<_, i64>(0))
        .optional()?
        .map(|at| time("run", "started_at", at))
        .transpose()
}

pub fn run_start_as_of(conn: &Connection, at: Timestamp) -> Result<Option<Timestamp>, Error> {
    conn.prepare_cached(
        "SELECT started_at FROM run WHERE started_at < ?1 AND (ended_at IS NULL OR ended_at >= ?1)
         ORDER BY id DESC LIMIT 1",
    )?
    .query_row(params![at.as_millisecond()], |row| row.get::<_, i64>(0))
    .optional()?
    .map(|at| time("run", "started_at", at))
    .transpose()
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use machines::Machine;
    use machines::unit::{Event, State};
    use rusqlite::{Connection, StatementStatus, params};
    use store::Store;
    use uuid::Uuid;

    use super::{Cursor, LAST_UNIT_MOVE, last_unit_move};

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(second).unwrap()
    }

    fn moves(conn: &Connection, machine: &str, event: &str, count: u32) -> i64 {
        conn.execute(
            "WITH RECURSIVE made(nth) AS (SELECT 1 UNION ALL SELECT nth + 1 FROM made WHERE nth < ?3)
             INSERT INTO transition (machine, subject, at, from_state, event, to_state, actor)
             SELECT ?1, nth % 50, 0, 'claimed', ?2, 'claimed', 'lane' FROM made",
            params![machine, event, count],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    fn up_to(transition: i64) -> Cursor {
        Cursor {
            transition,
            ..Cursor::START
        }
    }

    #[test]
    fn an_idle_look_costs_the_same_however_many_moves_came_before_the_last() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        let conn = store.sql().unwrap();
        let steps_of_a_look = |cursor: Cursor| {
            conn.flush_prepared_statement_cache();
            conn.set_prepared_statement_cache_capacity(256);
            let told = cursor
                .newly_waiting_on_owner(conn, Cursor::START, at(1), false)
                .unwrap();
            assert!(told.is_none(), "{told:?}");
            let query = conn.prepare_cached(LAST_UNIT_MOVE).unwrap();
            assert_eq!(
                query.get_status(StatementStatus::Run),
                1,
                "a look finds the last unit move with LAST_UNIT_MOVE"
            );
            query.get_status(StatementStatus::VmStep)
        };
        let renew = Event::Renew.to_string();
        let short = steps_of_a_look(up_to(moves(conn, State::NAME, &renew, 10)));
        let long = steps_of_a_look(up_to(moves(conn, State::NAME, &renew, 5_000)));
        assert_eq!(
            long, short,
            "a waiting news looks every 2 seconds, so LAST_UNIT_MOVE must walk back from the cursor and stop at the first unit move: keep its NOT INDEXED"
        );
    }

    #[test]
    fn the_last_unit_move_is_found_behind_notes_edits_and_moves_of_other_machines() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        let conn = store.sql().unwrap();
        let job = machines::job::State::NAME;
        let started = machines::job::Event::Started.to_string();
        let before = moves(conn, job, &started, 3);
        assert_eq!(last_unit_move(conn, up_to(before)).unwrap(), 0);
        let first = moves(conn, State::NAME, &Event::Claim.to_string(), 1);
        moves(conn, State::NAME, &Event::Note.to_string(), 3);
        moves(conn, State::NAME, &Event::Edit.to_string(), 3);
        let quiet = moves(conn, job, &started, 3);
        let second = moves(conn, State::NAME, &Event::Escalate.to_string(), 1);
        for (cursor, last) in [
            (first - 1, 0),
            (first, first),
            (quiet, first),
            (second, second),
            (moves(conn, job, &started, 3), second),
        ] {
            assert_eq!(
                last_unit_move(conn, up_to(cursor)).unwrap(),
                last,
                "up to transition {cursor}"
            );
        }
    }
}

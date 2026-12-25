use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use jobs::{Ended, Job, Jobs, Request};
use machines::Machine;
use os::Os;
use store::Store;
use tracker::{LaneWaits, Run, RunId, Runs, STACK_LANDER_SEAT, ScopeSeats, Tracker};

use crate::failing_keepers::WatchesKeepers;
use crate::merged_outside::MergeLooks;
use crate::question_defaults::QuestionDefaults;
use crate::scope::{SHARED_SCOPE, Scopes};
use crate::slow_manager::WatchesManager;
use crate::work::{CheckRunTag, SessionCopyTag, SessionJobTag, StepTag};
use crate::{Clock, Error, Stopwatch};

pub const DIES_FAST_WITHIN: SignedDuration = SignedDuration::from_mins(10);
pub const FAST_DEATHS_TO_LEAVE_DOWN: usize = 2;
pub use tracker::{KEEPER_ACTOR, LANDER_SEAT};
pub const NO_LONGER_WANTED: &str = "the run no longer wants it";
pub const STACK_GATE_TAG: &str = "stack-lander:";
const NAMED_TESTS: &str = "named-tests";
pub const LEFT_BY_A_FAILED_ROUND: &str = "the round that started it failed before it ended";
pub const LEFT_BY_AN_EARLIER_LANDER: &str = "the stack lander that started it is gone";
pub const STOPPED_AT_STOP_TIME: &str = "the run reached its stop time and its grace period ran out, so the keeper stopped this attempt's work";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Member {
    Lane(u32),
    Lander,
    StackLander,
    ScopeLander { seat: u32, scope: String },
}

impl Member {
    pub fn seat(&self) -> u32 {
        match self {
            Member::Lane(lane) => *lane,
            Member::Lander => LANDER_SEAT,
            Member::StackLander => STACK_LANDER_SEAT,
            Member::ScopeLander { seat, .. } => *seat,
        }
    }

    pub fn in_seat(store: &mut Store, seat: u32) -> Result<Member, Error> {
        if seat == LANDER_SEAT {
            return Ok(Member::Lander);
        }
        if seat == STACK_LANDER_SEAT {
            return Ok(Member::StackLander);
        }
        if seat < STACK_LANDER_SEAT {
            return Ok(Member::Lane(seat));
        }
        match ScopeSeats::new(store).scope_of(seat)? {
            Some(scope) => Ok(Member::ScopeLander { seat, scope }),
            None => Err(Error::SeatWithoutScope { seat }),
        }
    }

    pub fn of_scope(store: &mut Store, scope: &str) -> Result<Member, Error> {
        let seat = ScopeSeats::new(store).seat_of(scope)?;
        Member::in_seat(store, seat)
    }

    pub fn named(store: &mut Store, name: &str) -> Result<Option<Member>, Error> {
        if let Some(lane) = tracker::lane_of_holder(name) {
            return Ok(Some(Member::Lane(lane)));
        }
        if name == tracker::STACK_LANDER_ACTOR {
            return Ok(Some(Member::StackLander));
        }
        if name == Member::Lander.to_string() {
            return Ok(Some(Member::Lander));
        }
        let shared = tracker::lander_holder(None);
        let Some(scope) = name
            .strip_prefix(&shared)
            .and_then(|rest| rest.strip_prefix('.'))
        else {
            return Ok(None);
        };
        let seat = ScopeSeats::new(store).seat_in(scope)?;
        Ok(seat.map(|seat| Member::ScopeLander {
            seat,
            scope: scope.to_owned(),
        }))
    }

    pub fn is_lane(&self) -> bool {
        matches!(self, Member::Lane(_))
    }
}

impl std::fmt::Display for Member {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Member::Lane(lane) => f.write_str(&tracker::lane_holder(*lane)),
            Member::Lander => f.write_str(&tracker::lander_holder(None)),
            Member::StackLander => f.write_str(tracker::STACK_LANDER_ACTOR),
            Member::ScopeLander { scope, .. } => f.write_str(&tracker::lander_holder(Some(scope))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct MemberTag {
    pub run: RunId,
    pub seat: u32,
    pub start: u32,
}

impl MemberTag {
    pub fn parse(tag: &str) -> Option<MemberTag> {
        let rest = tag.strip_prefix("run")?;
        let (run, rest) = rest.split_once(".m")?;
        let (seat, start) = rest.split_once(".n")?;
        Some(MemberTag {
            run: RunId(run.parse().ok()?),
            seat: seat.parse().ok()?,
            start: start.parse().ok()?,
        })
    }

    pub fn of_run(run: RunId) -> String {
        format!("run{run}.m")
    }
}

impl std::fmt::Display for MemberTag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}{}.n{}",
            MemberTag::of_run(self.run),
            self.seat,
            self.start
        )
    }
}

pub const CONFLICT_TAG: &str = "stack-lander-conflict:";

pub fn stack_gate_tag(run: RunId) -> String {
    format!("{STACK_GATE_TAG}run{run}:")
}

pub fn stack_gate_job_tag(run: Option<RunId>, commit: &str, began: Timestamp) -> String {
    let lander = run.map_or_else(|| String::from(STACK_GATE_TAG), stack_gate_tag);
    format!("{lander}{commit}:{}", began.as_millisecond())
}

pub fn stack_named_tests_job_tag(run: Option<RunId>, commit: &str, began: Timestamp) -> String {
    stack_gate_job_tag(run, &format!("{NAMED_TESTS}:{commit}"), began)
}

fn stack_lander_job(tag: &str) -> Option<(&str, bool)> {
    let (lander_and_commit, _began) = tag.strip_prefix(STACK_GATE_TAG)?.rsplit_once(':')?;
    let mut from_the_end = lander_and_commit.rsplit(':');
    let commit = from_the_end.next()?;
    Some((commit, from_the_end.next() == Some(NAMED_TESTS)))
}

pub(crate) fn commit_a_stack_gate_ran_at(tag: &str) -> Option<&str> {
    stack_lander_job(tag).and_then(|(commit, named_tests)| (!named_tests).then_some(commit))
}

pub fn is_stack_named_tests_job(tag: &str) -> bool {
    stack_lander_job(tag).is_some_and(|(_, named_tests)| named_tests)
}

pub fn unit_scopes_to_land(store: &Store, scopes: Option<&Scopes>) -> Result<Vec<String>, Error> {
    let Some(scopes) = scopes else {
        return Ok(Vec::new());
    };
    Ok(tracker::scopes_to_land(store.sql()?)?
        .into_iter()
        .flatten()
        .filter(|scope| scope != SHARED_SCOPE && scopes.named(scope).is_some())
        .collect())
}

pub fn lanes_left_from_before_the_move(
    store: &mut Store,
    os: &dyn Os,
    run: &Run,
) -> Result<usize, Error> {
    let Some(since) = run.members_start_since() else {
        return Ok(0);
    };
    let jobs = Jobs::new(store, os).tagged_from(&MemberTag::of_run(run.id))?;
    Ok(jobs
        .into_iter()
        .filter(|job| {
            let tag = job.tag.as_deref().and_then(MemberTag::parse);
            tag.is_some_and(|tag| tag.seat != LANDER_SEAT && tag.seat < STACK_LANDER_SEAT)
                && !job.state.is_final()
                && job.state != machines::job::State::Stopping
                && job.launched_at < since
        })
        .count())
}

pub fn member_started_at(
    store: &mut Store,
    os: &dyn Os,
    run: RunId,
    member: &Member,
) -> Result<Option<Timestamp>, Error> {
    let jobs = Jobs::new(store, os).tagged_from(&MemberTag::of_run(run))?;
    Ok(jobs
        .into_iter()
        .rfind(|job| {
            let tag = job.tag.as_deref().and_then(MemberTag::parse);
            tag.is_some_and(|tag| tag.seat == member.seat()) && !job.state.is_final()
        })
        .map(|job| job.launched_at))
}

pub type Launch<'a> = &'a dyn Fn(Member, &Run) -> Request;
pub type FileBuild<'a> = &'a dyn Fn(&Path) -> Result<os::Build, os::BuildUnread>;

pub struct Keeper<'a> {
    store: &'a mut Store,
    os: &'a dyn Os,
    clock: &'a dyn Clock,
    launch: Launch<'a>,
    build: os::Build,
    file_build: FileBuild<'a>,
    environment_sha256: Option<String>,
    scopes: Option<&'a Scopes>,
    grace: GraceWatch,
    question_defaults: QuestionDefaults,
    keepers: WatchesKeepers<'a>,
    manager: WatchesManager,
    merge_looks: Option<MergeLooks>,
}

#[derive(Debug, Default)]
pub(crate) struct GraceWatch {
    since_stop_time: Option<(RunId, Timestamp, Stopwatch)>,
}

impl GraceWatch {
    pub(crate) fn past(&mut self, run: &Run, clock: &dyn Clock) -> bool {
        let Some(until) = run.until.filter(|_| run.past_until(clock.now())) else {
            self.since_stop_time = None;
            return false;
        };
        let watch = match self.since_stop_time {
            Some((id, since, watch)) if id == run.id && since == until => watch,
            _ => {
                let watch = Stopwatch::since(clock, until);
                self.since_stop_time = Some((run.id, until, watch));
                watch
            }
        };
        watch.elapsed(clock) >= run.grace
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    NoRun,
    Keeping(RunId),
    Closed(RunId),
    AnotherBuildInstalled {
        run: RunId,
        file: PathBuf,
        installed: os::Build,
    },
}

#[derive(Debug, Clone, Default)]
struct Seen {
    jobs: Vec<Job>,
}

impl Seen {
    fn latest(&self) -> Option<&Job> {
        self.jobs.last()
    }

    fn alive(&self) -> bool {
        self.latest().is_some_and(|job| !job.state.is_final())
    }

    fn outlived_a_retry(&self, since: Timestamp, now: Timestamp) -> bool {
        self.jobs
            .iter()
            .filter(|job| job.launched_at >= since)
            .any(|job| {
                let until = job.ended_at.unwrap_or(now);
                until.duration_since(job.launched_at) >= DIES_FAST_WITHIN
            })
    }

    fn fast_deaths(&self, since: Timestamp) -> Vec<&Job> {
        self.jobs
            .iter()
            .rev()
            .take(FAST_DEATHS_TO_LEAVE_DOWN)
            .filter(|job| job.launched_at >= since && died_fast(job))
            .collect()
    }
}

fn died_fast(job: &Job) -> bool {
    let Some(ending) = &job.ending else {
        return false;
    };
    let died = match ending.ended {
        Ended::Stopped => false,
        Ended::Exited { code } => code != 0 && code != i32::from(os::LOOK_AGAIN_EXIT),
        Ended::Signaled { .. } | Ended::OutOfMemory | Ended::Lost { .. } => true,
    };
    let lived = job
        .ended_at
        .map(|ended| ended.duration_since(job.launched_at));
    died && lived.is_some_and(|lived| lived < DIES_FAST_WITHIN)
}

fn how_it_ended(job: &Job) -> String {
    job.ending.as_ref().map_or_else(
        || String::from("unknown"),
        |ending| ending.ended.to_string(),
    )
}

impl<'a> Keeper<'a> {
    pub fn new(
        store: &'a mut Store,
        os: &'a dyn Os,
        clock: &'a dyn Clock,
        launch: Launch<'a>,
        build: os::Build,
        file_build: FileBuild<'a>,
    ) -> Keeper<'a> {
        Keeper {
            store,
            os,
            clock,
            launch,
            build,
            file_build,
            environment_sha256: None,
            scopes: None,
            grace: GraceWatch::default(),
            question_defaults: QuestionDefaults::default(),
            keepers: WatchesKeepers::default(),
            manager: WatchesManager::default(),
            merge_looks: None,
        }
    }

    pub fn with_scopes(mut self, scopes: Option<&'a Scopes>) -> Keeper<'a> {
        self.scopes = scopes;
        self
    }

    pub fn questions_take_defaults_after(mut self, shortest: Option<SignedDuration>) -> Keeper<'a> {
        self.question_defaults.shortest = shortest;
        self
    }

    pub fn watching_keepers_of(mut self, manager: &'a dyn Os) -> Keeper<'a> {
        self.keepers.manager = Some(manager);
        self
    }

    pub fn looking_for_merges(
        mut self,
        look: impl Fn() -> Result<(), String> + Send + Sync + 'static,
    ) -> Keeper<'a> {
        self.merge_looks = Some(MergeLooks::new(look));
        self
    }

    pub fn passing_on(mut self, environment_sha256: Option<String>) -> Keeper<'a> {
        self.environment_sha256 = environment_sha256;
        self
    }

    pub fn clock(&self) -> &dyn Clock {
        self.clock
    }

    pub fn keep(&mut self, on_down: &mut dyn FnMut() -> Result<(), String>) -> Result<Kept, Error> {
        let Some(run) = Runs::new(self.store).open_run()? else {
            self.question_defaults.stop_counting();
            return Ok(Kept::NoRun);
        };
        let span = tracing::info_span!("keeper", run = run.id.0);
        let _entered = span.enter();
        let now = self.clock.now();
        let run = if run.on_build(&self.build) {
            run
        } else {
            Runs::new(self.store).move_to_build(&run, &self.build, || now)?
        };
        let run = match &self.environment_sha256 {
            Some(sha256) if !run.passes_on(sha256) => {
                Runs::new(self.store).pass_on(&run, sha256, || now)?
            }
            _ => run,
        };
        if let Err(why) =
            crate::hand_hold::end_a_hand_hold_that_is_over(self.store.state_dir(), run.id, now)
        {
            tracing::warn!(name: "keeper.hand_hold_not_ended", run = run.id.0, why = %why, "keeper.hand_hold_not_ended");
        }
        if let Err(why) = self.question_defaults.count(self.store, self.clock, now) {
            tracing::warn!(name: "keeper.question_defaults_not_counted", run = run.id.0, why = %why, "keeper.question_defaults_not_counted");
        }
        let mut seen = self.members(&run, now)?;
        let run = self.settle_seats(run, &seen, now)?;
        self.end_members_asked_to_restart(&run, &mut seen, now)?;
        self.move_members(&run, &mut seen, now)?;
        for (member, found) in &seen {
            if !found.alive() {
                let clock = self.clock;
                LaneWaits::new(self.store).end_all(&member.to_string(), || clock.now())?;
            }
        }
        let run = match Runs::new(self.store).finish_when_due(&run, || self.clock.now())? {
            Some(changed) => changed,
            None => run,
        };
        let run = match Runs::new(self.store).end_once_out_of_work(&run, || self.clock.now())? {
            Some(ended) => ended,
            None => run,
        };
        let finished_at = run.finish.as_ref().and_then(|finish| finish.finished_at);
        let now = now.max(run.out_of_work_at.max(finished_at).unwrap_or(now));
        let held = self.held_by_lanes()?;
        let past_grace = self.grace.past(&run, self.clock);
        if past_grace {
            self.stop_overrunning(&held, now)?;
        }
        let finishers = if run.past_until(now) && !past_grace {
            self.lanes_to_finish_waits(&run, &held, &seen, now)?
        } else {
            Vec::new()
        };
        let mut lanes: Vec<u32> = run.wanted_lanes().collect();
        lanes.extend(held.keys().copied());
        lanes.sort_unstable();
        lanes.dedup();
        for lane in lanes {
            let member = Member::Lane(lane);
            let wanted = !run.left_down.contains_key(&lane)
                && (held.contains_key(&lane)
                    || run.stops_claiming(lane, now).is_none()
                    || finishers.contains(&lane));
            if let ControlFlow::Break(ended) =
                self.bring_up(&run, member, wanted, &mut seen, now)?
            {
                return Ok(ended);
            }
        }
        self.forget_ended_goal_lanes(&run, &held, &seen, now)?;
        let lanes_alive = seen
            .iter()
            .any(|(member, seen)| member.is_lane() && seen.alive());
        let lander_wanted = !run.left_down.contains_key(&LANDER_SEAT)
            && !past_grace
            && (!run.past_until(now) || lanes_alive || !crate::nothing_to_land(self.store)?);
        let lander = seen.entry(Member::Lander).or_default().clone();
        if lander.alive() && !lander_wanted {
            if let Some(job) = lander.latest() {
                self.stop_member(&run, &Member::Lander, job, NO_LONGER_WANTED, now)?;
            }
        } else if let ControlFlow::Break(ended) =
            self.bring_up(&run, Member::Lander, lander_wanted, &mut seen, now)?
        {
            return Ok(ended);
        }
        if let ControlFlow::Break(ended) =
            self.keep_stack_lander(&run, past_grace, lanes_alive, &mut seen, now)?
        {
            return Ok(ended);
        }
        let stack_gate_left = self.stop_the_gate_a_stack_lander_left(&run, &seen, now)?;
        let scope_lander_wanted = match self.keep_scope_landers(&run, past_grace, &mut seen, now)? {
            ControlFlow::Continue(wanted) => wanted,
            ControlFlow::Break(ended) => return Ok(ended),
        };
        if let Err(why) = crate::landing_watch::watch_landings(self.store, &run, now) {
            tracing::warn!(name: "keeper.landings_unread", run = run.id.0, why = %why, "keeper.landings_unread");
        }
        if let Err(why) = crate::overload_watch::watch_load(self.store, self.os, &run, now) {
            tracing::warn!(name: "keeper.load_unread", run = run.id.0, why = %why, "keeper.load_unread");
        }
        if let Err(why) = self.keepers.look(self.store, now) {
            tracing::warn!(name: "keeper.keepers_not_told", run = run.id.0, why = %why, "keeper.keepers_not_told");
        }
        if let Err(why) = self.manager.look(self.store, self.os, now) {
            tracing::warn!(name: "keeper.slow_manager_not_told", run = run.id.0, why = %why, "keeper.slow_manager_not_told");
        }
        if let Some(merge_looks) = &mut self.merge_looks {
            merge_looks.look_when_due(self.clock);
        }
        let anything_alive = stack_gate_left || seen.values().any(Seen::alive);
        if run.past_until(now) && !anything_alive && !lander_wanted && !scope_lander_wanted {
            if let Err(why) = on_down() {
                tracing::warn!(name: "keeper.on_down_failed", run = run.id.0, why, "keeper.on_down_failed");
            }
            if Runs::new(self.store).close(&run, || self.clock.now())? {
                return Ok(Kept::Closed(run.id));
            }
        }
        Ok(Kept::Keeping(run.id))
    }

    fn keep_stack_lander(
        &mut self,
        run: &Run,
        past_grace: bool,
        lanes_alive: bool,
        seen: &mut BTreeMap<Member, Seen>,
        now: Timestamp,
    ) -> Result<ControlFlow<Kept>, Error> {
        let has_time = !past_grace && (!run.past_until(now) || lanes_alive);
        let found = seen.entry(Member::StackLander).or_default().clone();
        if let Some(job) = found.latest().filter(|_| found.alive() && !has_time) {
            self.stop_member(run, &Member::StackLander, job, NO_LONGER_WANTED, now)?;
            return Ok(ControlFlow::Continue(()));
        }
        let wanted = run.stack_lander
            && has_time
            && run.leaves_behind(&self.build).is_none()
            && !run.left_down.contains_key(&STACK_LANDER_SEAT);
        self.bring_up(run, Member::StackLander, wanted, seen, now)
    }

    fn stop_the_gate_a_stack_lander_left(
        &mut self,
        run: &Run,
        seen: &BTreeMap<Member, Seen>,
        now: Timestamp,
    ) -> Result<bool, Error> {
        let gone = seen
            .get(&Member::StackLander)
            .is_some_and(|seen| !seen.jobs.is_empty() && !seen.alive());
        if !gone {
            return Ok(false);
        }
        let mut jobs = Jobs::new(self.store, self.os);
        let mut still_going = false;
        for job in jobs.tagged_from(&stack_gate_tag(run.id))? {
            let job = match job.state {
                state if state.is_final() => continue,
                machines::job::State::Stopping => jobs.observe(job.id, now)?,
                _ => {
                    jobs.stop(job.id, KEEPER_ACTOR, LEFT_BY_AN_EARLIER_LANDER, now)?
                        .job
                }
            };
            still_going |= !job.state.is_final();
        }
        Ok(still_going)
    }

    fn settle_seats(
        &mut self,
        run: Run,
        seen: &BTreeMap<Member, Seen>,
        now: Timestamp,
    ) -> Result<Run, Error> {
        let due: Vec<u32> = run
            .left_down
            .keys()
            .copied()
            .filter(|seat| run.next_try(*seat, now).is_some_and(|at| at <= now))
            .collect();
        let outlived: Vec<u32> = seen
            .iter()
            .filter(|(member, seen)| {
                run.retrying
                    .get(&member.seat())
                    .is_some_and(|retry| seen.outlived_a_retry(retry.since, now))
            })
            .map(|(member, _)| member.seat())
            .collect();
        if due.is_empty() && outlived.is_empty() {
            return Ok(run);
        }
        let mut runs = Runs::new(self.store);
        for seat in due {
            runs.try_again(run.id, seat, now)?;
        }
        for seat in outlived {
            runs.outlived_its_retry(run.id, seat, now)?;
        }
        Ok(runs.get(run.id)?)
    }

    fn forget_ended_goal_lanes(
        &mut self,
        run: &Run,
        held: &BTreeMap<u32, Vec<(tracker::UnitId, u32)>>,
        seen: &BTreeMap<Member, Seen>,
        now: Timestamp,
    ) -> Result<(), Error> {
        let alive = |seat: u32| seen.get(&Member::Lane(seat)).is_some_and(Seen::alive);
        for goal in &run.goal_lanes {
            if goal.state == machines::goal_lane::State::Ending
                && !held.contains_key(&goal.seat)
                && !alive(goal.seat)
            {
                Runs::new(self.store).goal_lane_gone(run.id, goal.seat, now)?;
            }
        }
        Ok(())
    }

    fn lanes_to_finish_waits(
        &mut self,
        run: &Run,
        held: &BTreeMap<u32, Vec<(tracker::UnitId, u32)>>,
        seen: &BTreeMap<Member, Seen>,
        now: Timestamp,
    ) -> Result<Vec<u32>, Error> {
        let (for_a_goal, by_number): (Vec<u32>, Vec<u32>) = run
            .wanted_lanes()
            .partition(|lane| tracker::is_goal_seat(*lane));
        let mut alike = vec![(run.labels(), by_number)];
        alike.extend(
            for_a_goal
                .into_iter()
                .map(|lane| (run.labels_of(lane), vec![lane])),
        );
        let mut finishers = Vec::new();
        for (labels, lanes) in alike {
            finishers.extend(self.lane_to_finish_waits(run, (labels, lanes), held, seen, now)?);
        }
        Ok(finishers)
    }

    fn lane_to_finish_waits(
        &mut self,
        run: &Run,
        (labels, lanes): (tracker::LabelFilter, Vec<u32>),
        held: &BTreeMap<u32, Vec<(tracker::UnitId, u32)>>,
        seen: &BTreeMap<Member, Seen>,
        now: Timestamp,
    ) -> Result<Option<u32>, Error> {
        let tracker = Tracker::new(self.store).with_labels(labels);
        if !tracker.any_waiting_to_finish(run, now)? {
            return Ok(None);
        }
        let free: Vec<u32> = lanes
            .into_iter()
            .filter(|lane| !held.contains_key(lane))
            .collect();
        let alive = |lane: &u32| seen.get(&Member::Lane(*lane)).is_some_and(Seen::alive);
        if free.iter().any(alive) {
            return Ok(None);
        }
        Ok(free
            .into_iter()
            .find(|lane| !run.left_down.contains_key(lane)))
    }

    fn keep_scope_landers(
        &mut self,
        run: &Run,
        past_grace: bool,
        seen: &mut BTreeMap<Member, Seen>,
        now: Timestamp,
    ) -> Result<ControlFlow<Kept, bool>, Error> {
        let mut with_work = Vec::new();
        for scope in unit_scopes_to_land(self.store, self.scopes)? {
            with_work.push(Member::of_scope(self.store, &scope)?);
        }
        let mut landers: Vec<Member> = seen
            .keys()
            .filter(|member| matches!(member, Member::ScopeLander { .. }))
            .cloned()
            .collect();
        landers.extend(with_work.iter().cloned());
        landers.sort_unstable();
        landers.dedup();
        let mut any_wanted = false;
        for member in landers {
            let wanted = with_work.contains(&member)
                && !run.left_down.contains_key(&member.seat())
                && !past_grace;
            any_wanted |= wanted;
            let found = seen.entry(member.clone()).or_default().clone();
            if found.alive() && past_grace {
                if let Some(job) = found.latest() {
                    self.stop_member(run, &member, job, NO_LONGER_WANTED, now)?;
                }
            } else if let ControlFlow::Break(ended) =
                self.bring_up(run, member, wanted, seen, now)?
            {
                return Ok(ControlFlow::Break(ended));
            }
        }
        Ok(ControlFlow::Continue(any_wanted))
    }

    fn members(&mut self, run: &Run, now: Timestamp) -> Result<BTreeMap<Member, Seen>, Error> {
        let prefix = MemberTag::of_run(run.id);
        let mut jobs = Jobs::new(self.store, self.os);
        let ours: Vec<Job> = jobs
            .list(None)?
            .into_iter()
            .filter(|job| {
                job.tag
                    .as_deref()
                    .is_some_and(|tag| tag.starts_with(&prefix))
            })
            .collect();
        let mut by_seat: Vec<(u32, Job)> = Vec::new();
        for job in ours {
            let Some(tag) = job.tag.as_deref().and_then(MemberTag::parse) else {
                continue;
            };
            let job = if job.state.is_final() {
                job
            } else {
                jobs.observe(job.id, now)?
            };
            by_seat.push((tag.seat, job));
        }
        let mut seen: BTreeMap<Member, Seen> = BTreeMap::new();
        for (seat, job) in by_seat {
            let member = Member::in_seat(self.store, seat)?;
            seen.entry(member).or_default().jobs.push(job);
        }
        Ok(seen)
    }

    fn held_by_lanes(&mut self) -> Result<BTreeMap<u32, Vec<(tracker::UnitId, u32)>>, Error> {
        let mut held: BTreeMap<u32, Vec<(tracker::UnitId, u32)>> = BTreeMap::new();
        for unit in Tracker::new(self.store).held()? {
            if let Some(lane) = unit.holder.as_deref().and_then(tracker::lane_of_holder) {
                held.entry(lane).or_default().push((unit.id, unit.attempt));
            }
        }
        Ok(held)
    }

    fn stop_overrunning(
        &mut self,
        held: &BTreeMap<u32, Vec<(tracker::UnitId, u32)>>,
        now: Timestamp,
    ) -> Result<(), Error> {
        for &(unit, attempt) in held.values().flatten() {
            Runs::new(self.store).do_not_count_with_cause(
                unit,
                attempt,
                STOPPED_AT_STOP_TIME,
                tracker::Cause::StopTime,
                now,
            )?;
            let mut jobs = Jobs::new(self.store, self.os);
            for job in jobs.list(None)? {
                if job.state.is_final() || job.state == machines::job::State::Stopping {
                    continue;
                }
                let tag = job.tag.as_deref();
                let of_attempt = tag
                    .and_then(StepTag::parse)
                    .map(|step| (step.unit, step.attempt))
                    .or_else(|| {
                        tag.and_then(CheckRunTag::parse)
                            .map(|run| (run.unit, run.attempt))
                    })
                    .or_else(|| {
                        tag.and_then(SessionJobTag::parse)
                            .map(|job| (job.unit, job.attempt))
                    })
                    .or_else(|| {
                        tag.and_then(SessionCopyTag::parse)
                            .map(|copy| (copy.unit, copy.attempt))
                    });
                if of_attempt == Some((unit, attempt))
                    && jobs
                        .stop(job.id, KEEPER_ACTOR, STOPPED_AT_STOP_TIME, now)?
                        .asked
                {
                    tracing::info!(
                        name: "keeper.stopped_overrunning",
                        unit = unit.0,
                        attempt,
                        job = job.id.0,
                        "keeper.stopped_overrunning"
                    );
                }
            }
        }
        Ok(())
    }

    fn end_members_asked_to_restart(
        &mut self,
        run: &Run,
        seen: &mut BTreeMap<Member, Seen>,
        now: Timestamp,
    ) -> Result<(), Error> {
        for (member, found) in seen
            .iter_mut()
            .filter(|(member, _)| **member != Member::StackLander)
        {
            let Some(restart) = run.asked_to_restart(member.seat()) else {
                continue;
            };
            let Some(job) = found.jobs.last_mut().filter(|job| !job.state.is_final()) else {
                continue;
            };
            let because = match restart.why.trim() {
                "" => String::new(),
                why => format!(" ({why})"),
            };
            let why = format!(
                "{} restarts it{because}; its sessions keep running",
                restart.by
            );
            if let Some(stopped) = self.stop_member(run, member, job, &why, now)? {
                *job = stopped;
            }
        }
        Ok(())
    }

    fn move_members(
        &mut self,
        run: &Run,
        seen: &mut BTreeMap<Member, Seen>,
        now: Timestamp,
    ) -> Result<(), Error> {
        let Some(since) = run.members_start_since() else {
            return Ok(());
        };
        let moved = run.build.as_ref().map(|build| build.since);
        for (member, found) in seen
            .iter_mut()
            .filter(|(member, _)| **member != Member::StackLander)
        {
            let Some(job) = found.jobs.last_mut() else {
                continue;
            };
            if job.state.is_final() || job.launched_at >= since {
                continue;
            }
            let why = match moved.filter(|moved| job.launched_at < *moved) {
                Some(moved) => format!(
                    "it was started before the run moved to wf build {} at {moved}, so it is started again from that wf build; its sessions keep running",
                    self.build
                ),
                None => format!(
                    "it was started before up changed the environment the run passes on, at {since}, so it is started again with the new one; its sessions keep running"
                ),
            };
            if let Some(stopped) = self.stop_member(run, member, job, &why, now)? {
                *job = stopped;
            }
        }
        Ok(())
    }

    fn stop_member(
        &mut self,
        run: &Run,
        member: &Member,
        job: &Job,
        why: &str,
        now: Timestamp,
    ) -> Result<Option<Job>, Error> {
        if job.state == machines::job::State::Stopping {
            return Ok(None);
        }
        let after = Jobs::new(self.store, self.os).stop(job.id, KEEPER_ACTOR, why, now)?;
        if after.asked {
            tracing::info!(
                name: "keeper.stopped",
                run = run.id.0,
                member = %member,
                job = job.id.0,
                why,
                "keeper.stopped"
            );
        }
        Ok(Some(after.job))
    }

    fn bring_up(
        &mut self,
        run: &Run,
        member: Member,
        wanted: bool,
        seen: &mut BTreeMap<Member, Seen>,
        now: Timestamp,
    ) -> Result<ControlFlow<Kept>, Error> {
        let found = seen.entry(member.clone()).or_default();
        if !wanted || found.alive() {
            return Ok(ControlFlow::Continue(()));
        }
        let moved = run.members_start_since();
        let retried = run.retrying.get(&member.seat()).map(|retry| retry.since);
        let restarted = run
            .restarts
            .get(&member.seat())
            .map(|restart| restart.asked_at);
        let counted_since = moved
            .into_iter()
            .chain(retried)
            .chain(restarted)
            .fold(run.upped_at, Timestamp::max);
        let deaths = found.fast_deaths(counted_since);
        if deaths.len() >= FAST_DEATHS_TO_LEAVE_DOWN {
            let hows: Vec<String> = deaths.iter().map(|job| how_it_ended(job)).collect();
            let output = deaths
                .first()
                .map(|job| job.spec.output.display().to_string())
                .unwrap_or_default();
            let why = format!(
                "{member} died {} times within {:#} of starting ({}); its last output is in {output}. Fix it, then run up again to bring it back at once",
                deaths.len(),
                DIES_FAST_WITHIN,
                hows.join(", ")
            );
            Runs::new(self.store).leave_down(run.id, member.seat(), &why, || self.clock.now())?;
            return Ok(ControlFlow::Continue(()));
        }
        let start = u32::try_from(found.jobs.len()).unwrap_or(u32::MAX) + 1;
        let tag = MemberTag {
            run: run.id,
            seat: member.seat(),
            start,
        };
        let request = Request {
            tag: Some(tag.to_string()),
            ..(self.launch)(member.clone(), run)
        };
        let file = PathBuf::from(request.command.first().map_or("", String::as_str));
        let installed = match (self.file_build)(&file) {
            Ok(installed) => installed,
            Err(unread) => {
                let why = format!(
                    "{member} was not started because the keeper cannot read {} to learn its wf build ({}). Install the factory, then run up again to bring it back",
                    file.display(),
                    unread.why
                );
                Runs::new(self.store)
                    .leave_down_until_up(run.id, member.seat(), &why, || self.clock.now())?;
                return Ok(ControlFlow::Continue(()));
            }
        };
        if installed != self.build {
            tracing::warn!(
                name: "keeper.another_build_installed",
                run = run.id.0,
                member = %member,
                file = %file.display(),
                installed = %installed,
                build = %self.build,
                "keeper.another_build_installed: the file it would start is wf build {installed} and this keeper is wf build {}, so it starts nothing and ends, and the keeper started in its place moves the run onto the installed wf build",
                self.build
            );
            return Ok(ControlFlow::Break(Kept::AnotherBuildInstalled {
                run: run.id,
                file,
                installed,
            }));
        }
        std::fs::create_dir_all(&request.output_dir).map_err(|source| Error::Io {
            what: "create",
            path: request.output_dir.clone(),
            source,
        })?;
        if run.asked_to_restart(member.seat()).is_some() {
            Runs::new(self.store).starts_after_a_restart(run.id, member.seat(), now)?;
        }
        let job =
            Jobs::new(self.store, self.os).launch_until_stopped(&request, KEEPER_ACTOR, now)?;
        tracing::info!(
            name: "keeper.started",
            run = run.id.0,
            member = %member,
            start,
            job = job.id.0,
            "keeper.started"
        );
        found.jobs.push(job);
        Ok(ControlFlow::Continue(()))
    }
}

#[cfg(test)]
mod tests {
    use tracker::{RunId, SCOPE_SEATS_FROM, STACK_LANDER_SEAT};

    use super::{
        MemberTag, STACK_GATE_TAG, commit_a_stack_gate_ran_at, is_stack_named_tests_job,
        stack_gate_job_tag, stack_gate_tag, stack_named_tests_job_tag,
    };

    #[test]
    fn a_run_of_named_tests_is_the_stack_landers_and_never_read_as_its_gate() {
        let at = jiff::Timestamp::UNIX_EPOCH;
        for run in [None, Some(RunId(7))] {
            let gate = stack_gate_job_tag(run, "a3f1c5", at);
            assert_eq!(commit_a_stack_gate_ran_at(&gate), Some("a3f1c5"));
            assert!(!is_stack_named_tests_job(&gate), "{gate}");
            let tests = stack_named_tests_job_tag(run, "a3f1c5", at);
            assert_eq!(commit_a_stack_gate_ran_at(&tests), None);
            assert!(is_stack_named_tests_job(&tests), "{tests}");
            let of_the_lander = run.map_or(String::from(STACK_GATE_TAG), stack_gate_tag);
            assert!(tests.starts_with(&of_the_lander), "{tests}");
        }
    }

    #[test]
    fn a_member_tag_reads_back_and_is_never_taken_for_a_step() {
        for seat in [3, 0, STACK_LANDER_SEAT, SCOPE_SEATS_FROM] {
            let tag = MemberTag {
                run: RunId(7),
                seat,
                start: 2,
            };
            assert_eq!(MemberTag::parse(&tag.to_string()), Some(tag));
            assert!(tag.to_string().starts_with(&MemberTag::of_run(RunId(7))));
            assert_eq!(crate::work::StepTag::parse(&tag.to_string()), None);
        }
        assert_eq!(
            MemberTag {
                run: RunId(7),
                seat: 0,
                start: 1
            }
            .to_string(),
            "run7.m0.n1"
        );
        assert!(!"run71.m1.n1".starts_with(&MemberTag::of_run(RunId(7))));
        for bad in ["", "run7.m1", "run7.mx.n1", "t1.a2.s3"] {
            assert_eq!(MemberTag::parse(bad), None, "{bad}");
        }
    }
}

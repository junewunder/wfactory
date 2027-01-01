use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use jiff::SignedDuration;
use jiff::Timestamp;
use jobs::{Job, JobId, Jobs, MAX_ROOM_POLL, NoRoom, Policy, Request, WaitForRoom};
use machines::Machine;
use machines::job::State;
use rusqlite::{OptionalExtension, params};
use tracker::{LaneWaitId, LaneWaits, RoomWait, Tracker, WaitsOn};

use crate::check::RunCheck;
use crate::clock::{Clock, Stopwatch};
use crate::command::Run;
use crate::files_copy::FilesCopy;
use crate::give_back::give_back_builds_for_room;
use crate::missing_program::pause_of_program;
use crate::plan_try::{pause_unless_it_tries, tries_as};
use crate::session::{ProviderLink, Worker};
use crate::session_jobs::{live_session_jobs, stop_session_jobs};
use crate::session_time::{CheckTime, check_spans, session_past_its_limit};
use crate::start::StopAndWait;
use crate::taken_by::OutOfReach;
use crate::tools::{SESSION_ENDED, SESSION_SUBMITTED, live_check_runs, past_its_limit};
use crate::usage::{PlanWithLevel, RateLimits, take_reading};
use crate::{Cx, Error, JOBS_DIR, LANE_ACTOR, Stop};

pub struct Launch<'r> {
    pub command: Vec<String>,
    pub dir: &'r Path,
    pub env: BTreeMap<String, String>,
    pub memory_max: Option<u64>,
    pub memory_needed: Option<u64>,
    pub slots: Vec<String>,
    pub merge_check: bool,
    pub sandbox: Option<os::Sandbox>,
}

type AsSet<'s, T> = &'s dyn Fn(&mut Cx<'_>) -> Result<T, Stop>;

pub(crate) struct WhoseTurn {
    pub plan: Option<crate::Plan>,
    pub program: String,
}

#[derive(Clone, Copy)]
pub(crate) struct StartsSession<'s> {
    pub whose_turn: AsSet<'s, WhoseTurn>,
    pub command: AsSet<'s, Vec<String>>,
}

#[derive(Clone, Copy)]
pub(crate) struct Watch<'w> {
    pub worker: &'w dyn Worker,
    pub effect: i64,
    pub checks: &'w [RunCheck],
    pub starts: &'w [Run],
    pub whole_limit: SignedDuration,
    pub silent_after: SignedDuration,
    pub resumed: bool,
}

pub struct Waited {
    pub job: Job,
    pub past_limit: Option<SignedDuration>,
    pub silent: bool,
    pub unreachable: Option<String>,
}

impl Waited {
    pub fn timed_out(&self) -> bool {
        self.past_limit.is_some()
    }
}

const RECONNECTING_FOR: SignedDuration = SignedDuration::from_mins(5);
const RECONNECTS_AT_LEAST_EVERY: SignedDuration = SignedDuration::from_mins(2);

struct Reconnecting {
    began: Stopwatch,
    last: Stopwatch,
    lasted: SignedDuration,
    words: String,
}

impl Reconnecting {
    fn again(before: Option<Reconnecting>, words: String, clock: &dyn Clock) -> Reconnecting {
        let last = Stopwatch::start(clock);
        let began = before
            .filter(|before| before.last.elapsed(clock) <= RECONNECTS_AT_LEAST_EVERY)
            .map_or(last, |before| before.began);
        Reconnecting {
            began,
            last,
            lasted: began.elapsed(clock),
            words,
        }
    }
}

struct Hearing {
    read_to: u64,
    partial: Vec<u8>,
    open_calls: BTreeSet<String>,
    quiet: Stopwatch,
    rate_limits: RateLimits,
    used_a_tool: bool,
    live_from: Option<u64>,
    reconnecting: Option<Reconnecting>,
}

impl Hearing {
    fn start(clock: &dyn Clock) -> Hearing {
        Hearing {
            read_to: 0,
            partial: Vec::new(),
            open_calls: BTreeSet::new(),
            quiet: Stopwatch::start(clock),
            rate_limits: RateLimits::default(),
            used_a_tool: false,
            live_from: None,
            reconnecting: None,
        }
    }

    fn listen(&mut self, worker: &dyn Worker, output: &Path, clock: &dyn Clock, resumed: bool) {
        let Ok(mut file) = File::open(output) else {
            return;
        };
        let length = file.metadata().map_or(0, |metadata| metadata.len());
        let live_from = *self
            .live_from
            .get_or_insert(if resumed { length } else { 0 });
        if length < self.read_to {
            self.read_to = 0;
            self.partial.clear();
        }
        if length == self.read_to || file.seek(SeekFrom::Start(self.read_to)).is_err() {
            return;
        }
        let mut heard = Vec::new();
        let Ok(read) = file.read_to_end(&mut heard) else {
            return;
        };
        if read == 0 {
            return;
        }
        self.read_to += read as u64;
        self.quiet = Stopwatch::start(clock);
        self.partial.extend_from_slice(&heard);
        let mut line_end = self.read_to - self.partial.len() as u64;
        while let Some(end) = self.partial.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.partial.drain(..=end).collect();
            line_end += line.len() as u64;
            let line = String::from_utf8_lossy(&line);
            worker.hear(&line, &mut self.open_calls);
            self.used_a_tool |= !self.open_calls.is_empty();
            match worker.provider_link(&line) {
                Some(ProviderLink::Reconnecting(words)) => {
                    let before = self.reconnecting.take();
                    self.reconnecting = Some(Reconnecting::again(before, words, clock));
                }
                Some(ProviderLink::Working) => self.reconnecting = None,
                None => {}
            }
            if line_end > live_from {
                self.rate_limits.update(worker.rate_limits(&line));
            }
        }
    }

    fn silent_for(&self, clock: &dyn Clock, limit: SignedDuration) -> bool {
        self.open_calls.is_empty() && self.quiet.elapsed(clock) >= limit
    }

    fn unreachable(&self) -> Option<&str> {
        self.reconnecting
            .as_ref()
            .filter(|reconnecting| reconnecting.lasted >= RECONNECTING_FOR)
            .map(|reconnecting| reconnecting.words.as_str())
    }
}

fn only_reconnected() -> String {
    format!("it did nothing but reconnect to its provider for {RECONNECTING_FOR:#}")
}

pub fn silent_for(limit: SignedDuration) -> String {
    format!("it was silent for {limit:#} with no tool call open")
}

pub(crate) fn out_of_reach_of(jobs: &Jobs<'_>, job: &Job) -> Option<Box<OutOfReach>> {
    let under = jobs.under_another_runner(job)?;
    Some(Box::new(OutOfReach { job: job.id, under }))
}

impl Cx<'_> {
    pub(crate) fn found_by_tag(&mut self, seq: u32) -> Result<Option<Job>, Stop> {
        let tag = self.tag(seq);
        Ok(Jobs::new(self.store, self.os)
            .by_tag(&tag)
            .map_err(Error::from)?)
    }

    pub(crate) fn wait_out_jobs_in(&mut self, dir: &Path, kept: &Path) -> Result<(), Stop> {
        loop {
            let now = self.clock.now();
            let mut jobs = Jobs::new(self.store, self.os);
            let mut not_ended = Vec::new();
            let mut out_of_reach = None;
            for job in jobs.list(None).map_err(Error::from)? {
                if job.state.is_final() || !crate::keyed::writes_into(&job.spec, dir, kept) {
                    continue;
                }
                let job = jobs.observe(job.id, now).map_err(Error::from)?;
                if !job.state.is_final() {
                    not_ended.push(job.id.0);
                    out_of_reach = out_of_reach.or(out_of_reach_of(&jobs, &job));
                }
            }
            self.tell_its_session_of(out_of_reach);
            if not_ended.is_empty() {
                return Ok(());
            }
            tracing::info!(
                name: "check.tree_in_use",
                unit = self.unit.id.0,
                attempt = self.attempt,
                tree = %dir.display(),
                kept = %kept.display(),
                jobs = format!("{not_ended:?}"),
                "check.tree_in_use"
            );
            self.keep_lease(now)?;
            self.clock.sleep(self.settings.poll);
        }
    }

    pub(crate) fn tell_its_session_of(&self, out_of_reach: Option<Box<OutOfReach>>) {
        if let Some(taken) = self.taken_by {
            let target = (self.unit.id, self.attempt);
            taken
                .handover
                .waits_on_a_job_out_of_reach(target, out_of_reach);
        }
    }

    fn keep_lease_or_stop(&mut self, id: JobId, now: Timestamp) -> Result<(), Stop> {
        self.keep_lease(now)
            .inspect_err(|stop| self.stop_job(id, &stop.to_string()))
    }

    pub(crate) fn lands_for_every_lane(&self) -> bool {
        matches!(self.fence, crate::Fence::Candidate(_))
    }

    pub(crate) fn launch(&mut self, seq: u32, launch: Launch<'_>) -> Result<Job, Stop> {
        self.launch_within(seq, launch, None, None, None)
    }

    pub(crate) fn launch_within(
        &mut self,
        seq: u32,
        launch: Launch<'_>,
        time_limit: Option<SignedDuration>,
        github: Option<&crate::Gh>,
        session: Option<StartsSession<'_>>,
    ) -> Result<Job, Stop> {
        let output_dir = self.state_dir.join(JOBS_DIR);
        std::fs::create_dir_all(&output_dir).map_err(|source| Error::Io {
            what: "create",
            path: output_dir.clone(),
            source,
        })?;
        let mut env = self.passed_env.clone();
        env.extend(launch.env);
        let mut request = Request {
            merge_check: launch.merge_check,
            sandbox: launch.sandbox,
            command: launch.command,
            dir: launch.dir.to_path_buf(),
            env,
            output_dir,
            memory_max: launch.memory_max,
            memory_needed: launch.memory_needed,
            slots: launch.slots,
            stop_timeout: self.settings.stop_timeout,
            time_limit,
            tag: Some(self.tag(seq)),
        };
        let mut wait = WaitForRoom::new();
        let mut row: Option<LaneWaitId> = None;
        let mut waited = std::time::Duration::ZERO;
        let launched = loop {
            if let Some(session) = session {
                let command = self.wait_until_served(session.whose_turn).and_then(|()| {
                    self.end_pause_the_unit_was_resumed_under();
                    (session.command)(self)
                });
                match command {
                    Ok(command) => request.command = command,
                    Err(stop) => {
                        wait.leave(&stop.to_string(), self.clock.now());
                        break Err(stop);
                    }
                }
            }
            if let Some(gh) = github
                && let Err(error) = gh.before_job(&request, &mut waited)
            {
                wait.leave(&error.to_string(), self.clock.now());
                break Err(Error::from(error).into());
            }
            let now = self.clock.now();
            let policy = self.policy();
            match Jobs::new(self.store, self.os)
                .with_policy(policy)
                .with_own_tmpdir(crate::needs_own_tmpdir(&request))
                .launch_or_wait(&request, &self.settings.holder, &mut wait, now)
            {
                Ok(job) => break Ok(job),
                Err(jobs::Error::NoRoom(no_room)) => {
                    if wait.logged_at() == Some(now) {
                        self.record_room_wait(&mut row, &no_room);
                    }
                    give_back_builds_for_room(
                        &Jobs::new(self.store, self.os),
                        &no_room,
                        self.settings.git_limit,
                    );
                    if let Err(stop) = self.keep_lease(now) {
                        wait.leave(&stop.to_string(), self.clock.now());
                        break Err(stop);
                    }
                    self.clock
                        .sleep(wait.asks_again_in(self.settings.room_poll.min(MAX_ROOM_POLL)));
                }
                Err(other) => break Err(Error::from(other).into()),
            }
        };
        if row.is_some() {
            let clock = self.clock;
            if let Err(error) =
                LaneWaits::new(self.store).end(&self.settings.holder, WaitsOn::Room, || clock.now())
            {
                tracing::warn!(name: "lane.room_wait_not_ended", holder = self.settings.holder, why = %error, "lane.room_wait_not_ended");
            }
        }
        launched
    }

    fn end_pause_the_unit_was_resumed_under(&mut self) {
        let clock = self.clock;
        if let Err(error) =
            LaneWaits::new(self.store).end(&self.settings.holder, WaitsOn::Usage, || clock.now())
        {
            tracing::warn!(name: "lane.pause_not_ended", holder = self.settings.holder, why = %error, "lane.pause_not_ended");
        }
    }

    fn record_room_wait(&mut self, row: &mut Option<LaneWaitId>, no_room: &NoRoom) {
        if crate::held_by_a_session(&self.settings.holder) {
            return;
        }
        let lacks = no_room.lacks();
        let wait = RoomWait {
            unit: self.unit.id,
            attempt: self.attempt,
            memory: lacks.memory,
            slots: lacks.slots,
            why: no_room.to_string(),
        };
        let clock = self.clock;
        let mut waits = LaneWaits::new(self.store);
        let recorded = match row {
            Some(id) => waits.still_waits_for_room(*id, &wait),
            None => waits
                .waits_for_room(&self.settings.holder, &wait, || clock.now())
                .map(|id| *row = Some(id)),
        };
        if let Err(error) = recorded {
            tracing::warn!(name: "lane.room_wait_not_recorded", holder = self.settings.holder, why = %error, "lane.room_wait_not_recorded");
        }
    }

    pub(crate) fn policy(&self) -> Policy {
        Policy {
            memory_reserve: self.settings.memory_reserve,
            slots: self.settings.slot_limits.clone(),
            machine_file: self.settings.machine_file.clone(),
            ..Policy::default()
        }
    }

    pub(crate) fn wait(
        &mut self,
        id: JobId,
        time_limit: SignedDuration,
        session: Option<Watch<'_>>,
    ) -> Result<Waited, Stop> {
        self.wait_leaving_out(id, time_limit, session, &|_, _| SignedDuration::ZERO)
    }

    pub(crate) fn wait_leaving_out(
        &mut self,
        id: JobId,
        time_limit: SignedDuration,
        session: Option<Watch<'_>>,
        no_working_time: &dyn Fn(Timestamp, Timestamp) -> SignedDuration,
    ) -> Result<Waited, Stop> {
        let mut asked = false;
        let mut past_limit: Option<SignedDuration> = None;
        let mut silent = false;
        let mut ran: Option<Stopwatch> = None;
        let mut check_time: Option<CheckTime> = None;
        let mut since_submitted: Option<Stopwatch> = None;
        let mut runs_ran: BTreeMap<JobId, Stopwatch> = BTreeMap::new();
        let mut hearing = Hearing::start(self.clock);
        let mut looks_again_in = self.settings.first_poll.min(self.settings.poll);
        loop {
            let now = self.clock.now();
            let mut jobs = Jobs::new(self.store, self.os);
            let job = jobs.observe(id, now).map_err(Error::from)?;
            let out_of_reach = out_of_reach_of(&jobs, &job);
            let is_out_of_reach = out_of_reach.is_some();
            self.tell_its_session_of(out_of_reach);
            if is_out_of_reach {
                self.keep_lease_or_stop(id, now)?;
                self.clock.sleep(self.settings.poll);
                continue;
            }
            if job.state.is_final() {
                past_limit = jobs::stopped_past_limit(self.store.sql()?, id)
                    .map_err(Error::from)?
                    .or(past_limit);
                if let Some(watch) = session {
                    self.stop_check_runs(watch, SESSION_ENDED, now)?;
                    self.remove_copies_of_session(watch.effect)?;
                }
                let unreachable =
                    jobs::stopped_unreachable(self.store.sql()?, id).map_err(Error::from)?;
                return Ok(Waited {
                    job,
                    unreachable,
                    past_limit,
                    silent,
                });
            }
            if let Some(watch) = session {
                self.stop_check_runs_past_their_limit(watch, &mut runs_ran, now)?;
            }
            let ran = *ran.get_or_insert_with(|| Stopwatch::of_a_job(self.clock, self.os, &job));
            let passed = match session {
                Some(watch) => {
                    let check_time =
                        check_time.get_or_insert_with(|| CheckTime::since(job.launched_at));
                    self.session_limit_passed(watch, time_limit, ran, check_time)?
                }
                None => {
                    let ran = ran.elapsed(self.clock);
                    (ran > time_limit && ran > time_limit + no_working_time(job.launched_at, now))
                        .then_some(time_limit)
                }
            };
            if let Some(limit) = passed {
                if job.state == State::Stopping {
                    past_limit = past_limit.or(passed);
                } else if !asked {
                    let note = session_past_its_limit(limit, time_limit);
                    asked = true;
                    past_limit = Jobs::new(self.store, self.os)
                        .stop_past_limit(id, LANE_ACTOR, &note, limit, now)
                        .map_err(Error::from)?
                        .asked
                        .then_some(limit);
                }
            }
            if let Some(watch) = session {
                hearing.listen(watch.worker, &job.spec.output, self.clock, watch.resumed);
                self.take_reading(
                    watch.worker.plan(),
                    &std::mem::take(&mut hearing.rate_limits),
                    now,
                    now,
                );
                if std::mem::take(&mut hearing.used_a_tool) {
                    self.served_since(watch.worker.plan(), job.launched_at);
                }
                if since_submitted.is_none()
                    && let Some(submitted_at) = self.submitted_at(watch.effect)?
                {
                    since_submitted = Some(Stopwatch::since(self.clock, submitted_at));
                }
                if !asked
                    && job.state != State::Stopping
                    && since_submitted.is_some_and(|since| {
                        since.elapsed(self.clock) >= self.settings.submit_grace
                    })
                {
                    let note = format!(
                        "it had submitted and kept running for {:#}",
                        self.settings.submit_grace
                    );
                    crate::submit::act_on_submission(
                        self.store.sql()?,
                        (self.unit.id, self.attempt, watch.effect),
                        crate::submit::ActedOn::GraceStop,
                    )
                    .map_err(Error::from)?;
                    Jobs::new(self.store, self.os)
                        .stop(id, LANE_ACTOR, &note, now)
                        .map_err(Error::from)?;
                    self.stop_check_runs(watch, SESSION_SUBMITTED, now)?;
                    asked = true;
                }
                if !asked
                    && job.state != State::Stopping
                    && since_submitted.is_none()
                    && let Some(words) = hearing.unreachable()
                {
                    Jobs::new(self.store, self.os)
                        .stop_unreachable(id, LANE_ACTOR, &only_reconnected(), words, now)
                        .map_err(Error::from)?;
                    asked = true;
                }
                if !asked
                    && job.state != State::Stopping
                    && watch.worker.follows_tool_calls()
                    && hearing.silent_for(self.clock, watch.silent_after)
                {
                    asked = true;
                    silent = Jobs::new(self.store, self.os)
                        .stop(id, LANE_ACTOR, &silent_for(watch.silent_after), now)
                        .map_err(Error::from)?
                        .asked;
                }
            }
            self.keep_lease_or_stop(id, now)?;
            self.clock.sleep(looks_again_in);
            looks_again_in = looks_again_in.saturating_mul(2).min(self.settings.poll);
        }
    }

    fn session_limit_passed(
        &mut self,
        watch: Watch<'_>,
        time_limit: SignedDuration,
        ran: Stopwatch,
        check_time: &mut CheckTime,
    ) -> Result<Option<SignedDuration>, Error> {
        let spans = if watch.checks.is_empty() {
            Vec::new()
        } else {
            check_spans(
                self.store,
                self.os,
                self.unit.id,
                self.attempt,
                watch.effect,
            )?
        };
        let now = self.clock.now();
        let ran = ran.elapsed(self.clock);
        let left_out = check_time.count_to(now, ran, spans);
        Ok(if ran.saturating_sub(left_out) > time_limit {
            Some(time_limit)
        } else {
            (ran > watch.whole_limit).then_some(watch.whole_limit)
        })
    }

    pub(crate) fn with_level(
        &self,
        plan: Option<crate::Plan>,
    ) -> Result<Option<PlanWithLevel>, Error> {
        Ok(plan
            .map(|plan| plan.with_level_for(self.store, &self.unit, self.settings.pause_below))
            .transpose()?)
    }

    fn wait_until_served(&mut self, whose_turn: AsSet<'_, WhoseTurn>) -> Result<(), Stop> {
        let clock = self.clock;
        let holder = &self.settings.holder;
        let by = tries_as(self.store, self.settings);
        let mut paused = false;
        let result = loop {
            let now = clock.now();
            if let Err(stop) = self.keep_lease(now).and_then(|()| {
                crate::journal::refuse_unless_live(
                    self.fence,
                    self.store.sql()?,
                    self.unit.id,
                    self.attempt,
                )
            }) {
                break Err(stop);
            }
            let WhoseTurn { plan, program } = match whose_turn(self) {
                Ok(turn) => turn,
                Err(stop) => break Err(stop),
            };
            let missing = pause_of_program(self.state_dir, &program, now);
            let plan = self.with_level(plan)?;
            let pause = pause_unless_it_tries(plan.as_ref(), missing, self.settings, &by, now);
            let Some(pause) = pause else {
                break Ok(());
            };
            paused = true;
            LaneWaits::new(self.store)
                .paused_for_usage(holder, pause.until, &pause.why, || clock.now())
                .map_err(Error::from)?;
            clock.sleep(
                pause
                    .until
                    .duration_since(now)
                    .min(crate::USAGE_RECHECK)
                    .min(self.settings.lease_ttl / 3)
                    .max(SignedDuration::from_millis(1)),
            );
        };
        if paused {
            LaneWaits::new(self.store)
                .end(holder, WaitsOn::Usage, || clock.now())
                .map_err(Error::from)?;
        }
        result
    }

    pub(crate) fn take_reading(
        &self,
        plan: Option<crate::Plan>,
        limits: &RateLimits,
        at: Timestamp,
        now: Timestamp,
    ) {
        if let Some(plan) = plan {
            self.keep_in_usage_file(Some(plan), |path| take_reading(plan, path, limits, at, now));
        }
    }

    pub(crate) fn keep_in_usage_file(
        &self,
        plan: Option<crate::Plan>,
        keep: impl FnOnce(&Path) -> Result<(), Error>,
    ) {
        if let Some(path) = plan
            .zip(self.settings.usage_file.as_ref())
            .map(|(p, f)| p.file(f))
            && let Err(error) = keep(&path)
        {
            tracing::warn!(name: "usage.not_kept", path = %path.display(), why = %error, "usage.not_kept");
        }
    }

    fn stop_check_runs(
        &mut self,
        watch: Watch<'_>,
        note: &str,
        now: Timestamp,
    ) -> Result<(), Error> {
        self.stop_runs_of_session(watch.effect, note, now)
    }

    fn remove_copies_of_session(&mut self, effect: i64) -> Result<(), Error> {
        let session = (self.unit.id, self.attempt, effect);
        let mut copies = FilesCopy::of_units(self.state_dir)?;
        copies.retain(|copy| copy.session() == Some(session));
        if copies.is_empty() {
            return Ok(());
        }
        let ended = StopAndWait {
            store: self.store,
            os: self.os,
            clock: self.clock,
            poll: self.settings.poll,
            stop_timeout: self.settings.stop_timeout,
            build: &self.settings.build,
        }
        .copies_of(session)?;
        if ended {
            for copy in copies {
                copy.remove_or_warn(&self.repo.root);
            }
        }
        Ok(())
    }

    pub(crate) fn stop_runs_of_session(
        &mut self,
        effect: i64,
        note: &str,
        now: Timestamp,
    ) -> Result<(), Error> {
        let mut jobs = Jobs::new(self.store, self.os);
        for (_, run) in live_check_runs(&mut jobs, self.unit.id, self.attempt, effect, now)? {
            jobs.stop(run.id, LANE_ACTOR, note, now)?;
        }
        drop(jobs);
        stop_session_jobs(
            self.store,
            self.os,
            (self.unit.id, self.attempt, effect),
            note,
            now,
        )
    }

    fn stop_check_runs_past_their_limit(
        &mut self,
        watch: Watch<'_>,
        runs_ran: &mut BTreeMap<JobId, Stopwatch>,
        now: Timestamp,
    ) -> Result<(), Error> {
        let (clock, os) = (self.clock, self.os);
        let mut jobs = Jobs::new(self.store, os);
        for (tag, run) in live_check_runs(&mut jobs, self.unit.id, self.attempt, watch.effect, now)?
        {
            let Some(check) = watch.checks.get(tag.check) else {
                continue;
            };
            let ran = runs_ran
                .entry(run.id)
                .or_insert_with(|| Stopwatch::of_a_job(clock, os, &run));
            if ran.elapsed(clock) > check.time_limit {
                jobs.stop_past_limit(
                    run.id,
                    LANE_ACTOR,
                    &past_its_limit(check.time_limit),
                    check.time_limit,
                    now,
                )?;
            }
        }
        for (tag, job) in
            live_session_jobs(&mut jobs, self.unit.id, self.attempt, watch.effect, now)?
        {
            let Some(started) = watch.starts.get(tag.offered) else {
                continue;
            };
            let ran = runs_ran
                .entry(job.id)
                .or_insert_with(|| Stopwatch::of_a_job(clock, os, &job));
            if ran.elapsed(clock) > started.time_limit {
                jobs.stop_past_limit(
                    job.id,
                    LANE_ACTOR,
                    &past_its_limit(started.time_limit),
                    started.time_limit,
                    now,
                )?;
            }
        }
        Ok(())
    }

    pub(crate) fn submitted_at(&self, effect: i64) -> Result<Option<jiff::Timestamp>, Error> {
        let at: Option<i64> = self
            .store
            .sql()?
            .query_row(
                "SELECT at FROM submission WHERE effect = ?1",
                params![effect],
                |row| row.get(0),
            )
            .optional()?;
        at.map(|at| {
            jiff::Timestamp::from_millisecond(at).map_err(|_| Error::Corrupt {
                effect,
                column: "submission.at",
                value: at.to_string(),
            })
        })
        .transpose()
    }

    pub(crate) fn keep_lease(&mut self, now: jiff::Timestamp) -> Result<(), Stop> {
        let unit = self.fenced(self.store.sql()?)?;
        if !machines::unit::is_held(unit.state) {
            return Ok(());
        }
        self.unless_the_owner_stops_it()?;
        let remaining = unit
            .lease_until
            .map_or(SignedDuration::ZERO, |until| until.duration_since(now));
        if remaining < self.settings.lease_ttl / 2 {
            Tracker::new(self.store)
                .renew(self.unit.id, self.attempt, self.settings.lease_ttl, now)
                .map_err(Stop::from_fence)?;
        }
        Ok(())
    }

    fn stop_job(&mut self, id: JobId, note: &str) {
        let now = self.clock.now();
        if let Err(error) = Jobs::new(self.store, self.os).stop(id, LANE_ACTOR, note, now) {
            tracing::warn!(
                name: "job.stop_failed",
                machine = State::NAME,
                id = id.0,
                why = %error,
                "job.stop_failed"
            );
        }
    }
}

pub fn ended_in_words(waited: &Waited, time_limit: SignedDuration) -> String {
    if let Some(limit) = waited.past_limit {
        return session_past_its_limit(limit, time_limit);
    }
    waited.job.ending.as_ref().map_or_else(
        || String::from("ended with no ending recorded"),
        |ending| ending.ended.to_string(),
    )
}

pub fn run_ms(job: &Job) -> i64 {
    job.ran()
        .map_or(0, |ran| i64::try_from(ran.as_millis()).unwrap_or(i64::MAX))
}

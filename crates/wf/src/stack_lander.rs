use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, RecvTimeoutError};

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use jobs::{Ended, Job, Jobs, Policy, Request};
use lane::{
    CONFLICT_TAG, CONFLICTS_WAIT_FOR_THE_COMMAND, ConflictSettler, FailureNames, Gated, Judged,
    LEFT_BY_A_FAILED_ROUND, LEFT_BY_AN_EARLIER_LANDER, LoneChange, NOT_SETTLED_EXIT, NameGuard,
    QUICK_CHECK_PASSED_ON, RunCheck, STACK_GATE_TAG, Settling, StackChecks, StackGate, StackLander,
    StackLanderSeen, StackRound, ToGate, ToSettle, Turn,
};
use machines::Machine;
use os::Os;
use store::Store;
use tracker::{
    FailedCheck, FailedStacks, Run, RunEnvironment, RunId, Runs, STACK_LANDER_ACTOR,
    STACK_LANDER_SEAT,
};

use crate::cli::StackLanderArgs;
use crate::job::{Asking, ended_by_signal, interrupted_by, start_when_room};
use crate::output::{Output, Render};

mod gives_back;
mod settler;

pub use gives_back::{LeftBuilds, give_back_what_was_left, land_and_give_back};
pub use settler::SettlesConflicts;

const LOOKS_WHETHER_TO_LET_GO_EVERY: SignedDuration = SignedDuration::from_secs(2);

pub const NOT_SET_UP: &str = "this factory lands no stacks: add .stack_lander(gate, status) with the check that gates a stack and the commit status that says a pull request's head passed it, and give its pull requests Merges::StackLander";

#[derive(Debug, Clone)]
pub struct KeptBy {
    pub run: RunId,
    pub build: os::Build,
    pub started_at: Option<Timestamp>,
}

impl KeptBy {
    pub fn lets_go(&self, store: &mut Store) -> anyhow::Result<Option<&'static str>> {
        let run = Runs::new(store).get(self.run)?;
        Ok(if run.ended_at.is_some() {
            Some("its run is closed")
        } else if !run.stack_lander {
            Some("its run no longer keeps a stack lander")
        } else if run.leaves_behind(&self.build).is_some() {
            Some("its run moves to another wf build, which starts it again")
        } else if run.asked_to_restart(STACK_LANDER_SEAT).is_some() {
            Some("it was asked to restart, and its run starts it again")
        } else if self.started_before(run.environment.as_ref()) {
            Some("its run passes on another environment, and starts it again with that")
        } else {
            None
        })
    }

    fn still_keeps_one(&self, store: &mut Store) -> anyhow::Result<bool> {
        let run = Runs::new(store).get(self.run)?;
        Ok(run.ended_at.is_none() && run.stack_lander)
    }

    fn started_before(&self, environment: Option<&RunEnvironment>) -> bool {
        let changed = environment.zip(self.started_at);
        changed.is_some_and(|(environment, started_at)| started_at < environment.since)
    }
}

pub fn hold(
    state_dir: &Path,
    branch: &str,
    kept_by: Option<&KeptBy>,
    store: &mut Store,
    look_again_after: SignedDuration,
) -> anyhow::Result<Result<NameGuard, &'static str>> {
    loop {
        let taken = match lane::hold_stack_lander(state_dir, branch) {
            Ok(held) => return Ok(Ok(held)),
            Err(taken @ lane::Error::StackLanderTaken { .. }) => taken,
            Err(error) => return Err(error.into()),
        };
        let Some(kept_by) = kept_by else {
            return Err(taken.into());
        };
        if let Some(why) = kept_by.lets_go(store)? {
            return Ok(Err(why));
        }
        tracing::warn!(name: "stack_lander.waits_for_another", why = %taken, "stack_lander.waits_for_another");
        std::thread::sleep(look_again_after.unsigned_abs());
    }
}

pub struct GateJobs<'a> {
    pub store: &'a mut Store,
    pub os: &'a dyn Os,
    pub policy: Policy,
    pub check: &'a RunCheck,
    pub quick_check: Option<&'a RunCheck>,
    pub named_tests: Option<&'a NamedTests>,
    pub reused_check: Option<&'a RunCheck>,
    pub same_check: &'a [RunCheck],
    pub env: BTreeMap<String, String>,
    pub output_dir: PathBuf,
    pub poll: SignedDuration,
    pub room_poll: SignedDuration,
    pub clock: &'a dyn Fn() -> Timestamp,
    pub ended_by: &'a Receiver<i32>,
    pub ended: Option<i32>,
    pub round_failed: bool,
    pub kept_by: Option<KeptBy>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedTests {
    pub failed: FailureNames,
    pub run: RunCheck,
}

impl NamedTests {
    fn run_with(&self, tests: &[String]) -> RunCheck {
        let mut run = self.run.clone();
        run.command.extend_from_slice(tests);
        run
    }
}

struct Started<'a> {
    check: &'a RunCheck,
    waits_for_room: SignedDuration,
    dir: &'a Path,
    env: BTreeMap<String, String>,
    tag: String,
    before_the_merge: bool,
    before_each_try: &'a dyn Fn(),
    at_each_look: &'a dyn Fn(),
}

impl GateJobs<'_> {
    fn jobs(&mut self) -> Jobs<'_> {
        Jobs::new(self.store, self.os).with_policy(self.policy.clone())
    }

    pub fn told_to_stop_within(&mut self, wait: SignedDuration) -> anyhow::Result<bool> {
        if self.ended.is_none() {
            match self.ended_by.recv_timeout(wait.unsigned_abs()) {
                Ok(signal) => self.ended = Some(signal),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    anyhow::bail!("the watch for the signals that stop the stack lander ended")
                }
            }
        }
        Ok(self.ended.is_some())
    }

    fn stopped(&mut self, job: &Job, why: &str) -> anyhow::Result<()> {
        let (poll, clock) = (self.poll, self.clock);
        stop_the_job(&mut self.jobs(), job, why, poll, clock)
    }

    pub fn stop_every_gate(&mut self, why: &str) -> anyhow::Result<()> {
        self.stop_every_job_of(STACK_GATE_TAG, why)
    }

    fn stop_every_job_of(&mut self, tag: &str, why: &str) -> anyhow::Result<()> {
        let (poll, clock) = (self.poll, self.clock);
        stop_every_job_of(&mut self.jobs(), tag, why, poll, clock)
    }

    fn let_go(&mut self) -> anyhow::Result<Option<&'static str>> {
        match &self.kept_by {
            Some(kept_by) => kept_by.lets_go(self.store),
            None => Ok(None),
        }
    }

    fn says_it_looked(&mut self) {
        let Some(kept_by) = &self.kept_by else {
            return;
        };
        let run = kept_by.run;
        let looked = Runs::new(self.store).ran_its_first_look(
            run,
            STACK_LANDER_SEAT,
            STACK_LANDER_ACTOR,
            self.clock,
        );
        if let Err(why) = looked {
            tracing::warn!(name: "stack_lander.first_look_not_recorded", run = run.0, why = %why, "stack_lander.first_look_not_recorded");
        }
    }

    fn told_to_end_within(
        &mut self,
        wait: SignedDuration,
        still_waits: &dyn Fn() -> bool,
    ) -> anyhow::Result<Option<ExitCode>> {
        let mut left = wait;
        loop {
            let slice = match still_waits() {
                true => left.min(LOOKS_WHETHER_TO_LET_GO_EVERY),
                false => SignedDuration::ZERO,
            };
            if self.told_to_stop_within(slice)?
                && let Some(signal) = self.ended
            {
                return Ok(Some(ended_by_signal(signal)));
            }
            left = left.saturating_sub(slice);
            if !left.is_positive() || slice.is_zero() {
                return Ok(None);
            }
            if let Some(why) = self.let_go()? {
                return Ok(Some(ended_between_gates(why)));
            }
        }
    }

    pub fn gate(&mut self, asked: &ToGate<'_>) -> anyhow::Result<Gated> {
        self.says_it_looked();
        if !asked.pull_requests.is_empty() {
            self.only_these_wait(asked.still_to_land)?;
        }
        let gated = self.gated(asked)?;
        let passed = match &gated {
            Gated::Passed { .. } if asked.check == StackGate::NamedTests => None,
            Gated::Passed { .. } => Some(asked.check),
            Gated::PassedBefore { by, .. } => Some(*by),
            _ => None,
        };
        if let Some(by) = passed {
            let heads = heads_of(asked);
            self.settles_failures(|open, now| open.passed(by == StackGate::Quick, &heads, now))?;
        }
        Ok(gated)
    }

    fn only_these_wait(&mut self, still_to_land: &BTreeMap<u64, String>) -> anyhow::Result<()> {
        self.settles_failures(|open, now| open.only_these_wait(still_to_land, now))
    }

    fn settles_failures(
        &mut self,
        settle: impl FnOnce(&mut FailedStacks<'_>, Timestamp) -> Result<(), tracker::Error>,
    ) -> anyhow::Result<()> {
        if tracker::last_failed_stack(self.store.sql()?)?.is_some() {
            let now = (self.clock)();
            settle(&mut FailedStacks::new(self.store), now)?;
        }
        Ok(())
    }

    fn keeps_the_failure(
        &mut self,
        asked: &ToGate<'_>,
        job: &Job,
        check: &str,
        why: &str,
    ) -> anyhow::Result<()> {
        if asked.pull_requests.is_empty() {
            return Ok(());
        }
        let listed = match self.named_tests {
            Some(named) => tests_named_in(&job.spec.output, &named.failed)?,
            None => Vec::new(),
        };
        let failed = FailedCheck {
            check: check.to_owned(),
            quick: asked.check == StackGate::Quick,
            pull_requests: asked.pull_requests.to_vec(),
            failures: lane::names_of_failures(&job.spec.output, &listed, why)?,
            job: job.id,
            output: job.spec.output.clone(),
        };
        let now = (self.clock)();
        FailedStacks::new(self.store).failed(failed, heads_of(asked), now)?;
        Ok(())
    }

    fn forgets_failures_unless_started_again(&mut self) -> anyhow::Result<()> {
        if self.ended.is_none()
            && let Some(kept_by) = &self.kept_by
            && kept_by.still_keeps_one(self.store)?
        {
            return Ok(());
        }
        self.settles_failures(|open, now| open.lander_ended(now))
    }

    fn gated(&mut self, asked: &ToGate<'_>) -> anyhow::Result<Gated> {
        let of_named_tests;
        let check = match asked.check {
            StackGate::Full => self.check,
            StackGate::NamedTests => {
                let named = self.named_tests.context(
                    "the stack lander asked for named tests, and its factory names no command that runs them",
                )?;
                of_named_tests = named.run_with(asked.tests);
                &of_named_tests
            }
            StackGate::Quick => self
                .quick_check
                .context("the stack lander asked for a quick check, and its factory names none")?,
        };
        let interrupted = |signal| Gated::Stopped {
            why: interrupted_by(signal),
        };
        if self.told_to_stop_within(SignedDuration::ZERO)?
            && let Some(signal) = self.ended
        {
            return Ok(interrupted(signal));
        }
        if let Some(why) = self.let_go()? {
            return Ok(Gated::Stopped {
                why: String::from(why),
            });
        }
        let checks = StackChecks {
            full: self.check,
            same_as_full: self.same_check,
            quick: self.quick_check,
        };
        if let Some(passed) = lane::passed_before(self.store, self.os, &checks, asked)? {
            return Ok(passed);
        }
        let run = self.kept_by.as_ref().map(|kept_by| kept_by.run);
        let began = (self.clock)();
        let mut env = self.env.clone();
        if asked.check == StackGate::Full && asked.passed_quickly {
            env.insert(String::from(QUICK_CHECK_PASSED_ON), asked.files.to_owned());
        }
        let ran = self.ran(&Started {
            check,
            waits_for_room: SignedDuration::MAX,
            dir: asked.tree,
            env,
            tag: match asked.check {
                StackGate::NamedTests => lane::stack_named_tests_job_tag(run, asked.commit, began),
                StackGate::Quick | StackGate::Full => {
                    lane::stack_gate_job_tag(run, asked.commit, began)
                }
            },
            before_the_merge: true,
            before_each_try: &|| {
                (asked.free_a_low_disk_before_the_start)();
                (asked.say_it_is_still_checked)();
            },
            at_each_look: asked.say_it_is_still_checked,
        })?;
        match ran {
            Ok(job) => {
                let gated = self.judged(&job, check, asked.check)?;
                if let Gated::Failed { why, .. } = &gated
                    && asked.check != StackGate::NamedTests
                {
                    self.keeps_the_failure(asked, &job, &check.name, why)?;
                }
                Ok(gated)
            }
            Err(signal) => Ok(interrupted(signal)),
        }
    }

    pub fn settle(&mut self, asked: &ToSettle<'_>) -> anyhow::Result<Settling> {
        let interrupted = |signal| Settling::Interrupted {
            why: interrupted_by(signal),
        };
        if self.told_to_stop_within(SignedDuration::ZERO)?
            && let Some(signal) = self.ended
        {
            return Ok(interrupted(signal));
        }
        let began = (self.clock)().as_millisecond();
        let (check, tag_ends_with) = if asked.was_all_solved_before() {
            let check = self.reused_check.context("the stack lander asked for a check of a conflict it solved before, and its factory names none")?;
            (check, ":solved-before")
        } else {
            (self.check, "")
        };
        let ran = self.ran(&Started {
            check,
            waits_for_room: CONFLICTS_WAIT_FOR_THE_COMMAND,
            dir: asked.tree,
            env: self.env.clone(),
            tag: format!("{CONFLICT_TAG}{}:{began}{tag_ends_with}", asked.head),
            before_the_merge: false,
            before_each_try: asked.free_a_low_disk_before_the_start,
            at_each_look: &|| {},
        });
        let job = match ran {
            Ok(Ok(job)) => job,
            Ok(Err(signal)) => return Ok(interrupted(signal)),
            Err(error) => match error.downcast_ref() {
                Some(no_room @ jobs::Error::NoRoom(_)) => {
                    let why = format!(
                        "the machine had no room for it for {CONFLICTS_WAIT_FOR_THE_COMMAND:#}: {no_room}"
                    );
                    return Ok(Settling::CouldNotRun { why });
                }
                _ => return Err(error),
            },
        };
        let Some(ending) = &job.ending else {
            let why = format!("job {} ended with no ending recorded", job.id);
            return Ok(Settling::CouldNotRun { why });
        };
        let timed_out = jobs::stopped_past_limit(self.store.sql()?, job.id)?.is_some();
        let judged =
            matches!(ending.ended, Ended::Exited { code } if code == i32::from(NOT_SETTLED_EXIT));
        let why = || -> anyhow::Result<String> {
            let output = lane::output_tail(&job.spec.output)?;
            let ended = match timed_out {
                true => format!("stopped at its limit of {:#}", check.time_limit),
                false => ending.ended.to_string(),
            };
            Ok(format!("{}: {ended}\n{output}", check.name))
        };
        Ok(match ending.ended {
            Ended::Exited { code: 0 } => Settling::BothSidesKept,
            _ if judged || timed_out => Settling::NotSettled { why: why()? },
            _ => Settling::CouldNotRun { why: why()? },
        })
    }

    pub fn settles_the_next(&mut self, settler: &mut ConflictSettler) -> anyhow::Result<Turn> {
        if self.round_failed {
            self.stop_every_job_of(CONFLICT_TAG, LEFT_BY_A_FAILED_ROUND)
                .inspect_err(|_| settler.look_failed())?;
        }
        self.round_failed = true;
        let turn = settler.turn(&mut |asked| self.settle(asked))?;
        self.round_failed = false;
        Ok(turn)
    }

    fn ran(&mut self, asked: &Started<'_>) -> anyhow::Result<Result<Job, i32>> {
        let check = asked.check;
        std::fs::create_dir_all(&self.output_dir)
            .with_context(|| format!("cannot create {}", self.output_dir.display()))?;
        let clock = self.clock;
        let began = clock();
        let request = Request {
            merge_check: asked.before_the_merge,
            sandbox: None,
            command: check.command.clone(),
            dir: asked.dir.to_path_buf(),
            env: asked.env.clone(),
            output_dir: self.output_dir.clone(),
            memory_max: check.memory_max,
            memory_needed: check.memory_needed,
            slots: check.slots.clone(),
            stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
            time_limit: Some(check.time_limit),
            tag: Some(asked.tag.clone()),
        };
        let asking = Asking {
            patience: asked.waits_for_room,
            poll: self.room_poll,
            ended_by: self.ended_by,
            before_each_try: asked.before_each_try,
        };
        let started = start_when_room(&mut self.jobs(), &request, &asking, began, clock)?;
        let mut job = match started {
            Ok(job) => job,
            Err(signal) => {
                self.ended = Some(signal);
                return Ok(Err(signal));
            }
        };
        while !job.state.is_final() {
            if self.told_to_stop_within(self.poll)?
                && let Some(signal) = self.ended
            {
                self.stopped(&job, &interrupted_by(signal))?;
                return Ok(Err(signal));
            }
            (asked.at_each_look)();
            job = self.jobs().observe(job.id, clock())?;
        }
        Ok(Ok(job))
    }

    pub fn round(&mut self, lander: &mut StackLander) -> anyhow::Result<StackRound> {
        if self.round_failed {
            self.stop_every_gate(LEFT_BY_A_FAILED_ROUND)?;
        }
        self.round_failed = true;
        let look = tracker::Runs::new(self.store).begin_look((self.clock)())?;
        let jobs = std::cell::RefCell::new(&mut *self);
        let round = lander.round_in_company(
            &mut |asked: &ToGate<'_>| jobs.borrow_mut().gate(asked),
            &mut |alone: &LoneChange<'_>| jobs.borrow_mut().company_may_come(alone),
        );
        self.says_it_looked();
        let round = round?;
        self.round_failed = false;
        if let Some(still_to_land) = lander.still_to_land() {
            self.only_these_wait(still_to_land)?;
            if round.no_verdict.is_none()
                && still_to_land.is_empty()
                && let Some(kept_by) = &self.kept_by
                && tracker::Runs::new(self.store).get(kept_by.run)?.until_empty
            {
                tracker::Runs::new(self.store).found_nothing_to_do(
                    kept_by.run,
                    tracker::STACK_LANDER_SEAT,
                    &look,
                )?;
            }
        }
        Ok(round)
    }

    fn company_may_come(&mut self, alone: &LoneChange<'_>) -> anyhow::Result<bool> {
        let now = (self.clock)();
        let runs = Runs::new(self.store);
        let run = match &self.kept_by {
            Some(kept_by) => Some(runs.get(kept_by.run)?),
            None => runs.open_run()?,
        };
        if run.is_some_and(|run| drains(&run, self.store.state_dir(), now)) {
            return Ok(false);
        }
        let checks = StackChecks {
            full: self.check,
            same_as_full: self.same_check,
            quick: self.quick_check,
        };
        Ok(lane::company_may_come(self.store, alone, now)?
            && !lane::branch_is_broken(self.store, self.os, &checks, alone)?
            && lane::passed_before(self.store, self.os, &checks, &alone.gate)?.is_none())
    }

    fn judged(&self, job: &Job, check: &RunCheck, asked: StackGate) -> anyhow::Result<Gated> {
        let Some(ending) = &job.ending else {
            return Ok(Gated::NoVerdict {
                why: format!("job {} ended with no ending recorded", job.id),
            });
        };
        let timed_out = jobs::stopped_past_limit(self.store.sql()?, job.id)?.is_some();
        let ended_by_itself_or_its_limit =
            timed_out || matches!(ending.ended, Ended::Exited { .. });
        let full_disk = ended_by_itself_or_its_limit && ending.full_disk.is_some();
        let judged = lane::verdict_of(ending, timed_out, check.time_limit);
        let (judged, _) = check.judged_by_tests_ran(judged, &job.spec.output)?;
        Ok(match judged {
            Judged::Pass => Gated::Passed { job: job.id },
            Judged::Fail { why, .. } => Gated::Failed {
                why: format!("{}: {why}", check.name),
                output: lane::output_of_a_failure(&job.spec.output)?,
                failed_tests: match self.named_tests {
                    Some(named) if asked == StackGate::Full && !timed_out => {
                        tests_named_in(&job.spec.output, &named.failed)?
                    }
                    _ => Vec::new(),
                },
            },
            Judged::NoVerdict { why } if full_disk => Gated::DiskFull { why },
            Judged::NoVerdict { why } => Gated::NoVerdict { why },
        })
    }
}

fn drains(run: &Run, state_dir: &Path, now: Timestamp) -> bool {
    let moves = || {
        let zone = jiff::tz::TimeZone::system();
        lane::claim_holds(state_dir, Some(run), now, &zone)
            .by_up
            .is_some()
    };
    run.ended_at.is_some()
        || run.past_until(now)
        || run.finish.is_some()
        || run.out_of_work_at.is_some()
        || moves()
}

fn stop_every_job_of(
    jobs: &mut Jobs<'_>,
    tag: &str,
    why: &str,
    poll: SignedDuration,
    clock: &dyn Fn() -> Timestamp,
) -> anyhow::Result<()> {
    for job in jobs.tagged_from(tag)? {
        stop_the_job(jobs, &job, why, poll, clock)?;
    }
    Ok(())
}

fn stop_the_job(
    jobs: &mut Jobs<'_>,
    job: &Job,
    why: &str,
    poll: SignedDuration,
    clock: &dyn Fn() -> Timestamp,
) -> anyhow::Result<()> {
    let mut now = job.clone();
    while !now.state.is_final() {
        now = if now.state == machines::job::State::Stopping {
            std::thread::sleep(poll.unsigned_abs());
            jobs.observe(job.id, clock())?
        } else {
            jobs.stop(job.id, STACK_LANDER_ACTOR, why, clock())?.job
        };
    }
    Ok(())
}

fn tests_named_in(output: &Path, failed: &FailureNames) -> anyhow::Result<Vec<String>> {
    let read = std::fs::File::open(output)
        .and_then(|output| failed.named_in(std::io::BufReader::new(output)));
    match read {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        read => read.with_context(|| format!("cannot read {}", output.display())),
    }
}

fn heads_of(asked: &ToGate<'_>) -> BTreeMap<u64, String> {
    let mut heads = asked.still_to_land.clone();
    heads.retain(|number, _| asked.pull_requests.contains(number));
    heads
}

pub fn ended_between_gates(why: &str) -> ExitCode {
    tracing::info!(name: "stack_lander.let_go", why, "stack_lander.let_go");
    ExitCode::from(os::LOOK_AGAIN_EXIT)
}

pub fn land(
    lander: &mut StackLander,
    gate: &mut GateJobs<'_>,
    args: &StackLanderArgs,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let ended = land_until_told(lander, gate, args, out);
    if !args.once {
        lander.ends();
        if let Err(error) = gate.forgets_failures_unless_started_again() {
            tracing::warn!(name: "stack_lander.failures_not_forgotten", error = %format!("{error:#}"), "stack_lander.failures_not_forgotten");
        }
    }
    ended
}

fn land_until_told(
    lander: &mut StackLander,
    gate: &mut GateJobs<'_>,
    args: &StackLanderArgs,
    out: Output,
) -> anyhow::Result<ExitCode> {
    gate.stop_every_gate(LEFT_BY_AN_EARLIER_LANDER)?;
    let mut said = StackRound::default();
    loop {
        if !args.once {
            lander.say_it_runs(args.idle);
        }
        let round = gate.round(lander);
        let until = round.as_ref().ok().and_then(|_| lander.waits_until());
        let mut waits_until = None;
        let mut waits_for_settling = false;
        let again = match round {
            Ok(round) => {
                if !round.did_nothing() && round != said {
                    out.show(&round)?;
                }
                let again = round.look_again_now();
                let alone = round.waits_for_company.as_ref().map(|alone| alone.until);
                let settling = round.waits_for_settling.as_ref();
                waits_for_settling = settling.is_some();
                waits_until = settling.map(|settling| settling.until).or(alone);
                said = round;
                again
            }
            Err(error) if args.once => return Err(error),
            Err(error) => {
                tracing::warn!(name: "stack_lander.round_failed", error = %format!("{error:#}"), "stack_lander.round_failed");
                false
            }
        };
        let mut wait = if again {
            SignedDuration::ZERO
        } else {
            waits_until.map_or(args.idle, |until| {
                let left = until.duration_since((gate.clock)());
                args.idle.min(left).max(SignedDuration::ZERO)
            })
        };
        if let Some(signal) = gate.ended {
            return Ok(ended_by_signal(signal));
        }
        if let Some(why) = gate.let_go()? {
            return Ok(ended_between_gates(why));
        }
        if args.once {
            return Ok(ExitCode::SUCCESS);
        }
        loop {
            if let Some(ended) = gate.told_to_end_within(wait, &|| {
                !waits_for_settling || lander.still_waits_for_a_settling()
            })? {
                return Ok(ended);
            }
            let left = until.map(|until| until.duration_since((gate.clock)()));
            let Some(left) = left.filter(|left| left.is_positive()) else {
                break;
            };
            if let Some(why) = gate.let_go()? {
                return Ok(ended_between_gates(why));
            }
            lander.say_it_runs(args.idle);
            wait = args.idle.min(left);
        }
    }
}

pub fn waits_in_words(alone: &lane::WaitsForCompany) -> String {
    format!(
        "#{} is finished and waits for company until {}, so that one full check covers it and the next: it has not stalled",
        alone.pull_request,
        crate::up::local_time(alone.until)
    )
}

pub fn waits_for_settling_in_words(settling: &lane::WaitsForSettling) -> String {
    format!(
        "the next stack waits until {} at most for the conflict of #{} to be settled, so that it goes first in that stack: landing has not stalled",
        crate::up::local_time(settling.until),
        settling.pull_request
    )
}

fn named(pull_requests: &[u64]) -> String {
    pull_requests
        .iter()
        .map(|number| format!("#{number}"))
        .collect::<Vec<_>>()
        .join(", ")
}

impl Render for lane::HandedOver {
    fn human(&self) -> String {
        let onto = &self.onto;
        let mut said = format!(
            "#{} waits for the stack lander at {}. It lands on {onto} once a check of it with the others passes: do not merge it yourself. A new push does not land until it is handed over again. If it conflicts or fails the check, a comment on it says why.",
            self.pull_request, self.head
        );
        match &self.stack_lander {
            StackLanderSeen::Runs => {}
            StackLanderSeen::Nowhere => said.push_str(&format!(
                "\nNo stack lander runs for {onto} on any machine, so it lands only once one starts: run up --stack-lander on one machine. If one runs from a wf build older than this command, move it to this one."
            )),
            StackLanderSeen::CannotTell { why } => said.push_str(&format!(
                "\nWhether a stack lander runs for {onto} could not be read: {why}"
            )),
        }
        said
    }
}

impl Render for lane::NotedForRepair {
    fn human(&self) -> String {
        let number = self.pull_request;
        let when = match self.repair {
            lane::RepairDue::Already => {
                "Its head already needs a repair: a session that starts from now on gets the note"
            }
            lane::RepairDue::SentBackNow => "It is sent back now, and its repair gets the note",
            lane::RepairDue::OnceItIsSentBack => {
                "Nothing has failed on its head, so the note waits for its next repair. To send it back now, say it with --send-back"
            }
        };
        let times = match self.sent_back_before {
            0 => String::from("never sent back"),
            1 => String::from("sent back once"),
            times => format!("sent back {times} times"),
        };
        format!(
            "Noted on #{number}: {}\n{when}.\nBefore this head it was {times}.",
            self.comment
        )
    }
}

impl Render for StackRound {
    fn human(&self) -> String {
        let mut said: Vec<String> = self
            .landed
            .iter()
            .map(|landed| {
                format!(
                    "landed {} at {}",
                    named(&landed.pull_requests),
                    landed.commit
                )
            })
            .collect();
        if !self.sent_back.is_empty() {
            said.push(format!(
                "sent back {}, with the reason in a comment on each",
                named(&self.sent_back)
            ));
        }
        if !self.fail_with_the_branch.is_empty() {
            said.push(format!(
                "the branch fails the gate by itself, so {} were not sent back: the next round gates the branch again, and once more each of these that failed only once. If the branch is really broken, finish a pull request that mends it. One that failed twice is gated again only when it or the branch changes, or when this is started again",
                named(&self.fail_with_the_branch)
            ));
        }
        for (number, why) in &self.without_a_verdict {
            said.push(format!(
                "set #{number} apart, which got no verdict from the gate alone ({why}): it is tried again when its head changes, or once nothing else is finished and the branch has moved"
            ));
        }
        for (number, files) in &self.conflicts {
            said.push(format!(
                "left out #{number}, which conflicts in {}",
                files.join(", ")
            ));
        }
        for (number, why) in &self.not_written_again {
            said.push(format!("left out #{number}: {why}"));
        }
        if self.started_over {
            said.push(String::from(
                "the branch moved or a stacked pull request was withdrawn while the gate ran, so it starts over",
            ));
        }
        said.extend(self.waits_for_company.as_ref().map(waits_in_words));
        let settling = self.waits_for_settling.as_ref();
        said.extend(settling.map(waits_for_settling_in_words));
        if let Some(why) = &self.no_verdict {
            said.push(format!("the gate gave no verdict: {why}"));
        }
        said.join("\n")
    }
}

#[cfg(test)]
mod tests;

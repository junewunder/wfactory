use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, RecvTimeoutError};

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use jobs::{Job, Jobs, Policy, Request};
use lane::{
    Gated, Judged, LEFT_BY_A_FAILED_ROUND, LEFT_BY_AN_EARLIER_LANDER, NameGuard, RunCheck,
    STACK_GATE_TAG, StackChecks, StackGate, StackLander, StackLanderSeen, StackRound, ToGate,
};
use machines::Machine;
use os::Os;
use store::Store;
use tracker::{RunEnvironment, RunId, Runs, STACK_LANDER_ACTOR};

use crate::cli::StackLanderArgs;
use crate::job::{Asking, ended_by_signal, interrupted_by, start_when_room};
use crate::output::{Output, Render};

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
        } else if !run.on_build(&self.build) {
            Some("its run moved to another wf build, which starts it again")
        } else if self.started_before(run.environment.as_ref()) {
            Some("its run passes on another environment, and starts it again with that")
        } else {
            None
        })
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

impl GateJobs<'_> {
    fn jobs(&mut self) -> Jobs<'_> {
        Jobs::new(self.store, self.os).with_policy(self.policy.clone())
    }

    fn told_to_stop_within(&mut self, wait: SignedDuration) -> anyhow::Result<bool> {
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
        let clock = self.clock;
        let mut now = job.clone();
        while !now.state.is_final() {
            now = if now.state == machines::job::State::Stopping {
                std::thread::sleep(self.poll.unsigned_abs());
                self.jobs().observe(job.id, clock())?
            } else {
                self.jobs()
                    .stop(job.id, STACK_LANDER_ACTOR, why, clock())?
                    .job
            };
        }
        Ok(())
    }

    pub fn stop_every_gate(&mut self, why: &str) -> anyhow::Result<()> {
        for job in self.jobs().tagged_from(STACK_GATE_TAG)? {
            self.stopped(&job, why)?;
        }
        Ok(())
    }

    fn let_go(&mut self) -> anyhow::Result<Option<&'static str>> {
        match &self.kept_by {
            Some(kept_by) => kept_by.lets_go(self.store),
            None => Ok(None),
        }
    }

    pub fn gate(&mut self, asked: &ToGate<'_>) -> anyhow::Result<Gated> {
        let check = match asked.check {
            StackGate::Full => self.check,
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
        std::fs::create_dir_all(&self.output_dir)
            .with_context(|| format!("cannot create {}", self.output_dir.display()))?;
        let clock = self.clock;
        let began = clock();
        let run = self.kept_by.as_ref().map(|kept_by| kept_by.run);
        let request = Request {
            merge_check: true,
            sandbox: None,
            command: check.command.clone(),
            dir: asked.tree.to_path_buf(),
            env: self.env.clone(),
            output_dir: self.output_dir.clone(),
            memory_max: check.memory_max,
            memory_needed: check.memory_needed,
            slots: check.slots.clone(),
            stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
            time_limit: Some(check.time_limit),
            tag: Some(lane::stack_gate_job_tag(run, asked.commit, began)),
        };
        let asking = Asking {
            patience: SignedDuration::MAX,
            poll: self.room_poll,
            ended_by: self.ended_by,
            before_each_try: &|| {
                (asked.free_a_low_disk_before_the_start)();
                (asked.say_it_is_still_checked)();
            },
        };
        let started = start_when_room(&mut self.jobs(), &request, &asking, began, clock)?;
        let mut job = match started {
            Ok(job) => job,
            Err(signal) => {
                self.ended = Some(signal);
                return Ok(interrupted(signal));
            }
        };
        while !job.state.is_final() {
            if self.told_to_stop_within(self.poll)?
                && let Some(signal) = self.ended
            {
                self.stopped(&job, &interrupted_by(signal))?;
                return Ok(interrupted(signal));
            }
            (asked.say_it_is_still_checked)();
            job = self.jobs().observe(job.id, clock())?;
        }
        self.judged(&job, check)
    }

    pub fn round(&mut self, lander: &mut StackLander) -> anyhow::Result<StackRound> {
        if self.round_failed {
            self.stop_every_gate(LEFT_BY_A_FAILED_ROUND)?;
        }
        self.round_failed = true;
        let round = lander.round(&mut |asked: &ToGate<'_>| self.gate(asked))?;
        self.round_failed = false;
        Ok(round)
    }

    fn judged(&self, job: &Job, check: &RunCheck) -> anyhow::Result<Gated> {
        let Some(ending) = &job.ending else {
            return Ok(Gated::NoVerdict {
                why: format!("job {} ended with no ending recorded", job.id),
            });
        };
        let timed_out = jobs::stopped_past_limit(self.store.sql()?, job.id)?.is_some();
        Ok(
            match lane::verdict_of(&ending.ended, timed_out, check.time_limit) {
                Judged::Pass => Gated::Passed { job: job.id },
                Judged::Fail { why, .. } => Gated::Failed {
                    why: format!("{}: {why}", check.name),
                    output: lane::output_tail(&job.spec.output)?,
                },
                Judged::NoVerdict { why } => Gated::NoVerdict { why },
            },
        )
    }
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
        let again = match round {
            Ok(round) => {
                if !round.did_nothing() && round != said {
                    out.show(&round)?;
                }
                let again = round.look_again_now();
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
            args.idle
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
            if gate.told_to_stop_within(wait)?
                && let Some(signal) = gate.ended
            {
                return Ok(ended_by_signal(signal));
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
                "the branch or a stacked pull request moved while the gate ran, so it starts over",
            ));
        }
        if let Some(why) = &self.no_verdict {
            said.push(format!("the gate gave no verdict: {why}"));
        }
        said.join("\n")
    }
}

#[cfg(test)]
mod tests;

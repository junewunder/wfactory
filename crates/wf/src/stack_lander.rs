use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, RecvTimeoutError};

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use jobs::{Job, Jobs, Policy, Request};
use lane::{Gated, Judged, RunCheck, StackLander, StackRound, ToGate};
use machines::Machine;
use os::Os;
use store::Store;

use crate::cli::StackLanderArgs;
use crate::job::{Asking, ended_by_signal, interrupted_by, start_when_room};
use crate::output::{Output, Render};

pub const NOT_SET_UP: &str = "this factory lands no stacks: add .stack_lander(gate, status) with the check that gates a stack and the commit status that says a pull request's head passed it, and give its pull requests Merges::StackLander";
pub const GATE_TAG: &str = "stack-lander:";
pub const LEFT_BY_AN_EARLIER_LANDER: &str = "the stack lander that started it is gone";
const ACTOR: &str = "stack-lander";

pub struct GateJobs<'a> {
    pub store: &'a mut Store,
    pub os: &'a dyn Os,
    pub policy: Policy,
    pub check: &'a RunCheck,
    pub env: BTreeMap<String, String>,
    pub output_dir: PathBuf,
    pub poll: SignedDuration,
    pub room_poll: SignedDuration,
    pub clock: &'a dyn Fn() -> Timestamp,
    pub ended_by: &'a Receiver<i32>,
    pub ended: Option<i32>,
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
                self.jobs().stop(job.id, ACTOR, why, clock())?
            };
        }
        Ok(())
    }

    pub fn stop_what_an_earlier_lander_left(&mut self) -> anyhow::Result<()> {
        for job in self.jobs().tagged_from(GATE_TAG)? {
            self.stopped(&job, LEFT_BY_AN_EARLIER_LANDER)?;
        }
        Ok(())
    }

    pub fn gate(&mut self, asked: &ToGate<'_>) -> anyhow::Result<Gated> {
        let interrupted = |signal| Gated::Stopped {
            why: interrupted_by(signal),
        };
        if self.told_to_stop_within(SignedDuration::ZERO)?
            && let Some(signal) = self.ended
        {
            return Ok(interrupted(signal));
        }
        std::fs::create_dir_all(&self.output_dir)
            .with_context(|| format!("cannot create {}", self.output_dir.display()))?;
        let clock = self.clock;
        let began = clock();
        let request = Request {
            sandbox: None,
            command: self.check.command.clone(),
            dir: asked.tree.to_path_buf(),
            env: self.env.clone(),
            output_dir: self.output_dir.clone(),
            memory_max: self.check.memory_max,
            memory_needed: self.check.memory_needed,
            slots: self.check.slots.clone(),
            stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
            time_limit: Some(self.check.time_limit),
            tag: Some(format!(
                "{GATE_TAG}{}:{}",
                asked.commit,
                began.as_millisecond()
            )),
        };
        let asking = Asking {
            patience: SignedDuration::MAX,
            poll: self.room_poll,
            ended_by: self.ended_by,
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
            job = self.jobs().observe(job.id, clock())?;
        }
        self.judged(&job)
    }

    fn judged(&self, job: &Job) -> anyhow::Result<Gated> {
        let Some(ending) = &job.ending else {
            return Ok(Gated::NoVerdict {
                why: format!("job {} ended with no ending recorded", job.id),
            });
        };
        let timed_out = jobs::stopped_past_limit(self.store.sql()?, job.id)?.is_some();
        Ok(
            match lane::verdict_of(&ending.ended, timed_out, self.check.time_limit) {
                Judged::Pass => Gated::Passed,
                Judged::Fail { why, .. } => Gated::Failed {
                    why: format!("{}: {why}", self.check.name),
                    output: lane::output_tail(&job.spec.output)?,
                },
                Judged::NoVerdict { why } => Gated::NoVerdict { why },
            },
        )
    }
}

pub fn land(
    lander: &mut StackLander,
    gate: &mut GateJobs<'_>,
    args: &StackLanderArgs,
    out: Output,
) -> anyhow::Result<ExitCode> {
    gate.stop_what_an_earlier_lander_left()?;
    let mut said = StackRound::default();
    loop {
        let round = lander.round(&mut |asked: &ToGate<'_>| gate.gate(asked));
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
        let wait = if again {
            SignedDuration::ZERO
        } else {
            args.idle
        };
        if let Some(signal) = gate.ended {
            return Ok(ended_by_signal(signal));
        }
        if args.once {
            return Ok(ExitCode::SUCCESS);
        }
        if gate.told_to_stop_within(wait)?
            && let Some(signal) = gate.ended
        {
            return Ok(ended_by_signal(signal));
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
                "sent back {}, which fail the gate alone",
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

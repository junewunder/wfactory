use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use lane::Clock;
use os::{FoundProgram, Os};
use tracker::{Acting, Run, Runs};

use super::run_changes::start_the_keeper;
use super::{Factory, SystemClock};
use crate::cli::{MergeHereArgs, StopMergingArgs};
use crate::commands::open_store;
use crate::hosts::is_this_machine;
use crate::merging::{Answer, Asked, FromWas, MergesHere, Merging};
use crate::output::Output;

pub(super) const ASKS_AGAIN_EVERY: SignedDuration = SignedDuration::from_secs(15);
pub(super) const STARTS_WITHIN: SignedDuration = SignedDuration::from_mins(2);
const LOOKS_HERE_EVERY: SignedDuration = SignedDuration::from_secs(1);

pub(super) struct Here<'a> {
    pub services: &'a dyn Os,
    pub jobs: &'a dyn Os,
    pub clock: &'a dyn Clock,
    pub root: &'a Path,
    pub state_dir: &'a Path,
    pub machine: &'a str,
}

pub(super) struct There<'a> {
    pub name: &'a str,
    pub off_for_good: bool,
    pub asks: &'a dyn Fn(Asked) -> anyhow::Result<Answer>,
}

impl There<'_> {
    fn ends(&self, clock: &dyn Clock, says: &dyn Fn(&str)) -> anyhow::Result<()> {
        let name = self.name;
        let mut said = None;
        loop {
            let waits = match (self.asks)(Asked::Look)? {
                Answer::Said(there) if there.keeps_one => anyhow::bail!(
                    "the run on {name} was told again to keep the stack lander, so it goes on merging there"
                ),
                Answer::Said(there) if !there.runs => return Ok(()),
                Answer::Said(there) => there.waited_for(name),
                Answer::NoAnswer { why } => format!(
                    "waiting for {name} to answer again, which was told to stop merging and may still run a gate: {why}"
                ),
            };
            if said.as_ref() != Some(&waits) {
                says(&waits);
                said = Some(waits);
            }
            clock.sleep(ASKS_AGAIN_EVERY);
        }
    }
}

impl Factory {
    pub(super) fn merge_here(
        &self,
        args: &MergeHereArgs,
        acting: &Acting,
        state_dir: &Path,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let machine = os::machine_name();
        let name = args.from.as_str();
        if is_this_machine(name, &machine) {
            anyhow::bail!(
                "{name} is this machine: --from names the one that merges now, and this command runs on the one that shall merge"
            );
        }
        let root = crate::logging::main_checkout()
            .context("merge-here reads the factory's git remote, so run it inside its checkout")?;
        let asks = |asked: Asked| {
            let words = asked.words(acting, &machine);
            Answer::of(name, crate::on_machine::hear(&self.name, name, &words)?)
        };
        let merges = self.takes_over_merging(
            &Here {
                services: &crate::up::systemd(),
                jobs: &*jobs::job_runner()?,
                clock: &SystemClock,
                root: &root,
                state_dir: &std::path::absolute(state_dir)?,
                machine: &machine,
            },
            &There {
                name,
                off_for_good: args.off_for_good,
                asks: &asks,
            },
            acting,
            &crate::output::step,
        )?;
        out.show(&merges)?;
        Ok(ExitCode::SUCCESS)
    }

    pub(super) fn stop_merging(
        &self,
        os: &dyn Os,
        args: &StopMergingArgs,
        acting: &Acting,
        state_dir: &Path,
        now: Timestamp,
    ) -> anyhow::Result<Merging> {
        let mut store = open_store(state_dir, now)?;
        let mut runs = Runs::new(&mut store).acting(acting);
        if !args.dry_run && runs.open_run()?.is_some() {
            runs.keep_stack_lander(false, now)?;
        }
        Merging::read(&mut store, os, &self.branch, now)
    }

    pub(super) fn takes_over_merging(
        &self,
        here: &Here<'_>,
        there: &There<'_>,
        acting: &Acting,
        says: &dyn Fn(&str),
    ) -> anyhow::Result<MergesHere> {
        let name = there.name;
        self.refuse_if_it_cannot_merge(here)
            .with_context(|| format!("nothing changed, and {name} goes on as it was"))?;
        let from_was = match (there.asks)(Asked::Look).context("nothing changed")? {
            Answer::NoAnswer { why } if there.off_for_good => {
                says(&format!(
                    "{name} did not answer, and is taken to be off for good: {why}"
                ));
                FromWas::Off
            }
            Answer::NoAnswer { why } => anyhow::bail!(
                "nothing changed: {name} did not answer, so it may still merge: {why}. Try again once it is on and on the network. If it is off for good, say so with --off-for-good"
            ),
            Answer::Said(state) if state.is_here() => {
                self.stops_there(&state, there, here.clock, says)
                    .with_context(|| format!("{name} may merge no more, and nothing merges here yet: run merge-here again, and it goes on from there"))?;
                FromWas::Ended
            }
            Answer::Said(_) => {
                self.refuse_while_another_merges(here, name)?;
                FromWas::Idle
            }
        };
        let run = self
            .starts_merging(here, acting)
            .with_context(|| format!("{name} merges no more, and nothing merges here yet"))?;
        Ok(MergesHere {
            machine: here.machine.to_owned(),
            run: run.id.0,
            from: name.to_owned(),
            from_was,
        })
    }

    fn stops_there(
        &self,
        state: &Merging,
        there: &There<'_>,
        clock: &dyn Clock,
        says: &dyn Fn(&str),
    ) -> anyhow::Result<()> {
        if state.keeps_one
            && let Answer::NoAnswer { why } = (there.asks)(Asked::Stop)?
        {
            anyhow::bail!(
                "{} stopped answering as it was told to stop merging: {why}",
                there.name
            );
        }
        there.ends(clock, says)
    }

    fn merging_here(&self, here: &Here<'_>) -> anyhow::Result<Merging> {
        let now = here.clock.now();
        let mut store = open_store(here.state_dir, now)?;
        Merging::read(&mut store, here.jobs, &self.branch, now)
    }

    fn refuse_while_another_merges(&self, here: &Here<'_>, name: &str) -> anyhow::Result<()> {
        if self.merging_here(here)?.is_here() {
            return Ok(());
        }
        let repo = self.repo(here.root.to_path_buf());
        let another = lane::stack_lander_runs(&repo, here.clock.now())
            .context("nothing changed: the remote did not say whether a stack lander runs")?;
        anyhow::ensure!(
            !another,
            "nothing changed: no stack lander runs on {name}, but one said on {} that it runs for {}. Name the machine whose status shows it with --from. If it was killed, that word lapses within {:#}",
            repo.remote,
            repo.branch,
            lane::BEING_CHECKED_FOR.saturating_add(lane::SAID_AGAIN_EVERY)
        );
        Ok(())
    }

    fn open_run_that_can_merge(&self, here: &Here<'_>) -> anyhow::Result<Run> {
        let now = here.clock.now();
        let mut store = open_store(here.state_dir, now)?;
        let run = Runs::new(&mut store)
            .open_run()?
            .ok_or(tracker::Error::NoOpenRun)?;
        anyhow::ensure!(
            !run.past_until(now),
            "run {} is stopping and starts no stack lander any more: start or go on with a run by up first",
            run.id
        );
        Ok(run)
    }

    fn refuse_if_it_cannot_merge(&self, here: &Here<'_>) -> anyhow::Result<()> {
        let Some((gate, _)) = &self.stack_lander else {
            anyhow::bail!(crate::stack_lander::NOT_SET_UP);
        };
        if let Some(refused) = crate::up::no_manager_for(
            here.services,
            "merge-here",
            "changed nothing",
            "start the stack lander",
        ) {
            anyhow::bail!(refused);
        }
        let run = self.open_run_that_can_merge(here)?;
        let store = open_store(here.state_dir, here.clock.now())?;
        let keeper = crate::up::keeper_name(&store)?;
        let env = here.services.service_env(&keeper)?.with_context(|| {
            format!(
                "run {} has no keeper service {keeper} that could start a stack lander: up installs it again",
                run.id
            )
        })?;
        let path = env.get("PATH").map(String::as_str);
        let gh = self.gh.program.to_string_lossy();
        let of_the_gate = [Some(gate), self.stack_lander_quick_check.as_ref()]
            .into_iter()
            .flatten()
            .filter_map(|check| check.command.first())
            .map(String::as_str)
            .filter(|program| !program.contains('/'));
        for program in of_the_gate.chain([&*gh]) {
            let found = here.services.find_program(here.root, program, path);
            anyhow::ensure!(
                matches!(found, FoundProgram::Runnable),
                "the stack lander starts {program}, and run {} finds none it can run on its PATH ({})",
                run.id,
                path.unwrap_or("<unset>")
            );
        }
        let signed_out = self
            .host_the_run_is_not_signed_in_to(here.services, here.root, env)
            .context("gh could not be asked whether it holds a sign-in")?;
        if let Some(host) = signed_out {
            anyhow::bail!(
                "gh holds no sign-in for {host} that run {} can use: run gh auth login --hostname {host} on this machine",
                run.id
            );
        }
        Ok(())
    }

    fn starts_merging(&self, here: &Here<'_>, acting: &Acting) -> anyhow::Result<Run> {
        self.open_run_that_can_merge(here)?;
        let now = here.clock.now();
        let mut store = open_store(here.state_dir, now)?;
        let run = Runs::new(&mut store)
            .acting(acting)
            .keep_stack_lander(true, now)?;
        start_the_keeper(here.services, &store)?;
        let watch = lane::Stopwatch::start(here.clock);
        loop {
            let state = self.merging_here(here)?;
            if state.runs && !state.outside_the_run {
                return Ok(run);
            }
            anyhow::ensure!(
                watch.elapsed(here.clock) < STARTS_WITHIN,
                "run {} is to keep the stack lander now, but its keeper started none within {STARTS_WITHIN:#}: status says why",
                run.id
            );
            here.clock.sleep(LOOKS_HERE_EVERY);
        }
    }
}

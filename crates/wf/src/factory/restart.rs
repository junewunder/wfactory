use std::path::Path;
use std::process::ExitCode;

use jiff::SignedDuration;
use lane::{Clock, Member, Restarts, Returned, Stopwatch};
use os::Os;
use store::Store;
use tracker::{Acting, Run, Runs};

use super::run_changes::start_the_keeper;
use super::{Factory, SystemClock};
use crate::cli::RestartArgs;
use crate::commands::open_store;
use crate::output::Output;
use crate::up::{COMES_BACK_WITHIN, MemberRestarted, RestartedLine};

const LOOKS_EVERY: SignedDuration = SignedDuration::from_millis(500);

pub(super) struct Machine<'a> {
    pub services: &'a dyn Os,
    pub jobs: &'a dyn Os,
    pub clock: &'a dyn Clock,
}

fn named(store: &mut Store, run: &Run, name: &str) -> anyhow::Result<Option<Member>> {
    if let Some(member) = Member::named(store, name)? {
        return Ok(Some(member));
    }
    let of_a_goal = run.goal_lanes.iter().find(|goal| goal.name == name);
    let by_number = || tracker::lane_of_holder(&format!("{}{name}", tracker::LANE_HOLDER_PREFIX));
    Ok(by_number()
        .or(of_a_goal.map(|goal| goal.seat))
        .map(Member::Lane))
}

fn shown(run: &Run, member: &Member) -> String {
    match run.goal_lane(member.seat()) {
        Some(goal) => format!("{} ({member})", goal.name),
        None => member.to_string(),
    }
}

fn refuse_a_run_on_another_build(run: &Run, state_dir: &Path) -> anyhow::Result<()> {
    let build = os::Build::running()?;
    let Some(on) = run.build.as_ref().filter(|on| on.build != build) else {
        return Ok(());
    };
    let own = crate::run_image::kept(state_dir, &on.build).map_or_else(
        |gone| format!("{gone:#}"),
        |copy| format!("run {} restart, the copy the run keeps", copy.display()),
    );
    anyhow::bail!(
        "nothing is restarted: run {} is on wf build {} and this is {build}, and a keeper or lane of a build from before this command cannot read a restart. For the run's own build, {own}. If that one has no restart, up from here moves the run to this build, which starts every lane again",
        run.id,
        on.build
    )
}

impl Factory {
    pub(super) fn restart(
        &self,
        args: &RestartArgs,
        acting: &Acting,
        state_dir: &Path,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let machine = Machine {
            services: &crate::up::systemd(),
            jobs: &*jobs::job_runner()?,
            clock: &SystemClock,
        };
        let line = self.restarts(&machine, args, acting, state_dir)?;
        out.show(&line)?;
        Ok(line.exit_code())
    }

    pub(super) fn restarts(
        &self,
        machine: &Machine<'_>,
        args: &RestartArgs,
        acting: &Acting,
        state_dir: &Path,
    ) -> anyhow::Result<RestartedLine> {
        let now = machine.clock.now();
        let mut store = open_store(state_dir, now)?;
        let run = Runs::new(&mut store)
            .open_run()?
            .ok_or(tracker::Error::NoOpenRun)?;
        refuse_a_run_on_another_build(&run, state_dir)?;
        let there = lane::members_to_restart(
            &mut store,
            machine.jobs,
            self.scoped.as_ref(),
            &run,
            machine.clock,
        )?;
        let mut members = Vec::new();
        for name in &args.names {
            let found = named(&mut store, &run, name)?.filter(|member| there.contains(member));
            let Some(member) = found else {
                let names: Vec<String> = there.iter().map(|member| shown(&run, member)).collect();
                anyhow::bail!(
                    "nothing is restarted: run {} has no {name} to start again. It has {}",
                    run.id,
                    if names.is_empty() {
                        String::from("no lane or lander left, as it is stopping")
                    } else {
                        names.join(", ")
                    }
                );
            };
            if !members.contains(&member) {
                members.push(member);
            }
        }
        let watch = Stopwatch::start(machine.clock);
        let asked = Restarts::ask(&mut store, machine.jobs, &run, members, acting, now)?;
        start_the_keeper(machine.services, &store)?;
        loop {
            let returned = asked.look(&mut store, machine.jobs)?;
            let waits = returned
                .values()
                .any(|returned| matches!(returned, Returned::NotYet { .. }));
            if !waits || watch.elapsed(machine.clock) >= COMES_BACK_WITHIN {
                return Ok(RestartedLine {
                    run: run.id.0,
                    members: returned
                        .into_iter()
                        .map(|(member, returned)| {
                            MemberRestarted::of(shown(&run, &member), returned)
                        })
                        .collect(),
                });
            }
            machine.clock.sleep(LOOKS_EVERY);
        }
    }
}

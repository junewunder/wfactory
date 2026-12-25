use std::path::Path;

use anyhow::Context;
use clap::FromArgMatches;
use jiff::Timestamp;
use machines::Machine;
use machines::planned_command::State as Planned;
use machines::unit::Event as UnitEvent;
use os::Os;
use store::Store;
use tracker::{
    Acting, Grantable, NewGoalLane, PlannedCommand, PlannedCommands, Resolved, Run, Runs, Tracker,
    UnitId,
};

use super::Factory;
use crate::cli::{
    Command, FactoryCli, FactoryCommand, GoalLaneCommand, MachineCommand, SettingsCommand,
    TrackerCommand, UpArgs,
};
use crate::unit_name::{Repositories, UnitName};

pub(super) const UP_NEEDS_THE_MAIN_CHECKOUT: &str = "up keeps lanes working the main git checkout of the directory it runs in, even from one of its worktrees";

pub(super) struct AtItsTime<'a> {
    pub os: &'a dyn Os,
    pub state_dir: &'a Path,
    pub root: &'a Path,
    pub now: Timestamp,
    pub at: Timestamp,
    pub acting: &'a Acting,
}

enum RunThen {
    Open(Run),
    Over { run: Run, because: String },
    Starts(String),
    NoneYet,
}

struct Look<'a> {
    plan: &'a AtItsTime<'a>,
    store: Store,
    run: RunThen,
    assumed: Vec<String>,
}

impl Look<'_> {
    fn assume(&mut self, what: String) {
        self.assumed.push(what);
    }

    fn needs_an_open_run(&mut self) {
        let assumed = match &self.run {
            RunThen::Open(_) => return,
            RunThen::Over { run, because } => {
                format!("run {} is still open then, though {because}", run.id)
            }
            RunThen::Starts(starts) => {
                format!("a run is open then. None is open now, and {starts}")
            }
            RunThen::NoneYet => String::from("a run is open then. None is open now"),
        };
        self.assume(assumed);
    }

    fn refused_by_the_open_run(&mut self, refused: anyhow::Result<()>) -> anyhow::Result<()> {
        match (&self.run, refused) {
            (RunThen::Over { run, because }, Err(why)) => {
                let assumed = format!(
                    "run {} has ended by then, as {because}. While it is open this is refused: {why:#}",
                    run.id
                );
                self.assume(assumed);
                Ok(())
            }
            (_, refused) => refused,
        }
    }

    fn run_now(&self) -> Option<Run> {
        match &self.run {
            RunThen::Open(run) | RunThen::Over { run, .. } => Some(run.clone()),
            RunThen::Starts(_) | RunThen::NoneYet => None,
        }
    }
}

fn runs_at(command: &PlannedCommand) -> String {
    format!(
        "planned command {} ({}) at {}",
        command.id,
        lane::shell_join(&command.words),
        crate::up::local_time(command.at)
    )
}

impl Factory {
    pub(super) fn refused_or_assumed(
        &self,
        command: &FactoryCommand,
        plan: &AtItsTime<'_>,
    ) -> anyhow::Result<Vec<String>> {
        let (_dir, mut store) = state_to_look_at(plan)?;
        let run = self.run_then(&mut store, plan)?;
        let mut look = Look {
            plan,
            store,
            run,
            assumed: Vec::new(),
        };
        match command {
            FactoryCommand::Up(args) => self.up_then(args, &mut look)?,
            FactoryCommand::Down(_) | FactoryCommand::Hold(_) | FactoryCommand::GoOn { .. } => {
                look.needs_an_open_run();
            }
            FactoryCommand::Resize { run, from, to, .. } => {
                resize_then(tracker::RunId(*run), (*from, *to), &mut look)?;
            }
            FactoryCommand::GoalLane(command) => self.goal_lane_then(command, &mut look)?,
            FactoryCommand::Settings(command) => self.settings_then(command, &mut look)?,
            FactoryCommand::Wf(Command::Tracker(command)) => {
                self.tracker_then(command, &mut look)?;
            }
            FactoryCommand::Wf(Command::Machine(MachineCommand::Set { limit, value, .. })) => {
                limit.parse_value(value).map_err(anyhow::Error::msg)?;
            }
            _ => {}
        }
        Ok(look.assumed)
    }

    fn run_then(&self, store: &mut Store, plan: &AtItsTime<'_>) -> anyhow::Result<RunThen> {
        let mut before: Vec<PlannedCommand> = PlannedCommands::new(store)
            .all()?
            .into_iter()
            .filter(|command| command.state == Planned::Planned)
            .filter(|command| command.at > plan.now && command.at <= plan.at)
            .collect();
        before.sort_by_key(|command| (command.at, command.id));
        let last = before.iter().rev().find_map(|command| {
            let matches = self.read_words(&command.words).ok()?;
            match FactoryCli::from_arg_matches(&matches).ok()?.command {
                FactoryCommand::Up(args) if !args.back => Some((true, command)),
                FactoryCommand::Down(_) => Some((false, command)),
                _ => None,
            }
        });
        let open = Runs::new(store).open_run()?;
        Ok(match (open, last) {
            (Some(run), Some((false, down))) => RunThen::Over {
                run,
                because: format!("{} ends it", runs_at(down)),
            },
            (Some(run), Some((true, _))) => RunThen::Open(run),
            (Some(run), None) => match run.until.filter(|until| *until <= plan.at) {
                Some(until) => RunThen::Over {
                    run,
                    because: format!("its stop time is {}", crate::up::local_time(until)),
                },
                None => RunThen::Open(run),
            },
            (None, Some((true, up))) => RunThen::Starts(format!("{} is to start one", runs_at(up))),
            (None, _) => RunThen::NoneYet,
        })
    }

    fn up_then(&self, args: &UpArgs, look: &mut Look<'_>) -> anyhow::Result<()> {
        let plan = look.plan;
        if args.back {
            if crate::way_back::newest(plan.state_dir)?.is_none() {
                look.assume(String::from(
                    "the run has moved to another wf build by then. There is no move to take back now",
                ));
            }
            look.needs_an_open_run();
            return Ok(());
        }
        if let Some(refused) = self.unrunnable_requirements() {
            anyhow::bail!(refused);
        }
        let services_env = || plan.os.environment().unwrap_or_default();
        self.github_sign_in_for_up(plan.root, services_env)?;
        self.refuse_a_stack_lander_not_set_up(args)?;
        let up = self.up_asked(args, plan.at)?;
        if args.when_quiet.is_some()
            && let Some(until) = up.until.passed(plan.at)
        {
            return Err(tracker::Error::StopTimePassedInTheWait(until).into());
        }
        if up.lanes.is_none() || args.keep_settings {
            look.needs_an_open_run();
        }
        let Some(run) = look.run_now() else {
            return Ok(());
        };
        let refused = if args.keep_settings {
            crate::up::settings_to_keep(plan.os, plan.state_dir).map(drop)
        } else {
            let settings = self.settings_that_change(plan.os, plan.state_dir, args)?;
            settings
                .refused
                .map_or(Ok(()), |refused| Err(anyhow::Error::msg(refused)))
        };
        look.refused_by_the_open_run(refused)?;
        let grants = Runs::new(&mut look.store).grants()?;
        let needed = up.grants_needed(&run, plan.at)?;
        let refused = tracker::grants_used(plan.acting, run.id, &needed, &grants);
        look.refused_by_the_open_run(refused.map(drop).map_err(anyhow::Error::from))?;
        if matches!(look.run, RunThen::Open(_))
            && !args.hand_back
            && args.when_quiet.is_none()
            && !run.on_build(&os::Build::running()?)
        {
            look.assume(format!(
                "moving run {} to this wf build hands no unit back to start over then. up --dry-run says what it would do now, and --when-quiet or --hand-back settles it",
                run.id
            ));
        }
        Ok(())
    }

    fn goal_lane_then(&self, command: &GoalLaneCommand, look: &mut Look<'_>) -> anyhow::Result<()> {
        match command {
            GoalLaneCommand::Start {
                name,
                label,
                goal,
                kind,
                reading,
                ..
            } => {
                self.kind_named(kind.as_deref())?;
                NewGoalLane {
                    name,
                    label,
                    kind: kind.as_deref(),
                    goal,
                    reading: *reading,
                }
                .check(look.plan.acting)?;
            }
            GoalLaneCommand::Goal { goal, .. } => {
                tracker::check_goal(goal, look.plan.acting)?;
            }
            GoalLaneCommand::Reading { .. } | GoalLaneCommand::End { .. } => {}
        }
        look.needs_an_open_run();
        Ok(())
    }

    fn settings_then(&self, command: &SettingsCommand, look: &mut Look<'_>) -> anyhow::Result<()> {
        let (SettingsCommand::Set { of, .. } | SettingsCommand::Clear { of, .. }) = command else {
            return Ok(());
        };
        self.settings_asked(command)?;
        if look.plan.acting.reason().trim().is_empty() {
            return Err(tracker::Error::SettingWithoutReason.into());
        }
        match (&of.unit, &of.kind) {
            (Some(name), _) => {
                let Some((id, state)) = self.unit_then(name, look)? else {
                    return Ok(());
                };
                if matches!(command, SettingsCommand::Set { .. }) && state.is_final() {
                    return Err(tracker::Error::SettingForEndedUnit { id, state }.into());
                }
            }
            (None, Some(_)) => {}
            (None, None) => look.needs_an_open_run(),
        }
        Ok(())
    }

    fn unit_then(
        &self,
        name: &UnitName,
        look: &mut Look<'_>,
    ) -> anyhow::Result<Option<(UnitId, machines::unit::State)>> {
        let root = crate::logging::git_toplevel();
        let repositories = Repositories {
            issue_queues: &self.issue_queues(),
            root: root.as_deref(),
        };
        let found = {
            let tracker = Tracker::new(&mut look.store);
            name.unit(&tracker, repositories)
                .and_then(|id| Ok(tracker.show(id)?.0))
        };
        Ok(match found {
            Ok(unit) => Some((unit.id, unit.state)),
            Err(why) => {
                look.assume(format!("unit {name} is there then. Now: {why:#}"));
                None
            }
        })
    }

    fn move_then(
        &self,
        name: &UnitName,
        event: UnitEvent,
        look: &mut Look<'_>,
    ) -> anyhow::Result<()> {
        let Some((id, state)) = self.unit_then(name, look)? else {
            return Ok(());
        };
        if state.on(event).is_some() {
            return Ok(());
        }
        if state.is_final() {
            machines::step(state, event)
                .map_err(store::Error::from)
                .with_context(|| format!("unit {id} is {state} for good"))?;
        }
        look.assume(format!(
            "unit {id} has moved on by then: it is {state} now, and {event} is refused there"
        ));
        Ok(())
    }

    fn tracker_then(&self, command: &TrackerCommand, look: &mut Look<'_>) -> anyhow::Result<()> {
        match command {
            TrackerCommand::Requeue { id, .. } => self.move_then(id, UnitEvent::Requeue, look),
            TrackerCommand::Note { id, .. } => self.move_then(id, UnitEvent::Note, look),
            TrackerCommand::Unpark { id, .. } => self.move_then(id, UnitEvent::Unpark, look),
            TrackerCommand::Recall { id, .. } => self.move_then(id, UnitEvent::Recall, look),
            TrackerCommand::Park { id, .. } => self.move_then(id, UnitEvent::Park, look),
            TrackerCommand::Drop { id, .. } => {
                self.move_then(id, UnitEvent::Drop, look)?;
                if look.plan.acting.is_owner() {
                    return Ok(());
                }
                look.needs_an_open_run();
                let Some(run) = look.run_now() else {
                    return Ok(());
                };
                let grants = Runs::new(&mut look.store).grants()?;
                let refused =
                    tracker::grants_used(look.plan.acting, run.id, &[Grantable::Drop], &grants);
                look.refused_by_the_open_run(refused.map(drop).map_err(anyhow::Error::from))
            }
            TrackerCommand::Tell { id, text, .. } => {
                tracker::check_message(text)?;
                if let Some((id, _)) = self.unit_then(id, look)? {
                    look.assume(format!("a session runs on unit {id} then"));
                }
                Ok(())
            }
            TrackerCommand::Prioritize { id, .. } => self.unit_then(id, look).map(drop),
            TrackerCommand::Answer {
                question,
                key,
                note,
            } => question_then(question, Resolved::Answered, (key.as_deref(), note), look),
            TrackerCommand::Withdraw { question, note } => {
                question_then(question, Resolved::Withdrawn, (None, note), look)
            }
            _ => Ok(()),
        }
    }
}

fn state_to_look_at(plan: &AtItsTime<'_>) -> anyhow::Result<(tempfile::TempDir, Store)> {
    let live = plan.state_dir.join(crate::commands::DATABASE_FILE);
    if live.exists() {
        return super::in_flight::copy_of_the_state(plan.state_dir, &live);
    }
    let dir = tempfile::tempdir()?;
    let store = crate::commands::open_store(dir.path(), plan.now)?;
    Ok((dir, store))
}

fn resize_then(
    id: tracker::RunId,
    (from, to): (u32, u32),
    look: &mut Look<'_>,
) -> anyhow::Result<()> {
    let refused = || Err(tracker::Error::Resize.into());
    if to == 0 {
        return refused();
    }
    let assumed = match Runs::new(&mut look.store).get(id) {
        Ok(run) if run.ended_at.is_some() || !run.kinds.is_empty() => return refused(),
        Ok(run) => {
            look.needs_an_open_run();
            (run.lanes != from)
                .then(|| format!("run {id} has {from} lanes then. It has {} now", run.lanes))
        }
        Err(tracker::Error::NoSuchRun(_)) => {
            Some(format!("run {id} is open then. There is no run {id} now"))
        }
        Err(error) => return Err(error.into()),
    };
    if let Some(assumed) = assumed {
        look.assume(assumed);
    }
    Ok(())
}

fn question_then(
    question: &tracker::QuestionRef,
    how: Resolved,
    said: (Option<&str>, &str),
    look: &mut Look<'_>,
) -> anyhow::Result<()> {
    match tracker::check_resolution(look.store.sql()?, question, how, said) {
        Ok(_) => Ok(()),
        Err(why @ tracker::Error::NoSuchQuestion(_)) => {
            look.assume(format!("the question is asked by then. Now: {why}"));
            Ok(())
        }
        Err(refused) => Err(refused.into()),
    }
}

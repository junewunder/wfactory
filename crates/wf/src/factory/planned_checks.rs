use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Context;
use clap::FromArgMatches;
use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::goal_lane::Event as GoalLaneEvent;
use machines::planned_command::State as Planned;
use machines::unit::Event as UnitEvent;
use os::Os;
use store::Store;
use tracker::{
    Acting, Grantable, LastRun, NewGoalLane, PlannedCommand, PlannedCommands, Resolved, Run, Runs,
    SetFor, StopTime, Tracker, UnitId, Up,
};

use super::Factory;
use super::session_settings::settings_cleared;
use crate::cli::{
    AnswerArgs, Command, DoneArgs, DropArgs, EditArgs, ExemptArgs, FactoryCli, FactoryCommand,
    GoalLaneCommand, MachineCommand, NoteArgs, ParkArgs, PrioritizeArgs, RecallArgs, RequeueArgs,
    SettingsCommand, TellArgs, TrackerCommand, UnexemptArgs, UnparkArgs, UpArgs, WithdrawArgs,
};
use crate::unit_name::{Repositories, UnitName, UnitOrIssue};
use crate::up::SettingChange;

pub(super) const UP_NEEDS_THE_MAIN_CHECKOUT: &str = "up keeps lanes working the main git checkout of the directory it runs in, even from one of its worktrees";

const NOTHING_OF_THE_LAST_RUN_REFUSES: &str = "nothing of the run that ended last by then refuses this up: no kind of lane or stack lander the factory lacks, no variable that may be secret and is not set in this shell, and no missing GitHub sign-in.";

pub(super) struct AtItsTime<'a> {
    pub os: &'a dyn Os,
    pub state_dir: &'a Path,
    pub root: &'a Path,
    pub now: Timestamp,
    pub at: Timestamp,
    pub acting: &'a Acting,
}

enum Then {
    TheOpenOne(Box<Run>),
    AnotherOne,
    NoneOpen,
}

struct ChangedBy {
    up: String,
    settings: Vec<String>,
}

struct RunThen {
    now: Option<Run>,
    starts_another: bool,
    then: Then,
    until: Option<Timestamp>,
    story: Vec<String>,
    changed_by: Vec<ChangedBy>,
}

impl RunThen {
    fn starting_from(now: Option<Run>) -> RunThen {
        RunThen {
            until: now.as_ref().and_then(|run| run.until),
            then: match &now {
                Some(run) => Then::TheOpenOne(Box::new(run.clone())),
                None => Then::NoneOpen,
            },
            now,
            starts_another: false,
            story: Vec::new(),
            changed_by: Vec::new(),
        }
    }

    fn ends(&mut self, of_the_open_one: String, of_another: String) {
        self.story.push(match self.then {
            Then::TheOpenOne(_) => of_the_open_one,
            Then::AnotherOne => of_another,
            Then::NoneOpen => return,
        });
        self.then = Then::NoneOpen;
        self.until = None;
    }

    fn comes_to(&mut self, at: Timestamp) {
        if let Some(until) = self.until.filter(|until| *until <= at) {
            let until = crate::up::local_time(until);
            self.ends(
                format!("its stop time is {until}"),
                format!("the stop time of that one is {until}"),
            );
        }
    }

    fn down(&mut self, down: &PlannedCommand) {
        let down = runs_at(down);
        self.ends(format!("{down} ends it"), format!("{down} ends that one"));
    }

    fn finishes(&mut self, by: Option<Timestamp>) {
        self.until = [self.until, by].into_iter().flatten().min();
    }

    fn up(&mut self, command: &PlannedCommand, up: &Up, args: UpArgs) {
        if args.like_last && !matches!(self.then, Then::NoneOpen) {
            return;
        }
        match &mut self.then {
            Then::TheOpenOne(run) => {
                if let Ok(changed) = up.changes(run, command.at) {
                    self.until = changed.until;
                    **run = changed;
                    self.changed_by.push(ChangedBy {
                        up: runs_at(command),
                        settings: args.change_setting,
                    });
                }
            }
            Then::AnotherOne => {
                self.until = match up.until {
                    StopTime::At(until) => Some(until),
                    StopTime::Clear => None,
                    StopTime::Keep => self.until,
                };
            }
            Then::NoneOpen if (up.lanes.is_some() || args.like_last) && !args.keep_settings => {
                self.then = Then::AnotherOne;
                self.starts_another = true;
                self.until = match up.until {
                    StopTime::At(until) => Some(until),
                    StopTime::Clear | StopTime::Keep => None,
                };
                let which = if self.story.is_empty() {
                    "one"
                } else {
                    "another"
                };
                self.story
                    .push(format!("{} is to start {which}", runs_at(command)));
            }
            Then::NoneOpen => {}
        }
    }

    fn story(&self) -> String {
        self.story.join(", and ")
    }

    fn the_open_one(&self) -> Option<&Run> {
        match &self.then {
            Then::TheOpenOne(run) => Some(run),
            Then::AnotherOne | Then::NoneOpen => None,
        }
    }

    fn changing_ups(&self) -> String {
        let ups: Vec<&str> = self.changed_by.iter().map(|by| by.up.as_str()).collect();
        ups.join(" and ")
    }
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
        let story = match (&self.run.then, &self.run.now) {
            (Then::TheOpenOne(_), _) => return,
            (_, Some(run)) => format!("Run {} is open now, but {}", run.id, self.run.story()),
            (_, None) if self.run.story.is_empty() => String::from("None is open now"),
            (_, None) => format!("None is open now, and {}", self.run.story()),
        };
        self.assume(format!("a run is open then. {story}"));
    }

    fn needs_none_open(&mut self) {
        let open = match (&self.run.then, &self.run.now) {
            (Then::TheOpenOne(run), _) => format!("Run {} is open now", run.id),
            (Then::AnotherOne, _) => self.run.story(),
            (Then::NoneOpen, _) => return,
        };
        self.assume(format!(
            "no run is open then, as --like-last starts one only when none is. {open}"
        ));
    }

    fn refused_by_the_open_run(
        &mut self,
        as_it_stands: anyhow::Result<()>,
        once_changed: Option<anyhow::Result<()>>,
    ) -> anyhow::Result<()> {
        let Some(run) = &self.run.now else {
            return as_it_stands;
        };
        let ups = self.run.changing_ups();
        let assumed = match (self.run.the_open_one(), as_it_stands, once_changed) {
            (_, Ok(()), None | Some(Ok(()))) | (None, Ok(()), _) => return Ok(()),
            (Some(_), Err(why), None | Some(Err(_))) => return Err(why),
            (Some(_), Err(why), Some(Ok(()))) => format!(
                "{ups} has changed run {} by then. As it stands now this is refused: {why:#}",
                run.id
            ),
            (Some(_), Ok(()), Some(Err(why))) => format!(
                "this is allowed then, though not once {ups} has changed run {}: {why:#}",
                run.id
            ),
            (None, Err(why), _) => format!(
                "run {} has ended by then, as {}. While it is open this is refused: {why:#}",
                run.id,
                self.run.story()
            ),
        };
        self.assume(assumed);
        Ok(())
    }

    fn settings_changed_first(&mut self, args: &UpArgs, changes: &[SettingChange]) -> bool {
        let first: Vec<(String, String)> = self
            .run
            .changed_by
            .iter()
            .flat_map(|by| by.settings.iter().map(|name| (by.up.clone(), name.clone())))
            .filter(|(_, name)| !args.change_setting.contains(name))
            .collect();
        let named: Vec<String> = first
            .iter()
            .map(|(_, name)| name.clone())
            .chain(args.change_setting.iter().cloned())
            .collect();
        if !crate::up::unnamed_changes(changes, &named).is_empty() {
            return false;
        }
        for (up, name) in first {
            self.assume(format!(
                "{up} has changed {name} by then, to the value this up passes on"
            ));
        }
        true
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
            FactoryCommand::Down(_)
            | FactoryCommand::Hold(_)
            | FactoryCommand::GoOn { .. }
            | FactoryCommand::MergeHere(_)
            | FactoryCommand::StopMerging(_) => {
                look.needs_an_open_run();
            }
            FactoryCommand::Restart(args) => {
                look.needs_an_open_run();
                look.assume(format!("that run has {} then", args.names.join(", ")));
            }
            FactoryCommand::Resize { run, from, to, .. } => {
                resize_then(tracker::RunId(*run), (*from, *to), &mut look)?;
            }
            FactoryCommand::RepairNote {
                pull_request, text, ..
            } => {
                lane::check_repair_note(text).map_err(anyhow::Error::msg)?;
                look.assume(format!(
                    "pull request #{pull_request} is open then, on the branch of a unit"
                ));
            }
            FactoryCommand::GoalLane(command) => self.goal_lane_then(command, &mut look)?,
            FactoryCommand::Settings(command) => self.settings_then(command, &mut look)?,
            FactoryCommand::Wf(Command::Tracker(command)) => {
                self.tracker_then(command, &mut look)?;
            }
            FactoryCommand::Wf(Command::Machine(MachineCommand::Set {
                limit,
                value,
                until,
                note: _,
            })) => {
                crate::machine_limits::limit_to_set(limit, value, *until, plan.at)?;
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
        let mut run = RunThen::starting_from(Runs::new(store).open_run()?);
        for command in &before {
            let planned = self
                .read_words(&command.words)
                .and_then(|matches| FactoryCli::from_arg_matches(&matches));
            run.comes_to(command.at);
            match planned.map(|planned| planned.command) {
                Ok(FactoryCommand::Up(args)) if !args.back => {
                    if let Ok(up) = self.up_asked(&args, command.at) {
                        run.up(command, &up, args);
                    }
                }
                Ok(FactoryCommand::Down(args)) if args.once_landed => {
                    let zone = jiff::tz::TimeZone::system();
                    let by = args
                        .latest
                        .map(|by| by.moment(command.at, &zone))
                        .transpose()?;
                    run.finishes(by.flatten());
                }
                Ok(FactoryCommand::Down(_)) => run.down(command),
                _ => {}
            }
        }
        run.comes_to(plan.at);
        Ok(run)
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
        let starting = crate::up::Starting::Run;
        let takes_a_runs_variables = args.keep_settings || args.like_last;
        let unrunnable = if takes_a_runs_variables {
            self.unrunnable_whatever_the_worker(plan.os, starting)
        } else {
            self.unrunnable_requirements(plan.os, starting)
        };
        if let Some(refused) = unrunnable {
            anyhow::bail!(refused);
        }
        if !takes_a_runs_variables {
            self.sign_in_then(plan, || self.passed_env())?;
        }
        self.refuse_a_stack_lander_not_set_up(args)?;
        let up = self.up_asked(args, plan.at)?;
        tracker::refuse_bad_settings(&up.session_settings, plan.acting)?;
        if args.when_quiet.is_some()
            && let Some(until) = up.until.passed(plan.at)
        {
            return Err(tracker::Error::StopTimePassedInTheWait(until).into());
        }
        if args.like_last {
            return self.like_last_then(args, &up, look);
        }
        if up.lanes.is_none() || args.keep_settings {
            look.needs_an_open_run();
        }
        if matches!(look.run.then, Then::AnotherOne) && !args.keep_settings {
            look.assume(String::from(
                "the run open then has the settings this up passes on",
            ));
        }
        let Some(run) = look.run.now.clone() else {
            return Ok(());
        };
        if args.keep_settings {
            self.kept_settings_then(args, look)?;
        } else {
            let settings = self.settings_that_change(plan.os, plan.state_dir, args)?;
            let stays = look.run.the_open_one().is_some();
            if !stays || !look.settings_changed_first(args, &settings.changes.settings) {
                let refused = settings.refused.map(anyhow::Error::msg);
                look.refused_by_the_open_run(refused.map_or(Ok(()), Err), None)?;
            }
        }
        let grants = Runs::new(&mut look.store).grants()?;
        let refused = |run: &Run| -> anyhow::Result<()> {
            let needed = up.grants_needed(run, plan.at)?;
            tracker::grants_used(plan.acting, run.id, &needed, &grants)?;
            Ok(())
        };
        let once_changed = look.run.the_open_one().map(&refused);
        look.refused_by_the_open_run(refused(&run), once_changed)?;
        if look.run.the_open_one().is_some()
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

    fn like_last_then(&self, args: &UpArgs, up: &Up, look: &mut Look<'_>) -> anyhow::Result<()> {
        look.needs_none_open();
        let open_now = look.run.now.as_ref().map(|run| run.id);
        let runs = Runs::new(&mut look.store);
        let last = match open_now {
            _ if look.run.starts_another => None,
            Some(run) => Some(runs.as_a_last_run(run)?),
            None => match runs.last_run() {
                Ok(last) => Some(last),
                Err(tracker::Error::NoRunToStartLike) => {
                    look.assume(String::from(
                        "a run has started and ended here by then. None has yet",
                    ));
                    None
                }
                Err(error) => return Err(error.into()),
            },
        };
        let Some(last) = last else {
            look.assume(format!(
                "{NOTHING_OF_THE_LAST_RUN_REFUSES} That run has not started yet"
            ));
            return Ok(());
        };
        let id = last.starts_from.id;
        let checked = self.refused_like(&last, args, up, look.plan);
        if open_now.is_some() {
            let as_it_stands = match checked {
                Ok(()) => format!("Run {id} is still open, and as it stands now nothing does"),
                Err(why) => format!("As run {id}, still open, stands now this is refused: {why:#}"),
            };
            look.assume(format!("{NOTHING_OF_THE_LAST_RUN_REFUSES} {as_it_stands}"));
        } else {
            checked?;
        }
        let only_by_it = self.passed_on_only_by_the_last_run(&last, &args.change_setting);
        if !only_by_it.is_empty() {
            look.assume(format!(
                "the factory's code still passes on {} then, once up sets it as run {id} had it. From this shell, which may lack it, it does not",
                only_by_it.join(", ")
            ));
        }
        Ok(())
    }

    fn refused_like(
        &self,
        last: &LastRun,
        args: &UpArgs,
        up: &Up,
        plan: &AtItsTime<'_>,
    ) -> anyhow::Result<()> {
        let env = self.env_like_the_last_run(last, &args.change_setting);
        self.what_it_takes_over(last, up, args, &env)?;
        self.sign_in_then(plan, || env)
    }

    fn sign_in_then(
        &self,
        plan: &AtItsTime<'_>,
        passed_env: impl FnOnce() -> BTreeMap<String, String>,
    ) -> anyhow::Result<()> {
        let services_env = || plan.os.environment().unwrap_or_default();
        self.github_sign_in_for_up(plan.root, services_env, passed_env)
            .map(drop)
    }

    fn kept_settings_then(&self, args: &UpArgs, look: &mut Look<'_>) -> anyhow::Result<()> {
        let plan = look.plan;
        let refused = crate::up::settings_to_keep(plan.os, plan.state_dir).and_then(|by_the_run| {
            self.sign_in_then(plan, || {
                self.env_with_the_runs_settings(&by_the_run, &args.change_setting)
            })
        });
        let changes_first = look.run.changed_by.iter().any(|by| !by.settings.is_empty());
        look.refused_by_the_open_run(refused, changes_first.then_some(Ok(())))
    }

    fn goal_lane_then(&self, command: &GoalLaneCommand, look: &mut Look<'_>) -> anyhow::Result<()> {
        let (name, event) = match command {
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
                (name, GoalLaneEvent::Start)
            }
            GoalLaneCommand::Goal { name, goal, .. } => {
                tracker::check_goal(goal, look.plan.acting)?;
                (name, GoalLaneEvent::SetGoal)
            }
            GoalLaneCommand::Reading { name, .. } => (name, GoalLaneEvent::Read),
            GoalLaneCommand::End { name, .. } => (name, GoalLaneEvent::End),
        };
        look.needs_an_open_run();
        let starts = event == GoalLaneEvent::Start;
        let Some(run) = look.run.the_open_one() else {
            if !starts {
                look.assume(format!("that run has a goal lane {name} then"));
            }
            return Ok(());
        };
        let lane = run.goal_lanes.iter().find(|lane| lane.name == *name);
        let assumed = match lane.map(|lane| lane.state) {
            Some(state) if starts => format!(
                "goal lane {name} has ended by then: run {} has one of that name now, and it is {state}",
                run.id
            ),
            None if starts => return Ok(()),
            Some(state) if state.on(event).is_some() => return Ok(()),
            Some(state) => format!(
                "another goal lane {name} has started by then: the one of run {} is {state} now, and {event} is refused there",
                run.id
            ),
            None => format!(
                "goal lane {name} is there then. Now: {}",
                tracker::Error::NoSuchGoalLane {
                    run: run.id,
                    name: name.clone(),
                    has: names_or_none(run.goal_lanes.iter().map(|lane| lane.name.as_str())),
                }
            ),
        };
        look.assume(assumed);
        Ok(())
    }

    fn settings_then(&self, command: &SettingsCommand, look: &mut Look<'_>) -> anyhow::Result<()> {
        let (SettingsCommand::Set { of, .. } | SettingsCommand::Clear { of, .. }) = command else {
            return Ok(());
        };
        tracker::refuse_bad_settings(&self.settings_asked(command)?, look.plan.acting)?;
        if look.plan.acting.reason().trim().is_empty() {
            return Err(tracker::Error::SettingWithoutReason.into());
        }
        let clears = matches!(command, SettingsCommand::Clear { .. });
        let (set_for, for_good) = match (&of.unit, &of.kind) {
            (Some(name), _) => {
                let Some((id, state)) = self.unit_then(name, look)? else {
                    return Ok(());
                };
                if !clears && state.is_final() {
                    return Err(tracker::Error::SettingForEndedUnit { id, state }.into());
                }
                (SetFor::Unit(id), state.is_final())
            }
            (None, Some(kind)) => (SetFor::Kind(kind), self.refuse_unknown_kind(kind).is_err()),
            (None, None) => {
                look.needs_an_open_run();
                if look.run.the_open_one().is_none() {
                    if clears {
                        look.assume(String::from("what this clears is set for that run then"));
                    }
                    return Ok(());
                }
                (SetFor::OpenRun, false)
            }
        };
        if !clears {
            return Ok(());
        }
        match Runs::new(&mut look.store).check_clear(set_for, settings_cleared(command)) {
            Ok(()) => Ok(()),
            Err(why @ tracker::Error::NothingSet { .. }) if !for_good => {
                look.assume(format!("what this clears is set by then. Now: {why}"));
                Ok(())
            }
            Err(refused) => Err(refused.into()),
        }
    }

    fn reading<T>(
        &self,
        look: &mut Look<'_>,
        read: impl FnOnce(&Tracker<'_>, Repositories<'_>) -> T,
    ) -> T {
        let root = crate::logging::git_toplevel();
        let repositories = Repositories {
            issue_queues: &self.issue_queues(),
            root: root.as_deref(),
        };
        read(&Tracker::new(&mut look.store), repositories)
    }

    fn exemption_then(
        &self,
        name: &UnitName,
        exempts: bool,
        look: &mut Look<'_>,
    ) -> anyhow::Result<()> {
        if !name.names_an_issue() && self.unit_then(name, look)?.is_none() {
            return Ok(());
        }
        let acting = look.plan.acting;
        let checked = self.reading(look, |tracker, repositories| {
            let key = name.issue_key(tracker, repositories)?;
            anyhow::Ok(if exempts {
                tracker.check_exempt(&key, acting)
            } else {
                tracker.check_unexempt(&key)
            })
        })?;
        let assumed = match checked {
            Ok(()) => return Ok(()),
            Err(why @ tracker::Error::AlreadyExempt { .. }) => {
                format!("that exemption is taken back by then. Now: {why}")
            }
            Err(why @ tracker::Error::NotExempt { .. }) => {
                format!("it is exempt by then. Now: {why}")
            }
            Err(refused) => return Err(refused.into()),
        };
        look.assume(assumed);
        Ok(())
    }

    fn unit_then(
        &self,
        name: &UnitName,
        look: &mut Look<'_>,
    ) -> anyhow::Result<Option<(UnitId, machines::unit::State)>> {
        let found = self.reading(look, |tracker, repositories| {
            name.check_whose_issue(repositories)?;
            anyhow::Ok(
                name.unit(tracker, repositories)
                    .and_then(|id| Ok(tracker.show(id)?.0)),
            )
        })?;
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
        move_of((id, state), event, look)
    }

    fn park_then(
        &self,
        name: &UnitName,
        event: UnitEvent,
        length: Option<SignedDuration>,
        look: &mut Look<'_>,
    ) -> anyhow::Result<()> {
        if !name.names_an_issue() {
            if length.is_some()
                && let Some((id, _)) = self.unit_then(name, look)?
            {
                return Err(tracker::Error::UnitParkedForALength(id).into());
            }
            return self.move_then(name, event, look);
        }
        let named = self.reading(look, |tracker, repositories| {
            name.unit_or_issue(tracker, repositories)
        })?;
        match named {
            UnitOrIssue::Unit(id) if length.is_some() => {
                Err(tracker::Error::UnitParkedForALength(id).into())
            }
            UnitOrIssue::Unit(_) => self.move_then(name, event, look),
            UnitOrIssue::Issue(_) if event == UnitEvent::Park => Ok(()),
            UnitOrIssue::Issue(key) => {
                let at = look.plan.at;
                let checked = Tracker::new(&mut look.store).check_unpark_issue(&key, at);
                match checked {
                    Ok(()) => Ok(()),
                    Err(why @ tracker::Error::IssueNotParked { .. }) => {
                        look.assume(format!("it is parked then. As things stand: {why}"));
                        Ok(())
                    }
                    Err(refused) => Err(refused.into()),
                }
            }
        }
    }

    fn tracker_then(&self, command: &TrackerCommand, look: &mut Look<'_>) -> anyhow::Result<()> {
        match command {
            TrackerCommand::Requeue(RequeueArgs { id, .. }) => {
                self.move_then(id, UnitEvent::Requeue, look)
            }
            TrackerCommand::Note(NoteArgs { id, .. }) => self.move_then(id, UnitEvent::Note, look),
            TrackerCommand::Edit(EditArgs {
                id,
                payload,
                body_file,
                ..
            }) => {
                if let Some(file) = body_file {
                    crate::commands::refuse_a_file_not_to_be_found_later(file)?;
                    look.assume(format!(
                        "{} holds the new body then, as it is read at that time",
                        file.display()
                    ));
                }
                let Some((unit, state)) = self.unit_then(id, look)? else {
                    return Ok(());
                };
                let (found, _) = Tracker::new(&mut look.store).show(unit)?;
                crate::commands::refuse_what_is_fixed(&found, payload.as_deref())?;
                move_of((unit, state), UnitEvent::Edit, look)
            }
            TrackerCommand::Unpark(UnparkArgs { id, .. }) => {
                self.park_then(id, UnitEvent::Unpark, None, look)
            }
            TrackerCommand::Recall(RecallArgs { id, .. }) => {
                self.move_then(id, UnitEvent::Recall, look)
            }
            TrackerCommand::Park(ParkArgs { id, length, .. }) => {
                self.park_then(id, UnitEvent::Park, *length, look)
            }
            TrackerCommand::Done(DoneArgs { id, on_my_word, .. }) => {
                self.move_then(id, UnitEvent::Settle, look)?;
                if !on_my_word {
                    look.assume(format!(
                        "wf finds proof then that the change of unit {id} has landed. --on-my-word needs none"
                    ));
                }
                Ok(())
            }
            TrackerCommand::Drop(DropArgs { id, .. }) => {
                self.move_then(id, UnitEvent::Drop, look)?;
                if look.plan.acting.is_operator() {
                    return Ok(());
                }
                look.needs_an_open_run();
                let Some(run) = look.run.now.as_ref().map(|run| run.id) else {
                    return Ok(());
                };
                let grants = Runs::new(&mut look.store).grants()?;
                let refused =
                    tracker::grants_used(look.plan.acting, run, &[Grantable::Drop], &grants);
                look.refused_by_the_open_run(refused.map(drop).map_err(anyhow::Error::from), None)
            }
            TrackerCommand::Tell(TellArgs { id, text, .. }) => {
                tracker::check_message(text)?;
                if let Some((id, _)) = self.unit_then(id, look)? {
                    look.assume(format!("a session runs on unit {id} then"));
                }
                Ok(())
            }
            TrackerCommand::Prioritize(PrioritizeArgs { id, .. }) if id.names_an_issue() => self
                .reading(look, |tracker, repositories| {
                    id.unit_or_issue(tracker, repositories)
                })
                .map(drop),
            TrackerCommand::Prioritize(PrioritizeArgs { id, .. }) => {
                self.unit_then(id, look).map(drop)
            }
            TrackerCommand::Exempt(ExemptArgs { which, .. }) => {
                self.exemption_then(which, true, look)
            }
            TrackerCommand::Unexempt(UnexemptArgs { which, .. }) => {
                self.exemption_then(which, false, look)
            }
            TrackerCommand::Answer(AnswerArgs {
                question,
                key,
                note,
            }) => question_then(question, Resolved::Answered, (key.as_deref(), note), look),
            TrackerCommand::Withdraw(WithdrawArgs { question, note }) => {
                question_then(question, Resolved::Withdrawn, (None, note), look)
            }
            TrackerCommand::Add(_)
            | TrackerCommand::TakeUp { .. }
            | TrackerCommand::Label(_)
            | TrackerCommand::Need(_)
            | TrackerCommand::Unneed(_)
            | TrackerCommand::Question(_)
            | TrackerCommand::List(_)
            | TrackerCommand::Show(_)
            | TrackerCommand::Steps(_)
            | TrackerCommand::When(_)
            | TrackerCommand::Unchecked
            | TrackerCommand::Wait(_)
            | TrackerCommand::Claim(_)
            | TrackerCommand::Renew(_)
            | TrackerCommand::Finish(_)
            | TrackerCommand::Release(_)
            | TrackerCommand::Escalate(_)
            | TrackerCommand::AskHolder(_)
            | TrackerCommand::Undo(_) => Ok(()),
        }
    }
}

fn move_of(
    (id, state): (UnitId, machines::unit::State),
    event: UnitEvent,
    look: &mut Look<'_>,
) -> anyhow::Result<()> {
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

fn names_or_none<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let names: Vec<&str> = names.collect();
    if names.is_empty() {
        String::from("none")
    } else {
        names.join(", ")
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
            let changed = look.run.the_open_one().is_some_and(|run| run.lanes != from);
            if run.lanes != from {
                Some(format!(
                    "run {id} has {from} lanes then. It has {} now",
                    run.lanes
                ))
            } else {
                changed.then(|| {
                    format!(
                        "run {id} still has {from} lanes then, though {} changes that",
                        look.run.changing_ups()
                    )
                })
            }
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

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use clap::parser::ValueSource;
use clap::{CommandFactory, FromArgMatches};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, Unit};
use lane::Clock;
use machines::planned_command::{Event, State};
use os::{Observed, Os, TimedCommand};
use store::Store;
use tracker::{Acting, OWNER_ACTOR, PlannedCommand, PlannedCommands};

use super::planned_checks::{AtItsTime, UP_NEEDS_THE_MAIN_CHECKOUT};
use super::{Factory, SystemClock};
use crate::cli::{AtArgs, AtCommand, FactoryCli, FactoryCommand, PlanArgs};
use crate::commands::open_store_as_it_stands;
use crate::output::Output;
use crate::up::{ListedCommand, PlannedLine, PlannedMoved, PlannedTable, planned_output};

pub(super) const PLANNED_ENV: &str = "WF_PLANNED_VARIABLES";

#[derive(Clone, Copy)]
pub(super) struct Ground<'a> {
    pub os: &'a dyn Os,
    pub clock: &'a dyn Clock,
    pub state_dir: &'a Path,
}

impl Ground<'_> {
    fn open(&self) -> anyhow::Result<Store> {
        open_store_as_it_stands(self.state_dir, self.clock.now())
    }

    fn forget(&self, store: &Store, id: i64) {
        let removed = crate::up::planned_command_name(store, id)
            .map_err(anyhow::Error::from)
            .and_then(|name| Ok(self.os.remove_timer(&name)?));
        if let Err(error) = removed {
            tracing::warn!(name: "at.timer_left", id, why = format!("{error:#}"), "at.timer_left: it finds its command ended and runs nothing");
        }
    }
}

pub(super) enum Ran {
    Ended(PlannedCommand),
    NotToBeRun(PlannedCommand),
}

impl Factory {
    pub(super) fn at(
        &self,
        args: &AtArgs,
        acting: &Acting,
        state_dir: &Path,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        std::fs::create_dir_all(state_dir)?;
        let os = crate::up::systemd();
        let ground = Ground {
            os: &os,
            clock: &SystemClock,
            state_dir: &std::path::absolute(state_dir)?,
        };
        match (&args.command, &args.plan) {
            (None, Some(plan)) => {
                let dir = match crate::logging::main_checkout() {
                    Ok(root) => root,
                    Err(why) => {
                        let to_plan = self.words_to_plan(plan)?;
                        if matches!(to_plan.command, FactoryCommand::Up(_)) {
                            return Err(anyhow::Error::new(why)
                                .context(UP_NEEDS_THE_MAIN_CHECKOUT)
                                .context(would_be_refused(&plan.words)));
                        }
                        std::env::current_dir()?
                    }
                };
                let program = self.installed_command(&dir)?;
                out.show(&self.plan_command(&ground, plan, acting, (&program, &dir))?)?;
            }
            (Some(AtCommand::Cancel { id, .. }), _) => {
                out.show(&PlannedMoved(cancel(&ground, *id, acting)?))?;
            }
            (Some(AtCommand::Dismiss { id, .. }), _) => {
                out.show(&PlannedMoved(dismiss(&ground, *id, acting)?))?;
            }
            (Some(AtCommand::Run { id }), _) => {
                let exe = Factory::exe()?;
                let ran = run_planned(&ground, *id, &mut |command| {
                    let status = std::process::Command::new(&exe)
                        .args(arguments(ground.state_dir, command))
                        .status()?;
                    Ok(match status.success() {
                        true => Ok(()),
                        false => Err(status.to_string()),
                    })
                })?;
                match ran {
                    Ran::Ended(command) if command.state == State::Failed => {}
                    Ran::Ended(command) | Ran::NotToBeRun(command) => {
                        out.show(&PlannedMoved(command))?;
                    }
                }
            }
            (Some(AtCommand::List), _) | (None, None) => out.show(&list(&ground)?)?,
        }
        Ok(ExitCode::SUCCESS)
    }

    fn installed_command(&self, main: &Path) -> anyhow::Result<PathBuf> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        if let (Ok(install), Some(home)) = (self.install(), home)
            && let Some(shim) = install.shim_in(&home.join(crate::install::SHIM_DIR))
        {
            return Ok(shim);
        }
        let exe = os::executable()?;
        let exe = exe.canonicalize().unwrap_or(exe);
        let top = crate::logging::git_toplevel();
        match crate::install::a_worktrees_build(&exe, None, top.as_deref(), main) {
            Some(refused) => anyhow::bail!(refused),
            None => Ok(exe),
        }
    }

    pub(super) fn plan_command(
        &self,
        ground: &Ground<'_>,
        args: &PlanArgs,
        acting: &Acting,
        (program, dir): (&Path, &Path),
    ) -> anyhow::Result<PlannedLine> {
        let ToPlan { words, command } = self.words_to_plan(args)?;
        if let Some(refused) = crate::up::no_manager_for(
            ground.os,
            "at",
            "planned nothing",
            "start the command at its time",
        ) {
            anyhow::bail!(refused);
        }
        let now = ground.clock.now();
        let at = args
            .time
            .moment(now, &TimeZone::system())
            .and_then(|at| at.map(up_to_a_whole_second).transpose())
            .context("cannot place the time")?
            .context("a planned command needs a time")?;
        if at <= now {
            return Err(tracker::Error::PlannedForThePast(at).into());
        }
        let note = command.owner_act().map_or("", |act| act.note);
        let runs_as = Acting::new(
            acting.name(),
            if note.trim().is_empty() {
                &args.note
            } else {
                note
            },
        )?;
        let assumed = self
            .refused_or_assumed(
                &command,
                &AtItsTime {
                    os: ground.os,
                    state_dir: ground.state_dir,
                    root: dir,
                    now,
                    at,
                    acting: &runs_as,
                },
            )
            .with_context(|| would_be_refused(&args.words))?;
        let mut store = ground.open()?;
        let planned = PlannedCommands::new(&mut store)
            .acting(acting)
            .plan(&words, at, now)?;
        let id = planned.id;
        let output = planned_output(ground.state_dir, id);
        let set = (|| {
            if let Some(dir) = output.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let name = crate::up::planned_command_name(&store, id)?;
            let (env, unset) = self.variables_of_this_shell();
            ground.os.set_timer(&TimedCommand {
                name: name.clone(),
                description: format!("{} of {}, planned", lane::shell_join(&words), self.name),
                at,
                command: vec![
                    program.to_string_lossy().into_owned(),
                    String::from("--state-dir"),
                    ground.state_dir.to_string_lossy().into_owned(),
                    String::from("at"),
                    String::from("run"),
                    id.to_string(),
                ],
                dir: dir.to_path_buf(),
                env,
                unset,
                output: output.clone(),
            })?;
            if ground.clock.now() >= at {
                ground.os.start_service(&name, false)?;
            }
            anyhow::Ok(())
        })();
        if let Err(error) = set {
            PlannedCommands::new(&mut store).end(
                id,
                Event::Cancel,
                &format!("its timer could not be set: {error:#}"),
                ground.clock.now(),
            )?;
            ground.forget(&store, id);
            return Err(error.context("nothing is planned: its timer could not be set"));
        }
        let same = without_its_note(&planned.words);
        let in_place_of = PlannedCommands::new(&mut store).planned_again(
            &planned,
            |words| without_its_note(words) == same,
            ground.clock.now(),
        )?;
        Ok(PlannedLine {
            command: planned,
            assumed,
            in_place_of,
            output,
            lingering: ground.os.lingering(),
        })
    }

    fn variables_of_this_shell(&self) -> (BTreeMap<String, String>, Vec<String>) {
        let mut env = self.passed_env();
        let unset = crate::job::PASSED_THROUGH
            .iter()
            .filter(|name| !env.contains_key(**name))
            .map(|name| (*name).to_owned())
            .collect();
        let names: Vec<&str> = env.keys().map(String::as_str).collect();
        let names = names.join(" ");
        env.insert(PLANNED_ENV.to_owned(), names);
        if let Ok(dir) = std::env::var(crate::up::SERVICE_DIR_ENV) {
            env.insert(crate::up::SERVICE_DIR_ENV.to_owned(), dir);
        }
        (env, unset)
    }

    pub(super) fn with_planned_variables(
        mut self,
        of_this_process: impl Fn(&str) -> Option<String>,
    ) -> Factory {
        let names = of_this_process(PLANNED_ENV).unwrap_or_default();
        self.planned_env = names
            .split(' ')
            .filter_map(|name| Some((name.to_owned(), of_this_process(name)?)))
            .collect();
        self
    }

    pub(super) fn read_words(&self, words: &[String]) -> Result<clap::ArgMatches, clap::Error> {
        let named = || FactoryCli::command().name(self.name.clone());
        let words = std::iter::once(&self.name).chain(words);
        self.asked(named(), named, words.map(OsString::from))
    }

    fn words_to_plan(&self, args: &PlanArgs) -> anyhow::Result<ToPlan> {
        let said = lane::shell_join(&args.words);
        let matches = self.read_words(&args.words).map_err(|refused| {
            let refused = refused.to_string();
            let why = refused.strip_prefix("error: ").unwrap_or(&refused).trim();
            anyhow::anyhow!("nothing is planned, as {said} cannot be run: {why}")
        })?;
        for (option, id) in [
            ("--state-dir", "state_dir"),
            ("--by", "by"),
            ("--machine", crate::on_machine::SENT_TO),
        ] {
            if matches.value_source(id) == Some(ValueSource::CommandLine) {
                anyhow::bail!(
                    "nothing is planned: give {option} before the --, and the planned command gets it too"
                );
            }
        }
        let not_planned = || {
            anyhow::anyhow!(
                "nothing is planned: {said} is not a command at takes. It takes those that change the run or its units and record who used them and why, such as up, down, resize, goal-lane and tracker park"
            )
        };
        let own = matches.subcommand_name().is_some_and(|name| {
            self.commands
                .iter()
                .any(|own| own.command.get_name() == name)
        });
        if own {
            return Err(not_planned());
        }
        let cli = FactoryCli::from_arg_matches(&matches)?;
        let changes_nothing = match &cli.command {
            FactoryCommand::Up(up) => up.dry_run,
            FactoryCommand::Down(down) => down.dry_run,
            _ => false,
        };
        let act = match &cli.command {
            FactoryCommand::At(_) => None,
            command => command.owner_act(),
        }
        .filter(|_| !changes_nothing)
        .ok_or_else(not_planned)?;
        let mut words = args.words.clone();
        if act.note.trim().is_empty() && !args.note.trim().is_empty() {
            let options_end = words
                .iter()
                .position(|word| word == "--")
                .unwrap_or(words.len());
            words.splice(
                options_end..options_end,
                [String::from("--note"), args.note.clone()],
            );
        }
        Ok(ToPlan {
            words,
            command: cli.command,
        })
    }
}

struct ToPlan {
    words: Vec<String>,
    command: FactoryCommand,
}

fn would_be_refused(words: &[String]) -> String {
    format!(
        "nothing is planned, as {} would be refused",
        lane::shell_join(words)
    )
}

fn without_its_note(words: &[String]) -> Vec<&str> {
    let mut kept = Vec::new();
    let mut words = words.iter().map(String::as_str);
    while let Some(word) = words.next() {
        match word {
            "--" => {
                kept.push(word);
                kept.extend(words.by_ref());
            }
            "--note" | "--why" => {
                words.next();
            }
            _ if word.starts_with("--note=") || word.starts_with("--why=") => {}
            _ => kept.push(word),
        }
    }
    kept
}

fn up_to_a_whole_second(at: Timestamp) -> Result<Timestamp, jiff::Error> {
    at.round(
        jiff::TimestampRound::new()
            .smallest(Unit::Second)
            .mode(jiff::RoundMode::Ceil),
    )
}

pub(super) fn arguments(state_dir: &Path, command: &PlannedCommand) -> Vec<String> {
    let mut words = vec![
        String::from("--state-dir"),
        state_dir.to_string_lossy().into_owned(),
    ];
    if command.planned_by != OWNER_ACTOR {
        words.extend([String::from("--by"), command.planned_by.clone()]);
    }
    words.extend(command.words.iter().cloned());
    words
}

pub(super) fn cancel(
    ground: &Ground<'_>,
    id: i64,
    acting: &Acting,
) -> anyhow::Result<PlannedCommand> {
    let mut store = ground.open()?;
    let cancelled = PlannedCommands::new(&mut store)
        .acting(acting)
        .cancel(id, ground.clock.now())?;
    ground.forget(&store, id);
    Ok(cancelled)
}

pub(super) fn dismiss(
    ground: &Ground<'_>,
    id: i64,
    acting: &Acting,
) -> anyhow::Result<PlannedCommand> {
    let mut store = ground.open()?;
    Ok(PlannedCommands::new(&mut store)
        .acting(acting)
        .dismiss(id, ground.clock.now())?)
}

type Execute<'a> = &'a mut dyn FnMut(&PlannedCommand) -> std::io::Result<Result<(), String>>;

pub(super) fn run_planned(
    ground: &Ground<'_>,
    id: i64,
    execute: Execute<'_>,
) -> anyhow::Result<Ran> {
    let started = loop {
        let mut store = ground.open()?;
        let mut commands = PlannedCommands::new(&mut store);
        let found = commands.get(id)?;
        let early = found.at.duration_since(ground.clock.now());
        if found.state == State::Planned && early > SignedDuration::ZERO {
            drop(store);
            ground.clock.sleep(early);
            continue;
        }
        let Some(started) = commands.start(id, ground.clock.now())? else {
            let stands = commands.get(id)?;
            if stands.state.has_ended() {
                ground.forget(&store, id);
            }
            return Ok(Ran::NotToBeRun(stands));
        };
        if started.state != State::Running {
            ground.forget(&store, id);
            return Ok(Ran::NotToBeRun(started));
        }
        break started;
    };
    let (event, why) = match execute(&started) {
        Ok(Ok(())) => (Event::Succeed, String::new()),
        Ok(Err(why)) => (Event::Fail, why),
        Err(error) => (Event::Fail, format!("it could not be run: {error}")),
    };
    let mut store = ground.open()?;
    let mut commands = PlannedCommands::new(&mut store);
    let ended = match commands.end(id, event, &why, ground.clock.now())? {
        Some(ended) => ended,
        None => commands.get(id)?,
    };
    ground.forget(&store, id);
    Ok(Ran::Ended(ended))
}

pub(super) fn settle(ground: &Ground<'_>, store: &mut Store) -> anyhow::Result<()> {
    for command in PlannedCommands::new(store).all()? {
        if let Some((event, why)) = what_became_of(ground, store, &command)? {
            let mut commands = PlannedCommands::new(store);
            let ended = commands.end(command.id, event, &why, ground.clock.now())?;
            if ended.is_some() {
                ground.forget(store, command.id);
            }
        }
    }
    Ok(())
}

pub(super) fn settle_or_warn(state_dir: &Path, store: &mut Store) {
    let settled = std::path::absolute(state_dir)
        .map_err(anyhow::Error::from)
        .and_then(|state_dir| {
            let ground = Ground {
                os: &crate::up::systemd().with_read_limits(crate::status::SERVICE_READS),
                clock: &super::SystemClock,
                state_dir: &state_dir,
            };
            settle(&ground, store)
        });
    if let Err(error) = settled {
        tracing::warn!(name: "at.not_settled", why = format!("{error:#}"), "at.not_settled: a planned command whose process is gone may still be shown as planned or running");
    }
}

pub(super) fn list(ground: &Ground<'_>) -> anyhow::Result<PlannedTable> {
    let mut store = ground.open()?;
    settle(ground, &mut store)?;
    let listed = PlannedCommands::new(&mut store)
        .all()?
        .into_iter()
        .map(|command| {
            let output = planned_output(ground.state_dir, command.id);
            ListedCommand {
                command,
                output: output.exists().then_some(output),
            }
        })
        .collect();
    Ok(PlannedTable(listed))
}

fn what_became_of(
    ground: &Ground<'_>,
    store: &Store,
    command: &PlannedCommand,
) -> anyhow::Result<Option<(Event, String)>> {
    let now = ground.clock.now();
    let due = command.state == State::Planned && now >= command.at;
    if !due && command.state != State::Running {
        return Ok(None);
    }
    let name = crate::up::planned_command_name(store, command.id)?;
    Ok(match (command.state, ground.os.observe(&name)) {
        (_, Observed::Unknown { .. } | Observed::Starting | Observed::Running { .. }) => None,
        (State::Running, _) => Some((
            Event::CutOff,
            String::from("its process ended without saying how it went, as when the machine stops"),
        )),
        (_, Observed::Ended(_)) => Some((
            Event::CannotStart,
            String::from("the factory's command did not get as far as starting it"),
        )),
        (_, Observed::Absent | Observed::NotStarted) if command.is_too_late(now) => Some((
            Event::TooLate,
            tracker::too_late(command, tracker::NotRun::NothingStartedIt, now),
        )),
        _ => None,
    })
}

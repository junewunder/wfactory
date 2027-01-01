mod find;
mod log;
mod open_store;
mod reports;
mod submit;
mod table;
mod tracker_command;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use tracker::{Acting, On, Tracker, UnitId};

use crate::cli::{CacheCommand, Command, JobCommand, LogAsked, ReportCommand};
use crate::output::{Output, Render};
use crate::unit_name::{Needed, Repositories, UnitName, UnitOrIssue};
use find::find;
use log::{show_log, show_tables};
use reports::{show_decisions, show_served_tools, tools_in_log};
use submit::{Submission, submit};
use tracker_command::execute_tracker;

pub use log::since_micros;
#[cfg(test)]
pub use open_store::open_a_store_of_a_test;
pub use open_store::{
    DATABASE_FILE, open_store, open_store_as_it_stands, open_store_being_restored,
    open_store_reporting_moves, open_store_to_move_the_run, open_store_to_show,
    with_the_store_or_an_empty_one_aside,
};
pub use reports::tools_in_transcripts;
pub(crate) use reports::{show_heavy_commands, show_instructions};
pub(crate) use submit::{Submitted, SubmittedQuestion};
pub use table::table;
pub use tracker_command::{NEEDS_SOMEBODY_EXIT, PLAIN_WF_RUNS_NO_PROBES, TIME_OVER_EXIT};
pub(crate) use tracker_command::{
    Start, pin_start, refuse_a_file_not_to_be_found_later, refuse_what_is_fixed,
};

#[derive(Debug, Clone, Copy, Default)]
pub struct FactoryKnows<'a> {
    pub branch: Option<&'a str>,
    pub max_attempts: Option<u32>,
    pub probes: Option<&'a [String]>,
    pub drafts: Option<&'a lane::Drafts>,
    pub gh: Option<&'a lane::Gh>,
    pub issue_kinds: &'a [String],
    pub lane_kinds: &'a [lane::LaneKind],
    pub expects: Option<&'a std::collections::BTreeMap<String, SignedDuration>>,
    pub kinds: Option<&'a [String]>,
    pub undoes_with: Option<&'a str>,
    pub names_within: Option<crate::room::NamesFactoriesWithin>,
    pub machine_file: Option<&'a Path>,
    pub scopes: Option<&'a lane::Scopes>,
    pub levels: Option<&'a crate::usage::Levels>,
    pub stack_gates: &'a [crate::checks::GateOfStacks],
    pub slot_limits: Option<&'a std::collections::BTreeMap<String, u32>>,
}

pub fn execute(
    command: &Command,
    state_dir: &Path,
    clock: &dyn Fn() -> Timestamp,
    memory_reserve: u64,
    factory: &FactoryKnows<'_>,
    acting: &Acting,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let now = clock();
    let call = Call {
        state_dir,
        now,
        factory,
        acting,
        out,
    };
    let shown = match command {
        Command::Job(job) => {
            let names_within = factory.names_within;
            let then_take = match job {
                JobCommand::Wait {
                    then_take: Some(unit),
                    ..
                } => Some(call.unit(unit)?),
                _ => None,
            };
            return crate::job::execute(
                job,
                state_dir,
                clock,
                (
                    memory_reserve,
                    factory.slot_limits.cloned().unwrap_or_default(),
                ),
                names_within,
                then_take,
                out,
            );
        }
        Command::Checks(asked) => {
            let root = crate::logging::git_toplevel().context(
                "checks reads commits from the factory's checkout, and this directory is not in a git checkout: run it from the checkout the lanes work",
            )?;
            let rev = match asked.commit() {
                Some(rev) => rev.to_owned(),
                None => crate::checks::default_at(&root, factory.branch)?,
            };
            let mut store = open_store(state_dir, now)?;
            out.show(&crate::checks::checks_at(
                &mut store,
                &root,
                &rev,
                factory.stack_gates,
            )?)
        }
        Command::SuperviseJob { folder, detached } => Ok(os::supervise_job(folder, *detached)?),
        Command::HoldForProcess { process, since_ms } => {
            crate::job::hold_while_it_runs(*process, Timestamp::from_millisecond(*since_ms)?);
            Ok(())
        }
        Command::RepoChecks(asked) => out.show(&asked.listing(Some(state_dir))?),
        Command::HarnessAnything => out.show_if_still_reading(&HARNESS_ANYTHING),
        Command::TryChecks(asked) => {
            return crate::try_checks::execute(asked, state_dir, clock, memory_reserve, out);
        }
        Command::Remove(asked) => {
            let factory = crate::removal::OfTheFactory::default();
            return crate::removal::remove(asked, Some(state_dir), factory, now, out);
        }
        Command::AnswerUpdate(asked) => out.show(&crate::update::ReleaseAnswer::to(asked)?),
        Command::Setup(_) => {
            anyhow::bail!("setup is answered before the state is opened")
        }
        Command::WfToml => out.show(&crate::wf_toml::HowToWriteIt::shown()),
        Command::WriteLauncher(asked) => out.show(&crate::install::write_pinned_launcher(asked)?),
        Command::WriteCrate(asked) => out.show(&crate::install::write_crate_for_the_file(asked)?),
        Command::Cache(CacheCommand::Serve) => crate::cache_view::serve(state_dir),
        Command::Cache(command) => {
            let mut store = open_store(state_dir, now)?;
            crate::cache_view::execute(command, &mut store, out)
        }
        Command::Scratch(command) => crate::scratch::execute(command, state_dir, now, out),
        Command::Changes { after } => out.show(&crate::changes::after(*after)),
        Command::Machine(command) => {
            let machine_file = factory
                .machine_file
                .context("the caller names no file that holds this machine's limits")?;
            crate::machine_limits::execute(
                command,
                machine_file,
                state_dir,
                now,
                (
                    memory_reserve,
                    factory.slot_limits.cloned().unwrap_or_default(),
                ),
                acting,
                out,
            )
        }
        Command::Machines => out.show(&Diagrams(
            machines::diagrams()
                .into_iter()
                .map(|(name, mermaid)| Diagram { name, mermaid })
                .collect(),
        )),
        Command::Log(LogAsked {
            name,
            unit,
            job,
            since,
            level,
            limit,
            sql,
            tables,
        }) => {
            if let Some(name) = tables {
                return show_tables(name.as_deref(), state_dir, out).map(|()| ExitCode::SUCCESS);
            }
            let filter = logdb::Filter {
                name: name.clone(),
                unit: unit
                    .as_ref()
                    .map(|unit| call.unit(unit).map(|id| id.0))
                    .transpose()?,
                job: *job,
                since_micros: None,
                until_micros: None,
                level: *level,
                limit: *limit,
            };
            show_log(filter, *since, sql.as_deref(), state_dir, now, out)
        }
        Command::Report(ReportCommand::Tools(asked)) => out.show(&if asked.of_transcripts() {
            tools_in_transcripts(Some(state_dir), asked, now)?
        } else {
            tools_in_log(state_dir, asked, now)?
        }),
        Command::Report(ReportCommand::ServedTools(asked)) => {
            show_served_tools(asked, state_dir, now, out)
        }
        Command::Report(ReportCommand::Decisions(asked)) => {
            show_decisions(asked, state_dir, now, out)
        }
        Command::Report(ReportCommand::Instructions(asked)) => {
            show_instructions(Some(state_dir), asked, now, out)
        }
        Command::Report(ReportCommand::HeavyCommands(asked)) => show_heavy_commands(
            Some(state_dir),
            asked,
            &crate::report::heavy_commands::Offered::by_no_factory(),
            now,
            out,
        ),
        Command::StateDir => out.show(&StateDir {
            state_dir: state_dir.to_path_buf(),
        }),
        Command::Find { words, place } => find(&words.join(" "), *place, call),
        Command::Tracker(command) => return execute_tracker(command, call),
        Command::Submit {
            outcome,
            report,
            finding,
            unit,
            attempt,
            effect,
        } => {
            let (Some(unit), Some(attempt), Some(effect)) = (unit, attempt, effect) else {
                anyhow::bail!(
                    "submit is run by a session the harness started: WF_UNIT, WF_ATTEMPT and WF_EFFECT are not all set"
                );
            };
            let submission = Submission {
                unit: UnitId(*unit),
                attempt: *attempt,
                effect: *effect,
                outcome: outcome.submitted(),
                report: report.as_deref(),
                findings: finding,
            };
            submit(submission, state_dir, now, out)
        }
    };
    shown.map(|()| ExitCode::SUCCESS)
}

#[derive(Clone, Copy)]
struct Call<'a> {
    state_dir: &'a Path,
    now: Timestamp,
    factory: &'a FactoryKnows<'a>,
    acting: &'a Acting,
    out: Output,
}

impl Call<'_> {
    fn unit(self, name: &UnitName) -> anyhow::Result<UnitId> {
        match name.id() {
            Some(id) => Ok(id),
            None => self.reading(|tracker, repositories| name.unit(tracker, repositories)),
        }
    }

    fn units(self, names: &[UnitName]) -> anyhow::Result<Vec<UnitId>> {
        names.iter().map(|name| self.unit(name)).collect()
    }

    fn on(self, needed: &Needed) -> anyhow::Result<On> {
        match needed {
            Needed::Unit(name) if name.is_any_key() => self.unit(name).map(On::Unit).context(
                "this is no question (q:NAME), probe (probe:NAME:ARG) or time (after:TIME), so it was read as a unit's key",
            ),
            Needed::Unit(name) => self.unit(name).map(On::Unit),
            Needed::Thing(on) => Ok(on.clone()),
        }
    }

    fn needed(self, needs: &[Needed]) -> anyhow::Result<Vec<On>> {
        needs.iter().map(|needed| self.on(needed)).collect()
    }

    fn unit_or_issue(self, name: &UnitName) -> anyhow::Result<UnitOrIssue> {
        self.reading(|tracker, repositories| name.unit_or_issue(tracker, repositories))
    }

    fn issue_key(self, name: &UnitName) -> anyhow::Result<String> {
        self.reading(|tracker, repositories| name.issue_key(tracker, repositories))
    }

    fn reading<T>(
        self,
        read: impl FnOnce(&Tracker<'_>, Repositories<'_>) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let root = crate::logging::git_toplevel();
        let issue_queues: Vec<_> = self
            .factory
            .lane_kinds
            .iter()
            .filter_map(lane::LaneKind::issue_queue)
            .collect();
        let mut store = open_store(self.state_dir, self.now)?;
        read(
            &Tracker::new(&mut store),
            Repositories {
                issue_queues: &issue_queues,
                root: root.as_deref(),
            },
        )
    }

    fn tracker<T>(
        self,
        work: impl FnOnce(&mut Tracker<'_>) -> Result<T, tracker::Error>,
    ) -> anyhow::Result<T> {
        self.tracker_as(&Acting::default(), work)
    }

    fn acting_tracker<T>(
        self,
        work: impl FnOnce(&mut Tracker<'_>) -> Result<T, tracker::Error>,
    ) -> anyhow::Result<T> {
        self.tracker_as(self.acting, work)
    }

    fn tracker_as<T>(
        self,
        acting: &Acting,
        work: impl FnOnce(&mut Tracker<'_>) -> Result<T, tracker::Error>,
    ) -> anyhow::Result<T> {
        let mut store = open_store(self.state_dir, self.now)?;
        Ok(work(&mut Tracker::new(&mut store).acting(acting))?)
    }
}

#[derive(Serialize)]
pub(crate) struct Skill {
    skill: &'static str,
}

pub(crate) const HARNESS_ANYTHING: Skill = Skill {
    skill: include_str!("../../../.agents/skills/harness-anything/SKILL.md"),
};

impl Render for Skill {
    fn human(&self) -> String {
        self.skill.to_owned()
    }
}

#[derive(Debug, Serialize)]
struct StateDir {
    state_dir: PathBuf,
}

impl Render for StateDir {
    fn human(&self) -> String {
        self.state_dir.display().to_string()
    }
}

#[derive(Debug, Serialize)]
struct Diagram {
    name: &'static str,
    mermaid: String,
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Diagrams(Vec<Diagram>);

impl Render for Diagrams {
    fn human(&self) -> String {
        self.0
            .iter()
            .map(|diagram| format!("%% {}\n{}", diagram.name, diagram.mermaid))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

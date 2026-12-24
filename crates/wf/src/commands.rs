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
use tracker::{Acting, Tracker, UnitId};

use crate::cli::{Command, ReportCommand};
use crate::output::{Output, Render};
use log::show_log;
use reports::{show_decisions, tools_in_log};
use submit::{Submission, submit};
use tracker_command::execute_tracker;

pub use log::since_micros;
pub use open_store::{DATABASE_FILE, open_store, open_store_to_move_the_run};
pub use reports::tools_in_transcripts;
pub(crate) use submit::{Submitted, SubmittedQuestion};
pub use table::table;
pub use tracker_command::PLAIN_WF_RUNS_NO_PROBES;

#[derive(Debug, Clone, Copy, Default)]
pub struct FactoryKnows<'a> {
    pub branch: Option<&'a str>,
    pub probes: Option<&'a [String]>,
    pub drafts: Option<&'a lane::Drafts>,
    pub issue_kinds: &'a [String],
    pub lane_kinds: &'a [lane::LaneKind],
    pub expects: Option<&'a std::collections::BTreeMap<String, SignedDuration>>,
    pub kinds: Option<&'a [String]>,
    pub undoes_with: Option<&'a str>,
    pub names_within: Option<crate::room::NamesFactoriesWithin>,
    pub machine_file: Option<&'a Path>,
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
    let shown = match command {
        Command::Job(job) => {
            let names_within = factory.names_within;
            return crate::job::execute(job, state_dir, clock, memory_reserve, names_within, out);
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
            out.show(&crate::checks::checks_at(&mut store, &root, &rev)?)
        }
        Command::Cache(command) => {
            let mut store = open_store(state_dir, now)?;
            crate::cache_view::execute(command, &mut store, out)
        }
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
                memory_reserve,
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
        Command::Log {
            name,
            unit,
            job,
            since,
            level,
            limit,
            sql,
        } => {
            let filter = logdb::Filter {
                name: name.clone(),
                unit: *unit,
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
        Command::Report(ReportCommand::Decisions(asked)) => {
            show_decisions(asked, state_dir, now, out)
        }
        Command::StateDir => out.show(&StateDir {
            state_dir: state_dir.to_path_buf(),
        }),
        Command::Tracker(command) => execute_tracker(
            command,
            Call {
                state_dir,
                now,
                factory,
                acting,
                out,
            },
        ),
        Command::Submit {
            outcome,
            report,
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
                report,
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

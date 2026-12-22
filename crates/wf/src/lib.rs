#![deny(clippy::print_stdout, clippy::print_stderr)]

mod awake;
mod cache_view;
mod checks;
mod cli;
mod commands;
mod factory;
mod hand;
mod install;
mod issue_needs;
mod job;
mod logging;
mod mcp;
mod output;
mod owner_take;
pub mod report;
mod room;
mod run_image;
mod schedule;
mod stack_lander;
mod status;
mod up;
mod usage;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;

use crate::cli::{Cli, Global};
use crate::output::Output;

pub use crate::checks::ChecksAt;
pub use crate::cli::parse_report_window;
pub use crate::commands::{DATABASE_FILE, PLAIN_WF_RUNS_NO_PROBES, since_micros, table};
pub use crate::factory::{DEFAULT_MODEL, Factory, SystemClock};
pub use crate::hand::Hand;
pub use crate::logging::log_path;
pub use crate::mcp::{Checkout, JobTarget, SessionTool, ToolFn, ToolScope};
pub use crate::schedule::{CommandFn, EveryFn, PROBES_FUNCTION};
pub use anyhow;
pub use cache::{
    COPIED_KEY_FILE, Cache, Entry, Error as CacheError, Got, Hit, Input, InputKind, Key,
    KeyBuilder, Trust, Writer,
};
pub use clap;
pub use jiff::{SignedDuration, Timestamp};
pub use jobs::JobId;
pub use lane::{
    Ask, BaseMoved, Build, Built, BuiltEntry, CONFLICT_ROUNDS, Candidate, Check, Checked,
    ClaudeCode, Codex, Cx, FailedAt, FailureNames, Findings, GITHUB_KEY_PREFIX, Gathered, Gh,
    HandedOff, HoldsFn, HowItRan, Issue, IssueQueue, IssueRef, Issues, Judged, KEPT_DIR, Keeps,
    Keyed, Landed, Lander, LaneKind, ListedIssues, MayChange, Measured, MergeMethod, Merges,
    NOT_THE_FACTORYS_WORDS, ONLY_MAY_RUN_DIFFERS, Outcome, Pause, PermissionMode, Placed, Plan,
    Prepare, PrepareTree, PreviousAttempt, PreviousRefusal, Program, PullRequest, QUEUE_KIND, Ran,
    Rebase, RedAtBase, Refusal, ResolveFn, Resolver, ReviewAsk, Reviewed, Run, RunCheck,
    SHARED_SCOPE, Said, Scope, ScopeOf, Scopes, Script, SessionEnv, SessionRef, SessionStart,
    Standing, Stands, Started, Stop, Take, TakeFailed, Took, ToolCall, ToolError, Transcript,
    Trusted, Verdict, Wait, WhenRedAtBase, Woke, WordsFrom, Worker, WorkerChoice, Workspace,
    issue_in_output, issue_key, parse_issue,
};
pub use machines::unit::{Event as UnitEvent, State as UnitState};
pub use os::executable;
pub use serde_json::{Value, json};
pub use tracker::Wait as TakeWait;
pub use tracker::{
    Answer, CandidateId, Cause, CheckVerdict, Child, CommitTree, Ensured, FACTORY_ACTOR,
    LabelFilter, LatestCheck, NewUnit, On, Outside, Parent, PayloadMisfit, QuestionId,
    QuestionOption, QuestionRef, Reply, Tracker, Transition, Unit, UnitId,
};
pub use tracker::{EndedAttempt, Tried};
pub use tracker::{NewsKind, Tier};
pub use tracker::{ProbeFn, Probing};

pub fn plain_main() -> ExitCode {
    let cli = Cli::parse();
    let acting = match cli.acting() {
        Ok(acting) => acting,
        Err(refused) => return exit_code(Err(refused)),
    };
    exit_code(run(
        &cli.global,
        cli.command.name(),
        |state_dir, clock, out| {
            commands::execute(
                &cli.command,
                state_dir,
                clock,
                jobs::DEFAULT_MEMORY_RESERVE,
                &commands::FactoryKnows::default(),
                &acting,
                out,
            )
        },
    ))
}

pub fn add_unit(state_dir: &Path, title: &str, body: &str, kind: &str) -> anyhow::Result<i64> {
    std::fs::create_dir_all(state_dir)?;
    let now = now();
    let mut store = commands::open_store(state_dir, now)?;
    Ok(tracker::Tracker::new(&mut store)
        .add(title, body, kind, now)?
        .0)
}

pub fn ensure_unit(state_dir: &Path, key: &str, new: &NewUnit<'_>) -> anyhow::Result<Ensured> {
    std::fs::create_dir_all(state_dir)?;
    let now = now();
    let mut store = commands::open_store(state_dir, now)?;
    Ok(tracker::Tracker::new(&mut store).ensure(key, new, now)?)
}

pub const COULD_NOT_RUN: u8 = 75;

#[derive(Debug, thiserror::Error)]
pub enum ExitWith {
    #[error("the command it ran exited with {0}")]
    Status(u8),
    #[error("{0:#}")]
    CouldNotRun(anyhow::Error),
}

fn exit_code(result: anyhow::Result<ExitCode>) -> ExitCode {
    match result {
        Ok(code) => code,
        Err(error) => match error.downcast_ref::<ExitWith>() {
            Some(ExitWith::Status(status)) => ExitCode::from(*status),
            Some(ExitWith::CouldNotRun(_)) => {
                output::error(&error);
                ExitCode::from(COULD_NOT_RUN)
            }
            None => {
                output::error(&error);
                ExitCode::FAILURE
            }
        },
    }
}

struct Underway {
    state_dir: PathBuf,
    now: Timestamp,
    _log: logging::LogGuard,
}

fn start(global: &Global) -> anyhow::Result<Underway> {
    os::read_executable_at_start();
    let state_dir = logging::resolve_state_dir(global.state_dir.as_deref())?;
    let now = now();
    let invocation = uuid_v7(now).to_string();
    let log = logging::init(&state_dir, global.verbosity(), &invocation)?;
    Ok(Underway {
        state_dir,
        now,
        _log: log,
    })
}

fn run(
    global: &Global,
    command: &'static str,
    execute: impl FnOnce(&Path, &dyn Fn() -> Timestamp, Output) -> anyhow::Result<ExitCode>,
) -> anyhow::Result<ExitCode> {
    run_underway(&start(global)?, global, command, execute)
}

fn run_factory_command(
    global: &Global,
    execute: impl FnOnce(&Path, &dyn Fn() -> Timestamp, Output) -> anyhow::Result<ExitCode>,
) -> anyhow::Result<ExitCode> {
    let underway = start(global).map_err(ExitWith::CouldNotRun)?;
    run_underway(&underway, global, "factory", execute)
}

fn run_underway(
    underway: &Underway,
    global: &Global,
    command: &'static str,
    execute: impl FnOnce(&Path, &dyn Fn() -> Timestamp, Output) -> anyhow::Result<ExitCode>,
) -> anyhow::Result<ExitCode> {
    let span = tracing::info_span!("cmd", command);
    let result = span.in_scope(|| {
        let out = Output { json: global.json };
        let result = execute(&underway.state_dir, &clock_after(underway.now), out);
        match &result {
            Ok(code) => {
                tracing::debug!(name: "cmd.end", ok = true, exit = format!("{code:?}"), "cmd.end");
            }
            Err(error) => {
                tracing::debug!(name: "cmd.end", ok = false, error = format!("{error:#}"), "cmd.end");
            }
        }
        result
    });
    drop(span);
    result
}

#[expect(
    clippy::disallowed_methods,
    reason = "the binary is the edge: it reads the clock and passes the time to everything that needs it"
)]
fn now() -> jiff::Timestamp {
    jiff::Timestamp::now()
}

#[expect(
    clippy::disallowed_methods,
    reason = "the binary is the edge: time limits are measured on the monotonic clock, which stops through a suspend"
)]
fn monotonic() -> std::time::Instant {
    std::time::Instant::now()
}

fn clock_after(first: jiff::Timestamp) -> impl Fn() -> jiff::Timestamp {
    let read = std::cell::Cell::new(false);
    move || {
        if read.replace(true) { now() } else { first }
    }
}

pub fn uuid_v7(now: jiff::Timestamp) -> uuid::Uuid {
    let seconds = u64::try_from(now.as_second()).unwrap_or(0);
    let nanos = u32::try_from(now.subsec_nanosecond()).unwrap_or(0);
    uuid::Uuid::new_v7(uuid::Timestamp::from_unix(uuid::NoContext, seconds, nanos))
}

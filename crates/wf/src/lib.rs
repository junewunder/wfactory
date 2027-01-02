#![deny(clippy::print_stdout, clippy::print_stderr)]

mod asked_for;
mod asked_review;
mod awake;
mod backup;
mod branch_fetch;
mod by_eye_page;
mod cache_view;
mod changes;
mod checked_tree;
mod checkout_files;
mod checks;
mod cli;
mod commands;
mod declared_names;
mod describe;
mod disk_usage;
mod every_machine;
mod factories_here;
mod factory;
mod failed_before;
mod file_trust;
pub mod first_look;
pub mod guard;
mod hand;
mod harness_anything;
pub mod hook;
mod hosts;
mod html_page;
mod install;
mod instructions_conflicts;
mod instructions_needed;
mod instructions_view;
mod issue_needs;
mod job;
mod job_run;
mod job_variables;
mod jobs_heard;
mod kept_answers;
pub mod last_look;
mod like;
mod lines_named;
mod logging;
mod machine_limits;
mod mcp;
mod meant;
mod merging;
mod move_back;
mod needed_checks;
mod new_crate;
mod new_tests;
mod no_state;
mod on_a_copy;
mod on_machine;
mod opened;
mod output;
mod own_build;
mod own_harness;
mod owner_take;
#[cfg(test)]
mod page_names;
mod panics;
mod person_command;
mod pinned_version;
mod removal;
mod repo_checks_view;
pub mod report;
mod restore;
mod review_findings;
mod room;
mod room_waits;
mod run_copy;
mod run_image;
mod said_once;
mod schedule;
mod scratch;
mod script_tools;
mod session_end;
mod session_input;
mod session_server;
mod session_shown;
mod setup;
mod stack_lander;
pub mod start;
mod state_location;
mod status;
mod steps;
mod takeover;
mod tool_answer;
mod try_checks;
mod unit_name;
mod unit_stands;
mod up;
mod update;
mod usage;
mod verified;
mod way_back;
mod wf_source;
mod wf_toml;
mod why;
mod wish;

use std::path::Path;
use std::process::ExitCode;

use clap::{CommandFactory, FromArgMatches};

use crate::cli::{Cli, Command, Global, ReportCommand};
use crate::no_state::{NoState, StateDirFound, WhereNoStateIs};
use crate::output::Output;

pub use crate::asked_review::FreshReviewer;
pub use crate::backup::KEPT_REFS;
pub use crate::checked_tree::{TreeChecked, TreeToCheck, TreeVerdict};
pub use crate::checks::{ChecksAt, LatestOperatorCheck, LatestStackGate};
pub use crate::cli::parse_report_window;
pub use crate::commands::{DATABASE_FILE, PLAIN_WF_RUNS_NO_PROBES, since_micros, table};
pub use crate::declared_names::DeclaredNames;
pub use crate::factory::{
    DEFAULT_MODEL, Factory, GivesGuides, Rehearsed, SET_BY_AN_AGENT_APP, Stage, SystemClock,
    set_by_an_agent_app,
};
pub use crate::hand::{DefaultBranch, Hand};
pub use crate::install::{Install, MCP_SERVER, McpInstalled, without_a_sign_in};
pub use crate::job_variables::JobVariables;
pub use crate::kept_answers::KeptAnswers;
pub use crate::lines_named::{LinesNamed, TellsOfLines};
pub use crate::logging::{log_path, wait_until_logged};
pub use crate::mcp::{
    Checkout, ExplainsFailures, FailedHere, FailedRun, InParts, JobTarget, SearchesSessions,
    SessionTool, ToolFn, ToolScope, WithData, harness_tools,
};
pub use crate::new_crate::{ExampleCrate, NewCrate, WfFrom};
pub use crate::on_a_copy::{CheckOnACopy, EndedOnACopy, OnACopy, SessionOnACopy};
pub use crate::own_build::KeepsCurrent;
pub use crate::own_harness::private_guides;
pub use crate::run_copy::{Holds, RunCopy};
pub use crate::schedule::{CommandFn, EveryFn, ExitCodeFn, Handler, PROBES_FUNCTION};
pub use crate::tool_answer::ANSWER_LIMIT_BYTES;
pub use crate::unit_name::UnitName;
pub use crate::verified::{CheckRecord, VerifiedHere};
pub use crate::wish::{AlreadyOpen, Wished, WishedIn, Wishes};
pub use anyhow;
pub use cache::{
    COPIED_KEY_FILE, Cache, Each, EachProblem, Entry, Error as CacheError, Got, Hit, Input,
    InputKind, Key, KeyBuilder, Trust, Writer,
};
#[doc(hidden)]
pub use checked_out;
pub use clap;
pub use jiff::{SignedDuration, Timestamp};
pub use jobs::JobId;
pub use lane::{
    AnotherApproach, AnswerPart, Ask, BaseMoved, Build, Built, BuiltEntry, CONFLICT_ROUNDS,
    COULD_NOT_RUN, CachedInput, CallRefused, Candidate, Check, CheckByEye, CheckFix, CheckTarget,
    Checked, ClaudeCode, Codex, Cx, DecidingFiles, DevServer, EachPackage, Effort, FailedAt,
    FailureNames, Findings, FixGate, FixRound, FurtherFindings, GITHUB_KEY_PREFIX, GateOrWhyNone,
    Gathered, Gh, HandedOff, HoldsFn, HowItRan, Issue, IssueHold, IssueQueue, IssueRef, Issues,
    Judged, KEPT_DIR, Keeps, Keyed, LabelsFrom, Landed, Lander, LanderOf, LaneKind, LatestCall,
    LeftToCi, ListedIssues, MOVED_BASE_ROUNDS, MadeAgain, MayChange, Measured, MergeMethod,
    MergedFiles, Merges, MustRunTests, NOT_THE_FACTORYS_WORDS, ONLY_MAY_RUN_DIFFERS,
    OpenPullRequest, OperatorCheck, Outcome, Pause, PermissionMode, Personal, Placed, Plan,
    Prepare, PrepareTree, PreviousAttempt, PreviousRefusal, Program, PullRequest, QUEUE_KIND, Ran,
    Readiness, ReadyWhen, Rebase, RedAtBase, Refusal, RefusedTry, Remedy, ResolveFn, Resolver,
    ReviewAsk, Reviewed, Run, RunCheck, SHARED_SCOPE, Said, SaidOrDid, Scope, ScopeOf, Scopes,
    Script, SessionEntry, SessionEnv, SessionRef, SessionStart, SincePass, Standing, Stands,
    Started, Starting, Stop, Submitter, Take, TakeFailed, TellsReady, Took, ToolAnswer, ToolCall,
    ToolError, Transcript, Trusted, Try, Verdict, Wait, WhatToLookAt, WhenRedAtBase, Woke,
    WordsFrom, Worker, WorkerChoice, Workspace, as_one_list, fence_around, github_repository,
    issue_in_output, issue_key, parse_issue, sent_prompt_path, shell_join,
};
pub use machines::unit::{Event as UnitEvent, State as UnitState};
pub use os::executable;
pub use proof::TestFiles;
pub use serde_json::{Value, json};
pub use store::Revision;
pub use tracker::Wait as TakeWait;
pub use tracker::{
    Answer, CandidateId, Cause, CheckVerdict, Child, CommitTree, DEEPEST_END_VALUE_LEVELS,
    EarlierText, EndValue, Ensured, FACTORY_ACTOR, FlakyTest, GithubReply, HandedValue,
    IssuePeople, LARGEST_END_VALUE_BYTES, LabelFilter, LatestCheck, NewUnit, NoVerdictRun, On,
    Outside, Parent, PayloadMisfit, QuestionId, QuestionOption, QuestionRef, QueueCap, QueueHeld,
    Reply, Sought, Tracker, Transition, Unit, UnitId, ValueMisfit, ValueRefused,
};
pub use tracker::{EndedAttempt, FiledAs, Tried};
pub use tracker::{
    Hours, Message, MessageKind, MessageOption, NewsKind, QuietHours, Replies, Tier,
};
pub use tracker::{ProbeFn, Probing, RequestedAction};

#[deprecated(note = "use LatestOperatorCheck")]
pub type LatestOwnerCheck = LatestOperatorCheck;

#[deprecated(note = "use OperatorCheck")]
pub type OwnerCheck = OperatorCheck;

#[macro_export]
macro_rules! revision {
    () => {
        $crate::Revision::of_wf($crate::checked_out::commit!())
    };
}

#[cfg(test)]
const REVISION_IN_TESTS: &str = "0123456789abcdef0123456789abcdef01234567";

pub fn plain_main(revision: Revision, gives_guides: Option<GivesGuides>) -> ExitCode {
    revision.names_this_program();
    pinned_version::names_this_program();
    let missing = logging::look_for_harness(None);
    match pinned_version::hand_over() {
        Ok(None) => {}
        Ok(Some(code)) => return code,
        Err(refused) => return exit_code(Err(refused)),
    }
    if let Some(factory) = Factory::of_this_checkouts_file() {
        return factory.giving_guides_with(gives_guides).main(revision);
    }
    let cli = match meant::matches(Cli::command(), Cli::command, std::env::args_os())
        .and_then(|matches| Cli::from_arg_matches(&matches))
    {
        Ok(cli) => cli,
        Err(error) => {
            if error.use_stderr()
                && let Some(why) = missing
            {
                output::step(&why);
            }
            error.exit()
        }
    };
    let acting = match cli.acting() {
        Ok(acting) => acting,
        Err(refused) => return exit_code(Err(refused)),
    };
    exit_code(run_as_plain_wf(&cli.global, &cli.command, &acting))
}

fn run_as_plain_wf(
    global: &Global,
    command: &Command,
    acting: &tracker::Acting,
) -> anyhow::Result<ExitCode> {
    run_command(global, command, |state_dir, clock, out| {
        commands::execute(
            command,
            state_dir,
            clock,
            jobs::DEFAULT_MEMORY_RESERVE,
            &commands::FactoryKnows {
                machine_file: Some(&jobs::machine_file()),
                ..commands::FactoryKnows::default()
            },
            acting,
            out,
        )
    })
}

pub fn add_unit(state_dir: &Path, title: &str, body: &str, kind: &str) -> anyhow::Result<i64> {
    logging::create_state_dir(state_dir)?;
    let now = now();
    let mut store = commands::open_store(state_dir, now)?;
    Ok(tracker::Tracker::new(&mut store)
        .add(title, body, kind, now)?
        .0)
}

pub fn ensure_unit(state_dir: &Path, key: &str, new: &NewUnit<'_>) -> anyhow::Result<Ensured> {
    logging::create_state_dir(state_dir)?;
    let now = now();
    let mut store = commands::open_store(state_dir, now)?;
    Ok(tracker::Tracker::new(&mut store).ensure(key, new, now)?)
}

fn exit_code(result: anyhow::Result<ExitCode>) -> ExitCode {
    exit_code_or(result, ExitCode::FAILURE)
}

fn exit_code_or(result: anyhow::Result<ExitCode>, on_error: ExitCode) -> ExitCode {
    match result {
        Ok(code) => code,
        Err(error) => {
            output::error(&error);
            if error.downcast_ref::<job_run::NotRun>().is_some() {
                ExitCode::from(job_run::NOT_RUN_EXIT)
            } else if error.downcast_ref::<NoState>().is_some() {
                ExitCode::from(no_state::NO_STATE_EXIT)
            } else {
                on_error
            }
        }
    }
}

fn run_command(
    global: &Global,
    command: &Command,
    execute: impl FnOnce(&Path, &dyn Fn() -> Timestamp, Output) -> anyhow::Result<ExitCode>,
) -> anyhow::Result<ExitCode> {
    if let Command::Report(ReportCommand::Tools(asked)) = command
        && asked.of_transcripts()
    {
        let report = commands::tools_in_transcripts(global.state_dir.as_deref(), asked, now())?;
        Output::of(global.json).show(&report)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Command::RepoChecks(asked) = command {
        Output::of(global.json).show(&asked.listing(global.state_dir.as_deref())?)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Command::HarnessAnything(asked) = command {
        harness_anything::answer(asked, Output::of(global.json))?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Command::WfToml = command {
        Output::of(global.json).show(&wf_toml::HowToWriteIt::shown())?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Command::WriteLauncher(asked) = command {
        Output::of(global.json).show(&install::write_pinned_launcher(asked)?)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Command::WriteCrate(asked) = command {
        Output::of(global.json).show(&install::write_crate_for_the_file(asked)?)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Command::AnswerUpdate(asked) = command {
        Output::of(true).show(&update::ReleaseAnswer::to(asked)?)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Command::Remove(asked) = command {
        let factory = removal::OfTheFactory::default();
        let state_dir = global.state_dir.as_deref();
        return removal::remove(asked, state_dir, factory, now(), Output::of(global.json));
    }
    if let Command::Setup(asked) = command {
        return own_harness::setup(asked, global, &own_harness::ServedBy::PlainWf);
    }
    if let Command::SuperviseJob { folder, detached } = command {
        os::supervise_job(folder, *detached)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Command::HoldForProcess { process, since_ms } = command {
        job::hold_while_it_runs(*process, Timestamp::from_millisecond(*since_ms)?);
        return Ok(ExitCode::SUCCESS);
    }
    if let Command::Report(ReportCommand::Instructions(asked)) = command {
        let out = Output::of(global.json);
        commands::show_instructions(global.state_dir.as_deref(), asked, now(), out)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Command::Report(ReportCommand::HeavyCommands(asked)) = command {
        let offered = report::heavy_commands::Offered::by_no_factory();
        return show_heavy_commands(global, asked, &offered);
    }
    run_where(command.where_no_state_is(), global, command.name(), execute)
}

fn show_heavy_commands(
    global: &Global,
    asked: &cli::HeavyCommandsAsked,
    offered: &report::heavy_commands::Offered,
) -> anyhow::Result<ExitCode> {
    let out = Output::of(global.json);
    commands::show_heavy_commands(global.state_dir.as_deref(), asked, offered, now(), out)?;
    Ok(ExitCode::SUCCESS)
}

fn run(
    global: &Global,
    command: &'static str,
    execute: impl FnOnce(&Path, &dyn Fn() -> Timestamp, Output) -> anyhow::Result<ExitCode>,
) -> anyhow::Result<ExitCode> {
    run_where(WhereNoStateIs::MakesOne, global, command, execute)
}

fn run_where(
    no_state: WhereNoStateIs,
    global: &Global,
    command: &'static str,
    execute: impl FnOnce(&Path, &dyn Fn() -> Timestamp, Output) -> anyhow::Result<ExitCode>,
) -> anyhow::Result<ExitCode> {
    let found = logging::find_state_dir(global.state_dir.as_deref())?;
    run_at(&found, no_state, global, command, execute)
}

fn run_at(
    found: &StateDirFound,
    no_state: WhereNoStateIs,
    global: &Global,
    command: &'static str,
    execute: impl FnOnce(&Path, &dyn Fn() -> Timestamp, Output) -> anyhow::Result<ExitCode>,
) -> anyhow::Result<ExitCode> {
    if let Err(refused) = found.refuse_without_state(no_state) {
        if global.json {
            Output::of(true).show(&refused.shown())?;
        }
        return Err(refused.into());
    }
    logging::create_state_dir(&found.dir)?;
    run_in(&found.dir, global, command, execute)
}

fn run_in(
    state_dir: &Path,
    global: &Global,
    command: &'static str,
    execute: impl FnOnce(&Path, &dyn Fn() -> Timestamp, Output) -> anyhow::Result<ExitCode>,
) -> anyhow::Result<ExitCode> {
    os::read_executable_at_start();
    let now = now();
    let invocation = uuid_v7(now).to_string();
    let _log = logging::init(state_dir, (global.verbosity(), command), &invocation)?;
    let span = tracing::info_span!("cmd", command);
    let result = span.in_scope(|| {
        let out = Output::of(global.json);
        let result = execute(state_dir, &clock_after(now), out);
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

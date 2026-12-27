mod chosen;
pub(crate) mod declared;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::LazyLock;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use jobs::{Job, JobId, Jobs, Policy, Request, bytes_in_words};
use lane::{HowItRan, JobNow, Judged, TrialTree};
use machines::Machine;
use repo_checks::{Kind, Script};
use serde::Serialize;

use self::chosen::{Chosen, NotTried, Wanted, place};
use crate::cli::TryChecksAsked;
use crate::commands::{open_store, table};
use crate::job::{
    Asking, JOBS_DIR, OWNER_ACTOR, ended_by_signal, ending_signals, interrupted_by, job_env,
    start_when_room,
};
use crate::job_run::{PATIENCE, POLL, first_run_need};
use crate::output::{self, Output, Render};

const LOOKS_FOR_THE_END_EVERY: SignedDuration = SignedDuration::from_millis(100);
const LOOKS_FOR_THE_END: u32 = 1200;
const A_SIGNAL_THAT_ENDED_GIT_IS_HEARD_WITHIN: Duration = Duration::from_secs(1);
const LEFT_BY_A_KILLED_RUN: &str = "the try-checks that started it was killed";
const LAST_LINES_SHOWN: usize = 10;
const COMMIT_SHOWN: usize = 12;

pub static HELP: LazyLock<String> = LazyLock::new(|| {
    format!(
        "Each command runs once as a job, one after another and waiting for room, in a new git work tree of the present commit under trials in the state directory. It sees no uncommitted or ignored file, so one that needs an install first fails here. Nothing in your checkout is changed, and the work trees are removed. Where the state directory lies inside the repository, as it does by default, a program that looks in the folders above its own, as node does for node_modules, still finds what the checkout has there.\n\nA NAME that is not the whole command must be the end of just one. A command that only a guide names counts for a NAME only where no other command fits. A command listed as not a check, since it deploys, publishes, installs or starts a server, runs only when its whole command is given, and so does nothing under --kind. A check whose kind repo-checks cannot tell is tried only by name, and so is one that a guide such as AGENTS.md discourages or that only a guide names. A recipe that needs arguments cannot be tried.\n\nIt says how each command ended, how long it took, the most memory it held and which tracked files it changed. For those that passed and changed none it prints the calls of Factory::operator_check that offer them. {}. One run is a small measurement: a build that finds a full cache takes far less than the first.\n\nCtrl-C, SIGTERM or SIGHUP stops the running job, removes its work tree, prints what was found so far and exits 128 plus the signal. What a killed run left is stopped and removed by the next try-checks. An error that is not about one command, such as no room within the wait, ends it too: it prints what was found so far, then the error, and exits 1. A work tree that cannot be removed, as when a command left a read-only folder in it, costs no result: the rest is tried, the tree is named with the reason, and it exits 1. Otherwise it exits 0 once each command was tried, however it ended.\n\nWith --json it prints one object: commit, time_limit, tried, not_tried, declare (the lines of Rust, or null), not_removed (each work tree that is left, and why), interrupted_by and stopped_by_error. In tried, result is passed, changed_files (it passed and changed tracked files), failed, past_its_limit or no_verdict.",
        declared::margins()
    )
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Passed,
    ChangedFiles,
    Failed,
    PastItsLimit,
    NoVerdict,
}

impl Outcome {
    fn in_words(self) -> &'static str {
        match self {
            Outcome::Passed => "passed",
            Outcome::ChangedFiles => "passed, but changed files",
            Outcome::Failed => "failed",
            Outcome::PastItsLimit => "ran past the limit",
            Outcome::NoVerdict => "no verdict",
        }
    }
}

#[derive(Debug, Serialize)]
struct Tried {
    command: String,
    directory: String,
    result: Outcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    why: Option<String>,
    ran_ms: i64,
    memory: Option<u64>,
    changed: Vec<String>,
    job: JobId,
    output: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_ends: Option<String>,
    #[serde(skip)]
    declare: Option<String>,
}

#[derive(Debug, Serialize)]
struct Shown {
    commit: String,
    time_limit: SignedDuration,
    tried: Vec<Tried>,
    not_tried: Vec<NotTried>,
    declare: Option<String>,
    not_removed: Vec<LeftTree>,
    interrupted_by: Option<i32>,
    stopped_by_error: Option<String>,
}

#[derive(Debug, Serialize)]
struct LeftTree {
    command: String,
    directory: String,
    tree: PathBuf,
    why: String,
}

impl LeftTree {
    fn of(script: &Script, tree: PathBuf, error: &anyhow::Error) -> LeftTree {
        LeftTree {
            command: script.command.clone(),
            directory: script.directory.clone(),
            tree,
            why: format!("{error:#}"),
        }
    }
}

#[derive(Debug)]
enum Stopped {
    BySignal(i32),
    ByError(anyhow::Error),
}

impl Stopped {
    fn why_its_job_ends(&self) -> String {
        match self {
            Stopped::BySignal(signal) => interrupted_by(*signal),
            Stopped::ByError(_) => String::from("try-checks could not follow it"),
        }
    }
}

#[derive(Debug)]
struct Trial {
    found: Result<Tried, Stopped>,
    left: Option<LeftTree>,
}

struct Trials<'a> {
    state_dir: &'a Path,
    output_dir: PathBuf,
    checkout: PathBuf,
    commit: String,
    time_limit: SignedDuration,
    memory_needed: u64,
    ended_by: Receiver<i32>,
    clock: &'a dyn Fn() -> Timestamp,
}

pub fn execute(
    asked: &TryChecksAsked,
    state_dir: &Path,
    clock: &dyn Fn() -> Timestamp,
    memory_reserve: u64,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let listing = repo_checks::list(Path::new("."))?;
    let kinds: Vec<Kind> = asked.kinds.iter().copied().map(Kind::from).collect();
    let Chosen { to_try, not_tried } = Wanted {
        names: &asked.names,
        kinds: &kinds,
        directory: asked.directory.as_deref(),
    }
    .of(&listing)?;
    let ended_by = ending_signals()?;
    let checkout = PathBuf::from(&listing.top);
    let commit = lane::Git::limited_to(lane::DEFAULT_GIT_LIMIT)
        .head(&checkout)
        .context("the commands are tried on the present commit, and there is none to check out")?;
    let output_dir = state_dir.join(JOBS_DIR);
    std::fs::create_dir_all(&output_dir)
        .with_context(|| format!("cannot create {}", output_dir.display()))?;
    let os = jobs::job_runner()?;
    let mut store = open_store(state_dir, clock())?;
    let mut jobs = Jobs::new(&mut store, &*os).with_policy(Policy {
        memory_reserve,
        machine_file: Some(jobs::machine_file()),
        ..Policy::default()
    });
    let trials = Trials {
        state_dir,
        output_dir,
        checkout,
        commit,
        time_limit: asked.time_limit,
        memory_needed: first_run_need(&os.memory_total()),
        ended_by,
        clock,
    };
    trials.clear_what_killed_runs_left(&mut jobs)?;
    let mut tried = Vec::new();
    let mut not_removed = Vec::new();
    let mut stopped = None;
    for (at, script) in to_try.iter().enumerate() {
        output::step(&format!(
            "trying {} ({} of {})",
            place(script),
            at + 1,
            to_try.len()
        ));
        let Trial { found, left } = trials.try_one(&mut jobs, script);
        not_removed.extend(left);
        match found {
            Ok(one) => tried.push(one),
            Err(why) => {
                stopped = Some(why);
                break;
            }
        }
    }
    let stopped = stopped.or_else(|| trials.ended_by.try_recv().ok().map(Stopped::BySignal));
    let every_tree_went = not_removed.is_empty();
    let lines: String = tried
        .iter()
        .filter_map(|tried| tried.declare.as_deref())
        .collect();
    out.show(&Shown {
        commit: trials.commit,
        time_limit: trials.time_limit,
        tried,
        not_tried,
        declare: Some(lines).filter(|lines| !lines.is_empty()),
        not_removed,
        interrupted_by: match &stopped {
            Some(Stopped::BySignal(signal)) => Some(*signal),
            _ => None,
        },
        stopped_by_error: match &stopped {
            Some(Stopped::ByError(error)) => Some(format!("{error:#}")),
            _ => None,
        },
    })?;
    match stopped {
        Some(Stopped::ByError(error)) => Err(error),
        Some(Stopped::BySignal(signal)) => Ok(ended_by_signal(signal)),
        None if every_tree_went => Ok(ExitCode::SUCCESS),
        None => Ok(ExitCode::FAILURE),
    }
}

impl Trials<'_> {
    fn clear_what_killed_runs_left(&self, jobs: &mut Jobs<'_>) -> anyhow::Result<()> {
        for left in TrialTree::left_by_ended_runs(self.state_dir, &self.checkout)? {
            self.end_jobs_in(jobs, &left, LEFT_BY_A_KILLED_RUN)?;
            left.remove_or_warn();
        }
        Ok(())
    }

    fn end_jobs_in(&self, jobs: &mut Jobs<'_>, tree: &TrialTree, why: &str) -> anyhow::Result<()> {
        for job in jobs.list(None)? {
            if tree.is_worked_by(&job) && !job.state.is_final() {
                self.end(jobs, job.id, why)?;
            }
        }
        Ok(())
    }

    fn stopped_by(&self, error: anyhow::Error, script: &Script) -> Stopped {
        match self
            .ended_by
            .recv_timeout(A_SIGNAL_THAT_ENDED_GIT_IS_HEARD_WITHIN)
        {
            Ok(signal) => Stopped::BySignal(signal),
            Err(_) => Stopped::ByError(error.context(format!("cannot try {}", place(script)))),
        }
    }

    fn try_one(&self, jobs: &mut Jobs<'_>, script: &Script) -> Trial {
        let before_it_began = |stopped| Trial {
            found: Err(stopped),
            left: None,
        };
        if let Ok(signal) = self.ended_by.try_recv() {
            return before_it_began(Stopped::BySignal(signal));
        }
        let tree = match TrialTree::reserve(self.state_dir, &self.checkout) {
            Ok(tree) => tree,
            Err(error) => return before_it_began(self.stopped_by(error.into(), script)),
        };
        let span = tracing::info_span!("check_trial", copy = tree.id(), check = place(script));
        let _entered = span.enter();
        let found = match self.try_in(jobs, &tree, script) {
            Ok(Ok(tried)) => Ok(tried),
            Ok(Err(signal)) => Err(Stopped::BySignal(signal)),
            Err(error) => Err(self.stopped_by(error, script)),
        };
        let dir = tree.dir();
        if let Err(stopped) = &found
            && let Err(error) = self.end_jobs_in(jobs, &tree, &stopped.why_its_job_ends())
        {
            return Trial {
                left: Some(LeftTree::of(script, dir, &error)),
                found: Err(Stopped::ByError(error)),
            };
        }
        let removed = tree.remove().map_err(anyhow::Error::from);
        Trial {
            found,
            left: removed.err().map(|error| LeftTree::of(script, dir, &error)),
        }
    }

    fn try_in(
        &self,
        jobs: &mut Jobs<'_>,
        tree: &TrialTree,
        script: &Script,
    ) -> anyhow::Result<Result<Tried, i32>> {
        tree.check_out(&self.commit)?;
        let request = Request {
            command: declared::argv(script),
            dir: tree.dir(),
            env: job_env(&[]),
            output_dir: self.output_dir.clone(),
            memory_max: None,
            memory_needed: Some(self.memory_needed),
            slots: Vec::new(),
            merge_check: false,
            stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
            time_limit: Some(self.time_limit),
            tag: None,
            sandbox: None,
        };
        let asking = Asking {
            patience: PATIENCE,
            poll: jobs::DEFAULT_ROOM_POLL,
            ended_by: &self.ended_by,
            before_each_try: &|| {},
        };
        let started = start_when_room(jobs, &request, &asking, (self.clock)(), self.clock)?;
        let job = match started {
            Ok(job) => job,
            Err(signal) => return Ok(Err(signal)),
        };
        match self.follow(jobs, job)? {
            Ok(job) => self.read(jobs, tree, script, &job).map(Ok),
            Err(signal) => Ok(Err(signal)),
        }
    }

    fn follow(&self, jobs: &mut Jobs<'_>, mut job: Job) -> anyhow::Result<Result<Job, i32>> {
        while !job.state.is_final() {
            match self.ended_by.recv_timeout(POLL.unsigned_abs()) {
                Ok(signal) => return Ok(Err(signal)),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    anyhow::bail!("the watch for signals that end a trial stopped")
                }
            }
            job = jobs.observe(job.id, (self.clock)())?;
        }
        Ok(Ok(job))
    }

    fn end(&self, jobs: &mut Jobs<'_>, id: JobId, why: &str) -> anyhow::Result<()> {
        jobs.stop_within_reach(id, OWNER_ACTOR, why, (self.clock)())?;
        for _ in 0..LOOKS_FOR_THE_END {
            if jobs.observe(id, (self.clock)())?.state.is_final() {
                return Ok(());
            }
            std::thread::sleep(LOOKS_FOR_THE_END_EVERY.unsigned_abs());
        }
        anyhow::bail!("job {id} was asked to stop and still runs: see job show {id}")
    }

    fn read(
        &self,
        jobs: &Jobs<'_>,
        tree: &TrialTree,
        script: &Script,
        job: &Job,
    ) -> anyhow::Result<Tried> {
        let changed = tree.tracked_files_changed_since(&self.commit)?;
        let JobNow::Ended {
            ran,
            judged,
            output_tail,
            ..
        } = lane::how_it_ended(jobs.store(), job)?
        else {
            anyhow::bail!("job {} ended and is told as running", job.id);
        };
        let missing = jobs::program_missing(jobs.store().sql()?, job)?;
        let (result, why) = match (missing, judged) {
            (Some(program), _) => (
                Outcome::NoVerdict,
                Some(format!(
                    "it never ran, since {program} could not be started"
                )),
            ),
            (None, Judged::Pass) if changed.is_empty() => (Outcome::Passed, None),
            (None, Judged::Pass) => (Outcome::ChangedFiles, None),
            (None, Judged::Fail { why, .. }) => (
                match ran.how {
                    HowItRan::TimedOut { .. } => Outcome::PastItsLimit,
                    _ => Outcome::Failed,
                },
                Some(why),
            ),
            (None, Judged::NoVerdict { why }) => (Outcome::NoVerdict, Some(why)),
        };
        let memory = job
            .ending
            .as_ref()
            .and_then(|ending| ending.memory_held_peak.or(ending.memory_peak));
        let took = SignedDuration::from_millis(ran.ms);
        Ok(Tried {
            command: script.command.clone(),
            directory: script.directory.clone(),
            result,
            output_ends: why.as_ref().map(|_| last_lines(&output_tail)),
            why,
            ran_ms: ran.ms,
            memory,
            changed,
            job: job.id,
            output: ran.output,
            declare: (result == Outcome::Passed)
                .then(|| declared::operator_check(script, took, memory)),
        })
    }
}

fn last_lines(output: &str) -> String {
    let lines: Vec<&str> = output.trim_end().lines().collect();
    lines[lines.len().saturating_sub(LAST_LINES_SHOWN)..].join("\n")
}

fn time_in_words(ms: i64) -> String {
    match ms / 1000 {
        0 => String::from("under 1s"),
        secs => format!("{:#}", SignedDuration::from_secs(secs)),
    }
}

impl Tried {
    fn row(&self) -> [String; 7] {
        let changed = match self.changed.len() {
            0 => String::from("none"),
            1 => String::from("1 file"),
            files => format!("{files} files"),
        };
        [
            self.command.clone(),
            self.directory.clone(),
            self.result.in_words().to_owned(),
            time_in_words(self.ran_ms),
            self.memory
                .map_or_else(|| String::from("not known"), bytes_in_words),
            changed,
            self.job.to_string(),
        ]
    }

    fn more(&self) -> Option<String> {
        let mut said = Vec::new();
        if !self.changed.is_empty() {
            said.push(format!("changed {}", self.changed.join(", ")));
        }
        if let Some(why) = &self.why {
            said.push(why.clone());
        }
        if said.is_empty() {
            return None;
        }
        let ends = match self.output_ends.as_deref() {
            None => String::new(),
            Some("") => format!(". It printed nothing to {}", self.output.display()),
            Some(ends) => format!(
                ". Its output is in {} and ends:\n{ends}",
                self.output.display()
            ),
        };
        Some(format!(
            "{} (job {}): {}{ends}",
            self.command,
            self.job,
            said.join("; ")
        ))
    }
}

impl Render for Shown {
    fn human(&self) -> String {
        let commit = self.commit.get(..COMMIT_SHOWN).unwrap_or(&self.commit);
        let mut parts = Vec::new();
        if !self.tried.is_empty() {
            let heads = [
                "COMMAND",
                "DIRECTORY",
                "RESULT",
                "TIME",
                "MEMORY",
                "CHANGED",
                "JOB",
            ]
            .map(String::from);
            let rows: Vec<_> = std::iter::once(heads)
                .chain(self.tried.iter().map(Tried::row))
                .collect();
            parts.push(format!(
                "Tried at {commit}, each in a work tree of its own and stopped at {:#}:\n{}",
                self.time_limit,
                table(&rows)
            ));
        }
        parts.extend(self.tried.iter().filter_map(Tried::more));
        parts.extend(self.not_tried.iter().map(|not| {
            format!(
                "Not tried: {} in {}: {}",
                not.command, not.directory, not.why
            )
        }));
        parts.extend(self.not_removed.iter().map(|left| {
            format!(
                "The work tree of {} in {} is left at {}: {}. The next try-checks tries again to remove it",
                left.command,
                left.directory,
                left.tree.display(),
                left.why
            )
        }));
        if self.stopped_by_error.is_some() {
            parts.push(String::from(
                "An error ended it, and what is not listed was not tried",
            ));
        }
        if let Some(signal) = self.interrupted_by {
            parts.push(format!(
                "Signal {signal} ended it: nothing of it still runs, and what is not listed was not tried"
            ));
        }
        parts.push(match &self.declare {
            None => String::from(
                "Nothing passed without changing a tracked file, so there is no check to declare",
            ),
            Some(lines) => format!(
                "To offer those that passed and changed no tracked file, add these calls to the factory's Factory::new. {}.\n\n{lines}",
                declared::margins()
            ),
        });
        parts.join("\n\n")
    }
}

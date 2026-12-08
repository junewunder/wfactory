#![deny(clippy::print_stdout, clippy::print_stderr)]

mod check;
mod claude;
mod clock;
mod error;
mod git;
mod hand_off;
mod journal;
mod land;
mod run;
mod script;
mod session;
mod submit;
mod wait;
mod work;
mod workspace;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use jiff::SignedDuration;
use os::Os;
use store::Store;
use tracker::{Claim, Task, TaskId};

pub use crate::check::{
    Check, Checked, Findings, Judged, NO_CHECKS, NOT_AT_CANDIDATE, Verdict, verdict_of,
};
pub use crate::claude::{ClaudeCode, parse_stream_json};
pub use crate::clock::{Clock, OnSleep, VirtualClock};
pub use crate::error::Error;
pub use crate::git::GitError;
pub use crate::hand_off::HandedOff;
pub use crate::land::{LAND_ROUNDS, Landed, MOVED_WITHOUT_LANDING_CHECK, Refusal};
pub use crate::run::{Settle, Settled, run, settle_of};
pub use crate::script::Script;
pub use crate::session::{
    Ask, Candidate, FOOTER, PROMPTS_DIR, Said, SessionEnv, ToolCall, Transcript, WF_PROMPT_FILE,
    WF_SUBMIT, Worker, prompt_with_footer, shell_join,
};
pub use crate::submit::{Submitted, submit};
pub use crate::work::{
    CLAIM_NOT_LIVE, LANES_DIR, Mode, NameGuard, Programs, StepTag, Tidied, hold_name, tidy, work,
    work_tree_of,
};
pub use crate::workspace::Workspace;

pub const LANE_ACTOR: &str = "lane";
pub const WORK_DIR: &str = "work";
pub const JOBS_DIR: &str = "jobs";
pub const DEFAULT_LEASE_TTL: SignedDuration = SignedDuration::from_mins(30);
pub const DEFAULT_POLL: SignedDuration = SignedDuration::from_secs(1);
pub const DEFAULT_STOP_TIMEOUT: Duration = Duration::from_secs(10);
pub const DEFAULT_GIT_LIMIT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    pub root: PathBuf,
    pub remote: String,
    pub branch: String,
}

impl Repo {
    pub fn new(root: impl Into<PathBuf>) -> Repo {
        Repo {
            root: root.into(),
            remote: String::from("origin"),
            branch: String::from("main"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub holder: String,
    pub lease_ttl: SignedDuration,
    pub poll: SignedDuration,
    pub submit_command: Vec<String>,
    pub stop_timeout: Duration,
    pub git_limit: Duration,
    pub max_attempts: u32,
    pub max_refusals: u32,
    pub max_put_backs: u32,
    pub queue_cap: u32,
}

impl Settings {
    pub fn new(holder: impl Into<String>, submit_command: Vec<String>) -> Settings {
        Settings {
            holder: holder.into(),
            lease_ttl: DEFAULT_LEASE_TTL,
            poll: DEFAULT_POLL,
            submit_command,
            stop_timeout: DEFAULT_STOP_TIMEOUT,
            git_limit: DEFAULT_GIT_LIMIT,
            max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
            max_refusals: tracker::DEFAULT_MAX_REFUSALS,
            max_put_backs: tracker::DEFAULT_MAX_PUT_BACKS,
            queue_cap: tracker::DEFAULT_QUEUE_CAP,
        }
    }
}

pub struct Setup<'a> {
    pub store: &'a mut Store,
    pub os: &'a dyn Os,
    pub clock: &'a dyn Clock,
    pub worker: &'a dyn Worker,
    pub repo: Repo,
    pub state_dir: PathBuf,
    pub settings: Settings,
    pub passed_env: BTreeMap<String, String>,
}

pub type Program = fn(&mut Cx<'_>, &Task) -> Result<Outcome, Stop>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Landed(Landed),
    HandedOff(HandedOff),
    HandedBack { why: String },
    Cant { why: String },
    Needs { question: String },
}

#[derive(Debug, thiserror::Error)]
pub enum Stop {
    #[error("the claim on this task was lost")]
    ClaimLost,
    #[error(
        "step {seq} diverged from the journal: the journal has {journal}, the program asked for {program}"
    )]
    Diverged {
        seq: u32,
        journal: String,
        program: String,
    },
    #[error("no program for kind {kind}")]
    NoProgram { kind: String },
    #[error(transparent)]
    Broken(Error),
}

impl From<Error> for Stop {
    fn from(error: Error) -> Stop {
        Stop::Broken(error)
    }
}

impl Stop {
    fn from_fence(error: tracker::Error) -> Stop {
        match error {
            tracker::Error::Stale { .. } | tracker::Error::LeaseLapsed { .. } => Stop::ClaimLost,
            other => Stop::Broken(Error::Tracker(other)),
        }
    }
}

pub struct Cx<'a> {
    store: &'a mut Store,
    os: &'a dyn Os,
    clock: &'a dyn Clock,
    worker: &'a dyn Worker,
    repo: &'a Repo,
    state_dir: &'a PathBuf,
    settings: &'a Settings,
    passed_env: &'a BTreeMap<String, String>,
    task: Task,
    attempt: u32,
    next_seq: u32,
}

impl<'a> Cx<'a> {
    pub fn new(setup: &'a mut Setup<'_>, claim: &Claim) -> Cx<'a> {
        Cx {
            store: &mut *setup.store,
            os: setup.os,
            clock: setup.clock,
            worker: setup.worker,
            repo: &setup.repo,
            state_dir: &setup.state_dir,
            settings: &setup.settings,
            passed_env: &setup.passed_env,
            task: claim.task.clone(),
            attempt: claim.attempt,
            next_seq: 0,
        }
    }

    pub fn task(&self) -> TaskId {
        self.task.id
    }

    pub fn attempt(&self) -> u32 {
        self.attempt
    }

    fn git(&self) -> git::Git {
        git::Git {
            limit: self.settings.git_limit,
        }
    }

    fn tag(&self, seq: u32) -> String {
        format!("t{}.a{}.s{seq}", self.task.id, self.attempt)
    }
}

pub fn work_tree(state_dir: &std::path::Path, task: TaskId, attempt: u32) -> PathBuf {
    state_dir
        .join(WORK_DIR)
        .join(format!("task-{task}-a{attempt}"))
}

pub fn task_branch(task: TaskId) -> String {
    format!("wf/task-{task}")
}

pub const CANDIDATE_REFS: &str = "refs/wf/candidate/";

pub fn candidate_ref(task: TaskId, attempt: u32) -> String {
    format!("{CANDIDATE_REFS}t{task}.a{attempt}")
}

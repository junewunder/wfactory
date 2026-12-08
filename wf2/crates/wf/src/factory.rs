use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use clap::{CommandFactory, FromArgMatches};
use jiff::{SignedDuration, Timestamp};
use lane::{
    ClaudeCode, Clock, DEFAULT_LEASE_TTL, Mode, Program, Programs, Repo, Settings, Settled, Setup,
    Worker,
};
use os::Systemd;
use serde::Serialize;

use crate::cli::{FactoryCli, FactoryCommand, LaneArgs};
use crate::commands::open_store;
use crate::output::{Output, Render};

pub const DEFAULT_MODEL: &str = "sonnet";

pub struct Factory {
    name: String,
    programs: Programs,
    worker: Box<dyn Worker>,
    remote: String,
    branch: String,
    max_attempts: u32,
    lease: SignedDuration,
}

impl Factory {
    pub fn new(name: &str) -> Factory {
        Factory {
            name: name.to_owned(),
            programs: Programs::new(),
            worker: Box::new(ClaudeCode::new(DEFAULT_MODEL)),
            remote: String::from("origin"),
            branch: String::from("main"),
            max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
            lease: DEFAULT_LEASE_TTL,
        }
    }

    pub fn program(mut self, kind: &str, program: Program) -> Factory {
        self.programs.insert(kind, program);
        self
    }

    pub fn worker(mut self, worker: impl Worker + 'static) -> Factory {
        self.worker = Box::new(worker);
        self
    }

    pub fn remote(mut self, remote: &str, branch: &str) -> Factory {
        self.remote = remote.to_owned();
        self.branch = branch.to_owned();
        self
    }

    pub fn max_attempts(mut self, n: u32) -> Factory {
        self.max_attempts = n;
        self
    }

    pub fn lease(mut self, ttl: SignedDuration) -> Factory {
        self.lease = ttl;
        self
    }

    pub fn main(self) -> ExitCode {
        let kinds: Vec<&str> = self.programs.kinds().collect();
        let about = format!(
            "{}: a factory on wfactory 2, working tasks of kind {}",
            self.name,
            kinds.join(", ")
        );
        let matches = FactoryCli::command()
            .name(self.name.clone())
            .about(about)
            .get_matches();
        let cli = match FactoryCli::from_arg_matches(&matches) {
            Ok(cli) => cli,
            Err(error) => error.exit(),
        };
        let ran = match &cli.command {
            FactoryCommand::Wf(command) => {
                crate::run(&cli.global, command.name(), |state_dir, clock, out| {
                    crate::commands::execute(command, state_dir, clock, out)
                })
            }
            FactoryCommand::Lane(args) => crate::run(&cli.global, "lane", |state_dir, _, out| {
                self.lane(args, state_dir, out)
            }),
        };
        crate::exit_code(ran)
    }

    fn lane(&self, args: &LaneArgs, state_dir: &Path, out: Output) -> anyhow::Result<ExitCode> {
        let _name = lane::hold_name(state_dir, &args.name)?;
        let root = crate::logging::git_toplevel().context(
            "a lane works the git checkout it runs in, and this directory is not in one",
        )?;
        let exe = std::env::current_exe().context("cannot find this executable's path")?;
        let submit = vec![exe.to_string_lossy().into_owned(), String::from("submit")];
        let settings = Settings {
            lease_ttl: self.lease,
            max_attempts: self.max_attempts,
            ..Settings::new(args.name.as_str(), submit)
        };
        let os = Systemd::new();
        let clock = SystemClock;
        let mut store = open_store(state_dir, clock.now())?;
        let mut setup = Setup {
            store: &mut store,
            os: &os,
            clock: &clock,
            worker: &*self.worker,
            repo: Repo {
                root,
                remote: self.remote.clone(),
                branch: self.branch.clone(),
            },
            state_dir: state_dir.to_path_buf(),
            settings,
            passed_env: crate::job::job_env(&[]),
        };
        loop {
            let settled = lane::work(&mut setup, &self.programs, Mode::Once)?;
            for one in &settled {
                out.show(&SettledLine::from(one))?;
            }
            if args.once || (settled.is_empty() && args.until_empty) {
                return Ok(ExitCode::SUCCESS);
            }
            if settled.is_empty() {
                clock.sleep(args.idle);
            }
        }
    }
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        crate::now()
    }

    fn sleep(&self, duration: SignedDuration) {
        std::thread::sleep(duration.unsigned_abs());
    }
}

#[derive(Debug, Serialize)]
struct SettledLine {
    task: i64,
    attempt: u32,
    outcome: &'static str,
    note: String,
}

impl From<&Settled> for SettledLine {
    fn from(settled: &Settled) -> SettledLine {
        let note = match (&settled.settle, &settled.wrote) {
            (_, Err(error)) => format!("not recorded: {error}"),
            (lane::Settle::Finish { note } | lane::Settle::HandedOff { note }, _) => note.clone(),
            (lane::Settle::Release { reason } | lane::Settle::Escalate { reason }, _) => {
                reason.clone()
            }
            (lane::Settle::Nothing, _) => String::from("the claim was lost"),
        };
        SettledLine {
            task: settled.task.0,
            attempt: settled.attempt,
            outcome: settled.outcome_name(),
            note,
        }
    }
}

impl Render for SettledLine {
    fn human(&self) -> String {
        format!(
            "task {} at attempt {}: {}: {}",
            self.task, self.attempt, self.outcome, self.note
        )
    }
}

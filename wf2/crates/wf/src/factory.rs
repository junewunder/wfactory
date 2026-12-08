use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use clap::{CommandFactory, FromArgMatches};
use jiff::{SignedDuration, Timestamp};
use lane::{
    ClaudeCode, Clock, DEFAULT_LEASE_TTL, Lander, LanderSettled, Mode, Prepare, Program, Programs,
    Repo, Settings, Settled, Setup, Worker,
};
use os::Systemd;
use serde::Serialize;

use crate::cli::{FactoryCli, FactoryCommand, LanderArgs, LaneArgs, McpArgs};
use crate::commands::open_store;
use crate::mcp::{Server, SessionTool, check_tool_names};
use crate::output::{Output, Render};

pub const DEFAULT_MODEL: &str = "sonnet";

pub struct Factory {
    name: String,
    programs: Programs,
    worker: Box<dyn Worker>,
    remote: String,
    branch: String,
    max_attempts: u32,
    max_refusals: u32,
    queue_cap: u32,
    lease: SignedDuration,
    lander: Lander,
    session_tools: bool,
    tools: Vec<SessionTool>,
    env: Vec<(String, String)>,
    lane_dirs: Vec<String>,
    prepare: Option<Prepare>,
}

pub const KEPT_DIR: &str = "kept";

pub fn kept_dir(state_dir: &Path, holder: &str, key: &str) -> PathBuf {
    state_dir
        .join(KEPT_DIR)
        .join(holder)
        .join(key.to_lowercase())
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
            max_refusals: tracker::DEFAULT_MAX_REFUSALS,
            queue_cap: tracker::DEFAULT_QUEUE_CAP,
            lease: DEFAULT_LEASE_TTL,
            lander: lane::serial,
            session_tools: true,
            tools: Vec::new(),
            env: Vec::new(),
            lane_dirs: Vec::new(),
            prepare: None,
        }
    }

    pub fn session_tools(mut self, served: bool) -> Factory {
        self.session_tools = served;
        self
    }

    pub fn tool(mut self, tool: SessionTool) -> Factory {
        self.tools.push(tool);
        self
    }

    pub fn env(mut self, key: &str, value: &str) -> Factory {
        self.env.push((key.to_owned(), value.to_owned()));
        self
    }

    pub fn lane_dir_env(mut self, key: &str) -> Factory {
        self.lane_dirs.push(key.to_owned());
        self
    }

    pub fn prepare(mut self, prepare: Prepare) -> Factory {
        self.prepare = Some(prepare);
        self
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

    pub fn max_refusals(mut self, n: u32) -> Factory {
        self.max_refusals = n;
        self
    }

    pub fn queue_cap(mut self, n: u32) -> Factory {
        self.queue_cap = n;
        self
    }

    pub fn lander(mut self, lander: Lander) -> Factory {
        self.lander = lander;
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
            FactoryCommand::Mcp(args) => crate::run(&cli.global, "mcp", |state_dir, _, _| {
                self.mcp(args, state_dir)
            }),
            FactoryCommand::Lander(args) => {
                crate::run(&cli.global, "lander", |state_dir, _, out| {
                    self.land(args, state_dir, out)
                })
            }
        };
        crate::exit_code(ran)
    }

    fn lane(&self, args: &LaneArgs, state_dir: &Path, out: Output) -> anyhow::Result<ExitCode> {
        let _name = lane::hold_name(state_dir, &args.name)?;
        let root = crate::logging::git_toplevel().context(
            "a lane works the git checkout it runs in, and this directory is not in one",
        )?;
        check_tool_names(&self.tools).map_err(anyhow::Error::msg)?;
        let exe = std::env::current_exe().context("cannot find this executable's path")?;
        let exe = exe.to_string_lossy().into_owned();
        let submit = vec![exe.clone(), String::from("submit")];
        let os = Systemd::new();
        let clock = SystemClock;
        let mut store = open_store(state_dir, clock.now())?;
        let mut setup = Setup {
            store: &mut store,
            os: &os,
            clock: &clock,
            worker: &*self.worker,
            repo: self.repo(root),
            state_dir: state_dir.to_path_buf(),
            settings: Settings {
                tools_command: self
                    .session_tools
                    .then(|| vec![exe.clone(), String::from("mcp")]),
                ..self.settings(&args.name, submit)
            },
            passed_env: self.passed_env(state_dir, &args.name)?,
            prepare: self.prepare,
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

impl Factory {
    fn mcp(&self, args: &McpArgs, state_dir: &Path) -> anyhow::Result<ExitCode> {
        check_tool_names(&self.tools).map_err(anyhow::Error::msg)?;
        let (Some(task), Some(attempt), Some(effect)) = (args.task, args.attempt, args.effect)
        else {
            anyhow::bail!(
                "mcp is started for a session the harness started: WF_TASK, WF_ATTEMPT and WF_EFFECT are not all set"
            );
        };
        let clock = SystemClock;
        let store = open_store(state_dir, clock.now())?;
        let scope = lane::session_scope(
            &store,
            state_dir,
            tracker::TaskId(task),
            attempt,
            effect,
            clock.now(),
        )?;
        let mut server = Server {
            factory: &self.name,
            scope,
            state_dir: state_dir.to_path_buf(),
            store,
            clock: &clock,
            tools: &self.tools,
        };
        server.serve(std::io::stdin().lock(), std::io::stdout().lock())?;
        Ok(ExitCode::SUCCESS)
    }

    fn passed_env(
        &self,
        state_dir: &Path,
        holder: &str,
    ) -> anyhow::Result<BTreeMap<String, String>> {
        let mut given = self.env.clone();
        for key in &self.lane_dirs {
            let dir = std::path::absolute(kept_dir(state_dir, holder, key))?;
            std::fs::create_dir_all(&dir)
                .with_context(|| format!("cannot create {}", dir.display()))?;
            given.push((key.clone(), dir.to_string_lossy().into_owned()));
        }
        Ok(crate::job::job_env(&given))
    }

    fn repo(&self, root: std::path::PathBuf) -> Repo {
        Repo {
            root,
            remote: self.remote.clone(),
            branch: self.branch.clone(),
        }
    }

    fn settings(&self, holder: &str, submit: Vec<String>) -> Settings {
        Settings {
            lease_ttl: self.lease,
            max_attempts: self.max_attempts,
            max_refusals: self.max_refusals,
            queue_cap: self.queue_cap,
            ..Settings::new(holder, submit)
        }
    }

    fn land(&self, args: &LanderArgs, state_dir: &Path, out: Output) -> anyhow::Result<ExitCode> {
        let _lander = lane::hold_lander(state_dir, &self.branch)?;
        let root = crate::logging::git_toplevel().context(
            "a lander works the git checkout it runs in, and this directory is not in one",
        )?;
        let os = Systemd::new();
        let clock = SystemClock;
        let mut store = open_store(state_dir, clock.now())?;
        let mut setup = Setup {
            store: &mut store,
            os: &os,
            clock: &clock,
            worker: &*self.worker,
            repo: self.repo(root),
            state_dir: state_dir.to_path_buf(),
            settings: self.settings(lane::LANDER_HOLDER, Vec::new()),
            passed_env: self.passed_env(state_dir, lane::LANDER_HOLDER)?,
            prepare: self.prepare,
        };
        loop {
            let settled = lane::land_queue(&mut setup, self.lander, Mode::Once)?;
            for one in &settled {
                out.show(&LandingLine::from(one))?;
            }
            if args.once {
                return Ok(ExitCode::SUCCESS);
            }
            if settled.is_empty() {
                if args.until_empty && lane::nothing_on_its_way(setup.store)? {
                    return Ok(ExitCode::SUCCESS);
                }
                clock.sleep(args.idle);
            }
        }
    }
}

#[derive(Debug, Serialize)]
struct LandingLine {
    task: i64,
    attempt: u32,
    candidate: i64,
    outcome: &'static str,
    note: String,
}

impl From<&LanderSettled> for LandingLine {
    fn from(settled: &LanderSettled) -> LandingLine {
        let note = match &settled.wrote {
            Err(error) => format!("not recorded: {error}"),
            Ok(Some(task)) => format!("{}: task now {}", settled.note(), task.state),
            Ok(None) => settled.note(),
        };
        LandingLine {
            task: settled.task.0,
            attempt: settled.attempt,
            candidate: settled.candidate.0,
            outcome: settled.outcome_name(),
            note,
        }
    }
}

impl Render for LandingLine {
    fn human(&self) -> String {
        format!(
            "task {} at attempt {}, candidate {}: {}: {}",
            self.task, self.attempt, self.candidate, self.outcome, self.note
        )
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

#[cfg(test)]
mod tests {
    use super::{Factory, kept_dir};

    #[test]
    fn a_factorys_env_and_a_folder_kept_per_lane_reach_its_jobs_beside_path_and_home() {
        let temp = tempfile::tempdir().unwrap();
        let factory = Factory::new("f")
            .env("CARGO_BUILD_JOBS", "6")
            .lane_dir_env("CARGO_TARGET_DIR");
        let lane = factory.passed_env(temp.path(), "lane-1").unwrap();
        let lander = factory.passed_env(temp.path(), "lander").unwrap();
        assert_eq!(lane["CARGO_BUILD_JOBS"], "6");
        let target = kept_dir(temp.path(), "lane-1", "CARGO_TARGET_DIR");
        assert_eq!(lane["CARGO_TARGET_DIR"], target.to_string_lossy());
        assert!(target.is_dir());
        assert_ne!(lane["CARGO_TARGET_DIR"], lander["CARGO_TARGET_DIR"]);
        assert!(lane.contains_key("PATH"));
    }
}

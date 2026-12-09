use std::collections::BTreeMap;
use std::path::Path;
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

use crate::cli::{
    FactoryCli, FactoryCommand, Global, LanderArgs, LaneArgs, McpArgs, ScheduleCommand,
};
use crate::commands::open_store;
use crate::hand::Hand;
use crate::mcp::{Server, SessionTool, check_tool_names};
use crate::output::{self, Output, Render};
use crate::schedule::{CommandFn, EveryFn, LaneRun, OwnCommand, RunLine, Scheduled};

pub const DEFAULT_MODEL: &str = "opus";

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
    prepare: Option<Prepare>,
    memory_reserve: u64,
    commands: Vec<OwnCommand>,
    scheduled: Vec<Scheduled>,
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
            prepare: None,
            memory_reserve: jobs::DEFAULT_MEMORY_RESERVE,
            commands: Vec::new(),
            scheduled: Vec::new(),
        }
    }

    pub fn command(mut self, command: clap::Command, run: CommandFn) -> Factory {
        self.commands.push(OwnCommand { command, run });
        self
    }

    pub fn every(mut self, name: &str, interval: SignedDuration, run: EveryFn) -> Factory {
        self.scheduled.push(Scheduled {
            name: name.to_owned(),
            interval,
            run,
        });
        self
    }

    pub fn memory_reserve(mut self, bytes: u64) -> Factory {
        self.memory_reserve = bytes;
        self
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
        let mut command = FactoryCli::command().name(self.name.clone()).about(about);
        if let Err(clash) =
            crate::schedule::check_own_names(&command, &self.commands, &self.scheduled)
        {
            output::error(&anyhow::anyhow!(clash));
            return ExitCode::FAILURE;
        }
        for own in &self.commands {
            command = command.subcommand(own.command.clone());
        }
        let matches = command.get_matches();
        if let Some((name, sub)) = matches.subcommand()
            && let Some(own) = self
                .commands
                .iter()
                .find(|own| own.command.get_name() == name)
        {
            let global = match Global::from_arg_matches(sub) {
                Ok(global) => global,
                Err(error) => error.exit(),
            };
            return crate::exit_code(crate::run(&global, "factory", |state_dir, clock, out| {
                self.own_command(own, sub, state_dir, clock, out)
            }));
        }
        let cli = match FactoryCli::from_arg_matches(&matches) {
            Ok(cli) => cli,
            Err(error) => error.exit(),
        };
        let ran = match &cli.command {
            FactoryCommand::Wf(command) => {
                crate::run(&cli.global, command.name(), |state_dir, clock, out| {
                    crate::commands::execute(command, state_dir, clock, self.memory_reserve, out)
                })
            }
            FactoryCommand::Lane(args) => crate::run(&cli.global, "lane", |state_dir, _, out| {
                self.lane(args, state_dir, out)
            }),
            FactoryCommand::Mcp(args) => crate::run(&cli.global, "mcp", |state_dir, _, _| {
                self.mcp(args, state_dir)
            }),
            FactoryCommand::Schedule(command) => {
                crate::run(&cli.global, "schedule", |state_dir, clock, out| {
                    self.schedule(command, state_dir, clock, out)
                })
            }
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
        let _awake = awake(&format!("lane {} is working", args.name));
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
                labels: args.labels(),
                ..self.settings(&args.name, submit)
            },
            passed_env: self.passed_env(),
            prepare: self.prepare,
        };
        let clock_now = || clock.now();
        let lane_run = LaneRun {
            exe: &exe,
            state_dir,
            root: &setup.repo.root.clone(),
            holder: &args.name,
        };
        loop {
            let ran_scheduled = crate::schedule::run_one_due(
                setup.store,
                &self.scheduled,
                &lane_run,
                &clock_now,
                out,
            )?;
            let settled = lane::work(&mut setup, &self.programs, Mode::Once)?;
            for one in &settled {
                out.show(&SettledLine::from(one))?;
            }
            if args.once || (settled.is_empty() && !ran_scheduled && args.until_empty) {
                return Ok(ExitCode::SUCCESS);
            }
            if settled.is_empty() && !ran_scheduled {
                clock.sleep(args.idle);
            }
        }
    }

    fn own_command(
        &self,
        own: &OwnCommand,
        matches: &clap::ArgMatches,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let span = tracing::info_span!("factory_command", name = own.command.get_name());
        let _entered = span.enter();
        std::fs::create_dir_all(state_dir)?;
        let mut store = open_store(state_dir, clock())?;
        let mut hand = Hand {
            store: &mut store,
            state_dir,
            clock,
            root: crate::logging::git_toplevel(),
            out,
        };
        (own.run)(matches, &mut hand)?;
        Ok(ExitCode::SUCCESS)
    }

    fn schedule(
        &self,
        command: &ScheduleCommand,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        std::fs::create_dir_all(state_dir)?;
        let mut store = open_store(state_dir, clock())?;
        match command {
            ScheduleCommand::List => {
                out.show(&crate::schedule::list(&mut store, &self.scheduled)?)?;
                Ok(ExitCode::SUCCESS)
            }
            ScheduleCommand::Run { name, taken, lane } => {
                let every = crate::schedule::find(&self.scheduled, name)?;
                let by_hand = crate::schedule::take_by_hand(&mut store, every, *taken, clock())?;
                let (sent, finished) = std::sync::mpsc::channel();
                let (function, state, root) = (
                    every.run,
                    state_dir.to_path_buf(),
                    crate::logging::git_toplevel(),
                );
                let run = by_hand.taken.clone();
                let span = tracing::info_span!("schedule", function = run.name, run = run.run);
                std::thread::spawn(move || {
                    let _entered = span.enter();
                    let outcome = open_store(&state, crate::now()).map(|mut store| {
                        let mut hand = Hand {
                            store: &mut store,
                            state_dir: &state,
                            clock: &crate::now,
                            root,
                            out,
                        };
                        function(&mut hand).err()
                    });
                    let _ = sent.send(outcome);
                });
                let error = loop {
                    match finished.recv_timeout(crate::schedule::WATCH_EVERY) {
                        Ok(outcome) => break outcome?,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                            break Some(String::from("it panicked"));
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    }
                    if let Some(why) =
                        crate::schedule::why_abandoned(every, *lane, by_hand.stop_at, clock())
                    {
                        tracing::warn!(
                            name: "schedule.abandoned",
                            function = by_hand.taken.name,
                            run = by_hand.taken.run,
                            why,
                            "schedule.abandoned"
                        );
                        tracker::Schedule::new(&mut store).end(
                            &by_hand.taken,
                            Some(&why),
                            clock(),
                        )?;
                        out.show(&RunLine::new(&by_hand.taken, Some(why)))?;
                        return Ok(ExitCode::from(crate::schedule::ABANDONED_EXIT));
                    }
                };
                tracker::Schedule::new(&mut store).end(
                    &by_hand.taken,
                    error.as_deref(),
                    clock(),
                )?;
                let line = RunLine::new(&by_hand.taken, error);
                out.show(&line)?;
                Ok(line.exit_code())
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
        let scope = lane::session_scope(&store, state_dir, tracker::TaskId(task), attempt, effect)?;
        let os = Systemd::new();
        let settings = self.settings(&format!("mcp of task {task}"), Vec::new());
        let mut server = Server {
            factory: &self.name,
            scope,
            state_dir: state_dir.to_path_buf(),
            store,
            os: &os,
            clock: &clock,
            tools: &self.tools,
            passed_env: self.passed_env(),
            memory_reserve: settings.memory_reserve,
            machine_file: settings.machine_file.clone(),
            stop_timeout: settings.stop_timeout,
            poll: settings.poll,
            room_poll: settings.room_poll,
            unanswered: lane::Unanswered::new(),
        };
        server.serve(std::io::stdin().lock(), std::io::stdout().lock())?;
        Ok(ExitCode::SUCCESS)
    }

    fn passed_env(&self) -> BTreeMap<String, String> {
        crate::job::job_env(&self.env)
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
            memory_reserve: self.memory_reserve,
            machine_file: Some(jobs::machine_file()),
            ..Settings::new(holder, submit)
        }
    }

    fn land(&self, args: &LanderArgs, state_dir: &Path, out: Output) -> anyhow::Result<ExitCode> {
        let _lander = lane::hold_lander(state_dir, &self.branch)?;
        let _awake = awake(&format!("the lander of {} is landing", self.branch));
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
            passed_env: self.passed_env(),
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

fn awake(why: &str) -> os::Awake {
    let awake = os::stay_awake(why);
    if !awake.holds() {
        tracing::warn!(
            name: "awake.not_held",
            why,
            "awake.not_held: systemd-inhibit could not be started, so the machine may sleep"
        );
    }
    awake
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

    fn awake(&self) -> SignedDuration {
        static ORIGIN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        let elapsed = ORIGIN.get_or_init(crate::monotonic).elapsed();
        SignedDuration::try_from(elapsed).unwrap_or(SignedDuration::MAX)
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
    use super::Factory;

    #[test]
    fn a_factorys_env_reaches_its_jobs_beside_path_and_home() {
        let env = Factory::new("f").env("CARGO_BUILD_JOBS", "6").passed_env();
        assert_eq!(env["CARGO_BUILD_JOBS"], "6");
        assert!(env.contains_key("PATH"));
    }

    #[test]
    fn a_factorys_memory_reserve_reaches_its_lanes_and_is_three_gib_unless_set() {
        assert_eq!(
            Factory::new("f")
                .settings("lane", Vec::new())
                .memory_reserve,
            3 << 30
        );
        assert_eq!(
            Factory::new("f")
                .memory_reserve(1 << 30)
                .settings("lane", Vec::new())
                .memory_reserve,
            1 << 30
        );
    }

    #[test]
    fn sessions_run_on_opus_unless_the_factory_names_another_worker() {
        let env = lane::SessionEnv {
            submit_command: vec![String::from("wf"), String::from("submit")],
            may_run: Vec::new(),
            workspace: std::path::PathBuf::from("/work"),
            tools_command: None,
            choice: lane::WorkerChoice::default(),
            session: lane::SessionStart::Fresh {
                id: String::from("s1"),
            },
        };
        let command = Factory::new("f").worker.command("Fix it.", &env);
        let model = command
            .windows(2)
            .find(|pair| pair[0] == "--model")
            .map(|pair| pair[1].as_str());
        assert_eq!(model, Some("opus"), "{command:?}");
    }
}

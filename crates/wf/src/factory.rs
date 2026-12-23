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
use os::{Os, Systemd};
use serde::Serialize;

use crate::cli::{
    DownArgs, FactoryCli, FactoryCommand, Global, GrantArgs, LanderArgs, LaneArgs, McpArgs,
    ScheduleCommand, StackLanderArgs, UpArgs,
};
use crate::commands::open_store;
use crate::hand::Hand;
use crate::mcp::{JobTarget, OwnerSession, Served, Server, SessionTool, check_tools};
use crate::output::{self, Output, Render};
use crate::schedule::{
    CommandFn, EveryFn, ExitCodeFn, Handler, LaneRun, OwnCommand, OwnRun, RunLine, Runs, Scheduled,
};
use crate::up::Upped;
use tracker::{Acting, Tracker};

pub const DEFAULT_MODEL: &str = "opus";
const DEFAULT_IDLE: SignedDuration = SignedDuration::from_secs(5);
pub const SESSION_LOCK_TRIES: u32 = 15;
pub const SESSION_LOCK_RETRY_AFTER: std::time::Duration = std::time::Duration::from_millis(200);

fn hold_session_lock(state_dir: &Path, holder: &str) -> Result<lane::NameGuard, String> {
    let mut tries = 0;
    loop {
        match lane::hold_session(state_dir, holder) {
            Err(lane::Error::NameTaken { .. }) if tries < SESSION_LOCK_TRIES => {
                tries += 1;
                std::thread::sleep(SESSION_LOCK_RETRY_AFTER);
            }
            Ok(guard) => return Ok(guard),
            Err(lane::Error::NameTaken { .. }) => {
                return Err(format!(
                    "another server for {holder} is running, such as one started by a claude -p inside this thread, and runs its units' programs and holds its jobs: take units through that one"
                ));
            }
            Err(error) => return Err(error.to_string()),
        }
    }
}

fn resize(
    run: i64,
    (from, to): (u32, u32),
    acting: &Acting,
    state_dir: &Path,
    clock: &dyn Fn() -> Timestamp,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let now = clock();
    let mut store = open_store(state_dir, now)?;
    let resized =
        tracker::Runs::new(&mut store)
            .acting(acting)
            .resize(tracker::RunId(run), from, to, now)?;
    out.show(&crate::up::Resized(resized))?;
    Ok(ExitCode::SUCCESS)
}

fn grant(
    args: &GrantArgs,
    acting: &Acting,
    state_dir: &Path,
    clock: &dyn Fn() -> Timestamp,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let now = clock();
    let mut store = open_store(state_dir, now)?;
    let mut runs = tracker::Runs::new(&mut store).acting(acting);
    match (args.run, args.action, &args.note) {
        (Some(run), Some(action), Some(note)) => {
            let granted = runs.grant(tracker::RunId(run), action, note, now)?;
            out.show(&crate::up::Granted(granted))?;
        }
        _ => out.show(&crate::up::GrantTable(runs.grants()?))?,
    }
    Ok(ExitCode::SUCCESS)
}

pub struct Factory {
    name: String,
    programs: Programs,
    named_workers: lane::NamedWorkers,
    worker: std::sync::Arc<dyn Worker + Send + Sync>,
    remote: String,
    branch: String,
    max_attempts: u32,
    max_sessions: Option<u32>,
    max_refusals: u32,
    queue_cap: u32,
    lease: SignedDuration,
    owner_lease: SignedDuration,
    lander: Lander,
    session_tools: bool,
    tools: Vec<SessionTool>,
    ground_rules: Vec<String>,
    owner_jobs: Vec<lane::Run>,
    owner_checks: Vec<lane::RunCheck>,
    job_targets: Vec<JobTarget>,
    env: Vec<(String, String)>,
    prepare: Option<Prepare>,
    memory_reserve: u64,
    poll: SignedDuration,
    idle: SignedDuration,
    commands: Vec<OwnCommand>,
    scheduled: Vec<Scheduled>,
    probes: Vec<tracker::Probe>,
    expects: BTreeMap<String, SignedDuration>,
    on_down: Option<EveryFn>,
    pause_below: u32,
    holds_takes_while_paused: bool,
    kinds: Vec<lane::LaneKind>,
    gh: lane::Gh,
    pull_requests_every: Option<SignedDuration>,
    news_tiers: BTreeMap<tracker::NewsKind, tracker::Tier>,
    builds_kept_unused: SignedDuration,
    scopes: Vec<lane::Scope>,
    scope_of: Option<lane::ScopeOf>,
    scoped: Option<lane::Scopes>,
    built_from: Option<(String, String)>,
    requires: Vec<String>,
    needs_github_sign_in: bool,
    stack_lander: Option<(lane::RunCheck, String)>,
    stack_lander_keeps: u64,
    stack_lander_resolvers: Vec<lane::Resolver>,
}

impl Factory {
    pub fn new(name: &str) -> Factory {
        Factory {
            name: name.to_owned(),
            programs: Programs::new(),
            named_workers: BTreeMap::new(),
            worker: std::sync::Arc::new(ClaudeCode::new(DEFAULT_MODEL)),
            remote: String::from("origin"),
            branch: String::from("main"),
            max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
            max_sessions: None,
            max_refusals: tracker::DEFAULT_MAX_REFUSALS,
            queue_cap: tracker::DEFAULT_QUEUE_CAP,
            lease: DEFAULT_LEASE_TTL,
            owner_lease: lane::DEFAULT_OWNER_LEASE,
            lander: lane::serial,
            session_tools: true,
            tools: Vec::new(),
            ground_rules: Vec::new(),
            owner_jobs: Vec::new(),
            owner_checks: Vec::new(),
            job_targets: Vec::new(),
            env: Vec::new(),
            prepare: None,
            memory_reserve: jobs::DEFAULT_MEMORY_RESERVE,
            poll: lane::DEFAULT_POLL,
            idle: DEFAULT_IDLE,
            commands: Vec::new(),
            scheduled: Vec::new(),
            probes: Vec::new(),
            expects: BTreeMap::new(),
            on_down: None,
            pause_below: lane::DEFAULT_PAUSE_BELOW,
            holds_takes_while_paused: false,
            kinds: Vec::new(),
            gh: lane::Gh::default(),
            pull_requests_every: None,
            news_tiers: BTreeMap::new(),
            builds_kept_unused: lane::DEFAULT_BUILDS_KEPT_UNUSED,
            scopes: Vec::new(),
            scope_of: None,
            scoped: None,
            built_from: None,
            requires: Vec::new(),
            needs_github_sign_in: false,
            stack_lander: None,
            stack_lander_keeps: lane::DEFAULT_MOST_IGNORED_BYTES,
            stack_lander_resolvers: Vec::new(),
        }
    }

    pub fn requires(mut self, command: &str) -> Factory {
        assert!(
            !command.trim().is_empty(),
            "name the command the factory requires, such as .requires(\"claude\")"
        );
        self.requires.push(command.to_owned());
        self
    }

    fn unrunnable_requirements(&self) -> Option<String> {
        let env = self.passed_env();
        let path = env.get("PATH").map(String::as_str);
        let gh = self.gh.program.to_string_lossy();
        let asks_gh = self.needs_github_sign_in && !self.requires.iter().any(|named| *named == gh);
        let refusals: Vec<String> = self
            .requires
            .iter()
            .map(String::as_str)
            .chain(asks_gh.then_some(&*gh))
            .filter_map(|command| crate::up::unrunnable_requirement(command, path))
            .collect();
        (!refusals.is_empty()).then(|| refusals.join("\n"))
    }

    pub fn needs_github_sign_in(mut self) -> Factory {
        self.needs_github_sign_in = true;
        self
    }

    fn missing_github_sign_in(
        &self,
        root: &Path,
        services_env: impl FnOnce() -> BTreeMap<String, String>,
    ) -> anyhow::Result<Option<String>> {
        if !self.needs_github_sign_in {
            return Ok(None);
        }
        let mut lanes_env = services_env();
        lanes_env.retain(|name, _| lane::SIGN_IN_ENV.contains(&name.as_str()));
        lanes_env.extend(self.passed_env());
        let host = self.gh.host_of(root, &self.remote)?;
        let signed_in = self
            .gh
            .holds_sign_in(root, &host, &lanes_env)
            .context("up started nothing: it could not ask gh whether it holds a sign-in")?;
        Ok((!signed_in).then(|| crate::up::missing_github_sign_in(&host)))
    }

    fn worker_sign_ins(
        &self,
        root: &Path,
        services_env: impl FnOnce() -> BTreeMap<String, String>,
    ) -> Vec<(lane::Plan, lane::WorkerSignIn)> {
        let mut lanes_env = services_env();
        lanes_env.retain(|name, _| lane::CLAUDE_SIGN_IN_ENV.contains(&name.as_str()));
        lanes_env.extend(self.passed_env());
        let workers = std::iter::once(&self.worker).chain(self.named_workers.values());
        let by_plan: BTreeMap<lane::Plan, _> = workers
            .filter_map(|worker| Some((worker.plan()?, worker)))
            .collect();
        by_plan
            .into_iter()
            .filter_map(|(plan, worker)| Some((plan, worker.sign_in(root, &lanes_env)?)))
            .collect()
    }

    pub fn built_from(mut self, manifest: &str, bin: &str) -> Factory {
        self.built_from = Some((manifest.to_owned(), bin.to_owned()));
        self
    }

    fn install(&self) -> anyhow::Result<crate::install::Install> {
        let Some((manifest, bin)) = &self.built_from else {
            anyhow::bail!(
                "the factory does not say how it is built: add .built_from(manifest, env!(\"CARGO_BIN_NAME\")) with its Cargo.toml relative to the repo's top, such as .built_from(\"harness/Cargo.toml\", env!(\"CARGO_BIN_NAME\"))"
            );
        };
        crate::install::Install::new(&self.name, manifest, bin)
    }

    fn mcp_json_drift(&self, top: Option<&Path>) -> Option<crate::install::McpJsonDrift> {
        self.install().ok()?.mcp_json_drift(top?)
    }

    pub fn scope(mut self, scope: lane::Scope) -> Factory {
        self.scopes.push(scope);
        self
    }

    pub fn scope_of(mut self, scope_of: lane::ScopeOf) -> Factory {
        self.scope_of = Some(scope_of);
        self
    }

    fn checked_queue_cap(&self) -> Result<(), String> {
        match self.queue_cap {
            0 => Err(String::from(
                "the factory sets queue_cap(0), so no lane could ever claim a unit: set a cap of at least one, such as .queue_cap(1), or drop queue_cap for the default",
            )),
            _ => Ok(()),
        }
    }

    fn checked_scopes(&self) -> Result<Option<lane::Scopes>, String> {
        match (self.scopes.is_empty(), self.scope_of) {
            (true, None) => Ok(None),
            (false, None) => Err(String::from(
                "the factory defines scopes but no scope_of: add .scope_of(fn) naming each unit's scope, since the harness never guesses one",
            )),
            (true, Some(_)) => Err(String::from(
                "the factory sets scope_of but defines no scope: add .scope(Scope::shared(patterns)) and a .scope(Scope::new(name, patterns)) per unit scope, or drop scope_of",
            )),
            (false, Some(scope_of)) => lane::Scopes::new(self.scopes.clone(), scope_of)
                .map(Some)
                .map_err(|refused| refused.to_string()),
        }
    }

    fn issue_kinds(&self) -> Vec<String> {
        self.kinds
            .iter()
            .filter_map(lane::LaneKind::issue_queue)
            .map(|queue| queue.kind.to_owned())
            .collect()
    }

    fn queue_seen(&self, state_dir: &std::path::Path, now: Timestamp) -> crate::status::QueueSeen {
        let mut seen = crate::status::QueueSeen {
            lists_all_work: self.lane_kinds().iter().all(lane::LaneKind::work_is_listed),
            issue_kinds: self.issue_kinds(),
            ..crate::status::QueueSeen::default()
        };
        match crate::status::held_in_log(state_dir, now) {
            Ok(held) => seen.held = held,
            Err(why) => seen.unknown.push(why),
        }
        let queues: Vec<lane::IssueQueue> = self
            .kinds
            .iter()
            .filter_map(lane::LaneKind::issue_queue)
            .collect();
        if queues.is_empty() {
            return seen;
        }
        let Some(root) = crate::logging::git_toplevel() else {
            seen.unknown.push(String::from(
                "status runs outside the factory's checkout, so it cannot name the repository its issue lanes list",
            ));
            return seen;
        };
        let mut asked: Vec<(String, &str, &str)> = Vec::new();
        for queue in queues {
            let repo = match (queue.repository)(&root) {
                Ok(repo) => repo,
                Err(why) => {
                    seen.unknown.push(format!(
                        "cannot name the repository of the {} lanes: {why}",
                        queue.kind
                    ));
                    continue;
                }
            };
            if asked
                .iter()
                .any(|(r, label, kind)| *r == repo && *label == queue.label && *kind == queue.kind)
            {
                continue;
            }
            asked.push((repo.clone(), queue.label, queue.kind));
            let issues = lane::Issues::new(&self.gh, &root, &repo);
            match queue.listed_to_show(&issues, crate::status::LISTING_KEPT_FOR_STATUS) {
                Ok(listing) => seen.listed.push(crate::status::Listed {
                    repo,
                    label: queue.label.to_owned(),
                    kind: queue.kind.to_owned(),
                    listing,
                }),
                Err(error) => seen.unknown.push(format!(
                    "cannot list the open issues labelled {} in {repo}: {error}",
                    queue.label
                )),
            }
        }
        seen
    }

    pub fn issue_lane(mut self, name: &str, queue: lane::IssueQueue) -> Factory {
        self.kinds.push(lane::LaneKind::issues(name, queue));
        self.needs_github_sign_in()
    }

    pub fn lane(
        mut self,
        name: &str,
        take: impl Fn(&mut lane::Take<'_>) -> Result<lane::Took, lane::TakeFailed> + 'static,
    ) -> Factory {
        self.kinds.push(lane::LaneKind::new(name, take));
        self
    }

    pub fn queued_lane(mut self, name: &str, kinds: &[&str]) -> Factory {
        self.kinds.push(lane::LaneKind::queued(name, kinds));
        self
    }

    pub fn builds_kept_unused(mut self, unused_for: SignedDuration) -> Factory {
        self.builds_kept_unused = unused_for;
        self
    }

    pub fn pause_below(mut self, percent_left: u32) -> Factory {
        self.pause_below = percent_left;
        self
    }

    pub fn holds_takes_while_paused(mut self, holds: bool) -> Factory {
        self.holds_takes_while_paused = holds;
        self
    }

    fn held_while_paused(&self, holder: Option<&str>) -> Option<crate::owner_take::LanesPlan> {
        let plan = self
            .worker
            .plan()
            .filter(|_| self.holds_takes_while_paused)?;
        Some(crate::owner_take::LanesPlan {
            plan,
            settings: self.settings(holder?, Vec::new()),
        })
    }

    pub fn news_tier(mut self, kind: tracker::NewsKind, tier: tracker::Tier) -> Factory {
        self.news_tiers.insert(kind, tier);
        self
    }

    pub fn expects(mut self, kind: &str, duration: SignedDuration) -> Factory {
        self.expects.insert(kind.to_owned(), duration);
        self
    }

    pub fn on_down(mut self, run: EveryFn) -> Factory {
        self.on_down = Some(run);
        self
    }

    pub fn command(mut self, command: clap::Command, run: CommandFn) -> Factory {
        self.commands.push(OwnCommand {
            command,
            run: OwnRun::Succeeds(run),
        });
        self
    }

    pub fn command_with_exit_code(
        mut self,
        command: clap::Command,
        on_error: u8,
        run: ExitCodeFn,
    ) -> Factory {
        self.commands.push(OwnCommand {
            command,
            run: OwnRun::Exits { run, on_error },
        });
        self
    }

    pub fn subcommands(
        mut self,
        mut command: clap::Command,
        on_error: u8,
        subcommands: impl IntoIterator<Item = (clap::Command, Handler)>,
    ) -> Factory {
        let mut runs = BTreeMap::new();
        for (sub, run) in subcommands {
            runs.insert(sub.get_name().to_owned(), run);
            command = command.subcommand(sub);
        }
        self.commands.push(OwnCommand {
            command: command
                .subcommand_required(true)
                .arg_required_else_help(true),
            run: OwnRun::Subcommands { runs, on_error },
        });
        self
    }

    pub fn every(mut self, name: &str, interval: SignedDuration, run: EveryFn) -> Factory {
        self.scheduled.push(Scheduled {
            name: name.to_owned(),
            interval,
            run: Runs::Own(run),
        });
        self
    }

    pub fn probe<Said: Into<tracker::Probing> + 'static>(
        mut self,
        name: &str,
        every: SignedDuration,
        check: fn(&str) -> Result<Said, String>,
    ) -> Factory {
        self.probes.push(tracker::Probe::new(name, every, check));
        self
    }

    pub fn stack_lander(mut self, gate: lane::RunCheck, gate_status: &str) -> Factory {
        self.stack_lander = Some((gate, gate_status.to_owned()));
        self
    }

    pub fn stack_lander_keeps_at_most(mut self, ignored_bytes: u64) -> Factory {
        self.stack_lander_keeps = ignored_bytes;
        self
    }

    pub fn stack_lander_resolves_with(mut self, resolvers: Vec<lane::Resolver>) -> Factory {
        self.stack_lander_resolvers = resolvers;
        self
    }

    pub fn stack_lander_resolvers(&self) -> &[lane::Resolver] {
        &self.stack_lander_resolvers
    }

    pub fn pull_requests(mut self, every: SignedDuration) -> Factory {
        self.pull_requests_every = Some(every);
        self.needs_github_sign_in()
    }

    pub fn gh(mut self, gh: lane::Gh) -> Factory {
        self.gh = gh;
        self
    }

    fn probe_names(&self) -> Vec<String> {
        self.all_probes()
            .iter()
            .map(|probe| probe.name.clone())
            .collect()
    }

    fn all_probes(&self) -> Vec<tracker::Probe> {
        let mut probes = self.probes.clone();
        if let Some(every) = self.pull_requests_every {
            probes.extend(lane::pull_request_probes(
                &self.gh,
                &self.repo(std::path::PathBuf::from(".")),
                every,
            ));
        }
        probes
    }

    pub fn memory_reserve(mut self, bytes: u64) -> Factory {
        self.memory_reserve = bytes;
        self
    }

    pub fn looks_at_jobs_every(mut self, poll: SignedDuration) -> Factory {
        assert!(
            poll >= crate::cli::MIN_ROOM_POLL,
            "{poll:#} is less than {:#}, the least looks_at_jobs_every takes: every look reads each running job from systemd",
            crate::cli::MIN_ROOM_POLL
        );
        self.poll = poll;
        self
    }

    pub fn looks_for_work_every(mut self, idle: SignedDuration) -> Factory {
        assert!(
            idle >= crate::cli::MIN_ROOM_POLL,
            "{idle:#} is less than {:#}, the least looks_for_work_every takes: every idle lane and lander reads the store at each look",
            crate::cli::MIN_ROOM_POLL
        );
        self.idle = idle;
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

    pub fn ground_rules(mut self, text: &str) -> Factory {
        self.ground_rules.push(text.to_owned());
        self
    }

    pub fn owner_job(mut self, run: lane::Run) -> Factory {
        self.owner_jobs.push(run);
        self
    }

    pub fn owner_check(mut self, check: lane::RunCheck) -> Factory {
        self.owner_checks.push(check);
        self
    }

    fn refused_owner_checks(&self) -> Result<(), String> {
        for (n, check) in self.owner_checks.iter().enumerate() {
            let name = &check.name;
            if check.keyed.is_some() {
                return Err(format!(
                    "the owner's check {name:?} sets keyed, and an owner's check runs in the session's checkout, not in a tree of its own: set keyed to None in the check given to owner_check"
                ));
            }
            if check.red_at_base.is_some() {
                return Err(format!(
                    "the owner's check {name:?} sets red_at_base, and a session with no unit has no base to compare with: set red_at_base to None in the check given to owner_check"
                ));
            }
            if self.owner_checks[..n]
                .iter()
                .any(|earlier| earlier.name == *name)
            {
                return Err(format!(
                    "two of the owner's checks are named {name:?}: rename one"
                ));
            }
        }
        Ok(())
    }

    pub fn job_target(mut self, target: JobTarget) -> Factory {
        self.job_targets.push(target);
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

    fn plans(&self) -> impl Iterator<Item = lane::Plan> {
        self.worker
            .plan()
            .into_iter()
            .chain(self.named_workers.values().filter_map(|w| w.plan()))
    }

    pub fn named_worker(
        mut self,
        name: &str,
        worker: impl Worker + Send + Sync + 'static,
    ) -> Factory {
        assert!(!name.trim().is_empty(), "give the worker a nonblank name");
        assert!(
            self.named_workers
                .insert(name.to_owned(), std::sync::Arc::new(worker))
                .is_none(),
            "worker {name:?} is already registered, give each worker a different name"
        );
        self
    }

    pub fn worker(mut self, worker: impl Worker + Send + Sync + 'static) -> Factory {
        self.worker = std::sync::Arc::new(worker);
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

    pub fn max_sessions(mut self, n: u32) -> Factory {
        self.max_sessions = Some(n);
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

    pub fn owner_lease(mut self, ttl: SignedDuration) -> Factory {
        self.owner_lease = ttl;
        self
    }

    pub fn lease(mut self, ttl: SignedDuration) -> Factory {
        self.lease = ttl;
        self
    }

    pub fn main(mut self) -> ExitCode {
        if let Err(refused) = self.checked_queue_cap() {
            output::error(&anyhow::anyhow!(refused));
            return ExitCode::FAILURE;
        }
        lane::share_github_file(lane::github_file());
        let kinds: Vec<&str> = self.programs.kinds().collect();
        let about = format!(
            "{}: a factory on wfactory 2, working units of kind {}",
            self.name,
            kinds.join(", ")
        );
        let mut command = FactoryCli::command().name(self.name.clone()).about(about);
        if let Err(refused) =
            crate::schedule::check_own_names(&command, &self.commands, &self.scheduled)
                .and_then(|()| crate::schedule::check_own_help(&self.commands))
        {
            output::error(&anyhow::anyhow!(refused));
            return ExitCode::FAILURE;
        }
        match self.checked_scopes() {
            Ok(scoped) => self.scoped = scoped,
            Err(refused) => {
                output::error(&anyhow::anyhow!(refused));
                return ExitCode::FAILURE;
            }
        }
        if let Err(refused) = self.refused_owner_checks() {
            output::error(&anyhow::anyhow!(refused));
            return ExitCode::FAILURE;
        }
        self.probes = self.all_probes();
        self.pull_requests_every = None;
        if let Err(clash) = crate::schedule::check_probes(&self.probes, &self.scheduled) {
            output::error(&anyhow::anyhow!(clash));
            return ExitCode::FAILURE;
        }
        self.scheduled
            .extend(crate::schedule::probes_function(&self.probes));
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
            let mut global = match Global::from_arg_matches(sub) {
                Ok(global) => global,
                Err(error) => error.exit(),
            };
            if crate::schedule::declares_its_own_by(&own.command, sub) {
                global.by = None;
            }
            let ran = global.acting(None).and_then(|_| {
                crate::run(&global, "factory", |state_dir, clock, out| {
                    self.own_command(own, sub, state_dir, clock, out)
                })
            });
            return crate::exit_code_or(ran, own.run.on_error());
        }
        let cli = match FactoryCli::from_arg_matches(&matches) {
            Ok(cli) => cli,
            Err(error) => error.exit(),
        };
        let acting = match cli.acting() {
            Ok(acting) => acting,
            Err(refused) => return crate::exit_code(Err(refused)),
        };
        let ran = match &cli.command {
            FactoryCommand::Wf(command) => {
                crate::run_command(&cli.global, command, |state_dir, clock, out| {
                    let tracked = format!("{}/{}", self.remote, self.branch);
                    let drafts = crate::logging::main_checkout()
                        .ok()
                        .map(|root| lane::Drafts {
                            gh: self.gh.clone(),
                            repo: self.repo(root),
                            git_limit: lane::DEFAULT_GIT_LIMIT,
                        });
                    crate::commands::execute(
                        command,
                        state_dir,
                        clock,
                        self.memory_reserve,
                        &crate::commands::FactoryKnows {
                            branch: Some(&tracked),
                            probes: Some(&self.probe_names()),
                            drafts: drafts.as_ref(),
                            issue_kinds: &self.issue_kinds(),
                        },
                        &acting,
                        out,
                    )
                })
            }
            FactoryCommand::Lane(args) => crate::run(&cli.global, "lane", |state_dir, _, out| {
                self.work_lane(args, state_dir, out)
            }),
            FactoryCommand::Mcp(args) if args.install => {
                crate::run(&cli.global, "mcp", |_, _, out| {
                    let top = crate::logging::git_toplevel()
                        .context("mcp --install writes the .mcp.json of the checkout it runs in, and this directory is not in one")?;
                    out.show(&self.install()?.write_mcp_json(&top)?)?;
                    Ok(ExitCode::SUCCESS)
                })
            }
            FactoryCommand::Mcp(args) => crate::run(&cli.global, "mcp", |state_dir, _, _| {
                self.mcp(args, state_dir)
            }),
            FactoryCommand::Install => crate::run(&cli.global, "install", |_, _, out| {
                let home = std::env::var_os("HOME")
                    .map(std::path::PathBuf::from)
                    .filter(|home| home.is_absolute())
                    .context("install writes ~/.local/bin, and HOME is not set")?;
                let path_var = std::env::var("PATH").ok();
                out.show(
                    &self
                        .install()?
                        .install_shim(&home.join(".local").join("bin"), path_var.as_deref())?,
                )?;
                Ok(ExitCode::SUCCESS)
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
            FactoryCommand::StackLander(args) => {
                crate::run(&cli.global, "stack-lander", |state_dir, clock, out| {
                    self.land_stacks(args, state_dir, clock, out)
                })
            }
            FactoryCommand::Up(args) => crate::run(&cli.global, "up", |state_dir, _, out| {
                self.up(args, &acting, state_dir, out)
            }),
            FactoryCommand::Resize { run, from, to, .. } => {
                crate::run(&cli.global, "resize", |state_dir, clock, out| {
                    resize(*run, (*from, *to), &acting, state_dir, clock, out)
                })
            }
            FactoryCommand::Grant(args) => {
                crate::run(&cli.global, "grant", |state_dir, clock, out| {
                    grant(args, &acting, state_dir, clock, out)
                })
            }
            FactoryCommand::Down(args) => {
                crate::run(&cli.global, "down", |state_dir, clock, out| {
                    self.down(&crate::up::systemd(), args, &acting, state_dir, clock, out)
                })
            }
            FactoryCommand::Status(args) => {
                crate::run(&cli.global, "status", |state_dir, clock, out| {
                    std::fs::create_dir_all(state_dir)?;
                    let now = clock();
                    let mut store = open_store(state_dir, now)?;
                    let os = crate::up::systemd();
                    let since = args
                        .since
                        .map(|since| since.at(now, &jiff::tz::TimeZone::system()))
                        .transpose()
                        .map_err(anyhow::Error::msg)?;
                    let mut shown = crate::status::status(
                        &mut store,
                        &os,
                        now,
                        since,
                        &crate::status::Landers {
                            branch: &self.branch,
                            scopes: self.scoped.as_ref(),
                        },
                        os::Build::running().ok().as_ref(),
                    )?;
                    shown.disk_usage = Some(if args.disk {
                        crate::disk_usage::DiskUsage::measured_now(&mut store, now)?
                    } else {
                        crate::disk_usage::DiskUsage::last(state_dir, now)
                    });
                    shown.waits.keys =
                        crate::status::keys_written(&mut store, &os, state_dir, now)?;
                    shown.mcp_json = self.mcp_json_drift(crate::logging::git_toplevel().as_deref());
                    shown.no_stack_lander = shown
                        .run
                        .as_ref()
                        .is_some_and(|run| self.lacks_a_stack_lander(run));
                    shown.with_github(lane::github_file().as_deref());
                    shown.with_sign_ins(self.plans(), lane::usage_file().as_deref());
                    match crate::awake::may_sleep(state_dir, shown.members(), || {
                        os::sleep_is_masked().unwrap_or(false)
                    }) {
                        Ok(affected) => shown.may_sleep = affected,
                        Err(why) => tracing::warn!(
                            name: "status.may_sleep_unknown",
                            why,
                            "status.may_sleep_unknown"
                        ),
                    }
                    let seen = self.queue_seen(state_dir, now);
                    shown.with_queue(crate::status::queue(&mut store, now, &seen)?);
                    shown.waits.with_plans(self.plans());
                    out.show(&shown)?;
                    Ok(ExitCode::SUCCESS)
                })
            }
            FactoryCommand::Attend { name } => {
                crate::run(&cli.global, "attend", |state_dir, clock, out| {
                    std::fs::create_dir_all(state_dir)?;
                    let now = clock();
                    let mut store = open_store(state_dir, now)?;
                    let attends = tracker::Attendance::new(&mut store).attend(name, now)?;
                    out.show(&crate::status::AttendsShown(attends))?;
                    Ok(ExitCode::SUCCESS)
                })
            }
            FactoryCommand::News(args) => {
                crate::run(&cli.global, "news", |state_dir, clock, out| {
                    std::fs::create_dir_all(state_dir)?;
                    let now = clock();
                    let mut store = open_store(state_dir, now)?;
                    if let Some(upto) = args.upto {
                        let upto = upto
                            .at(now, &jiff::tz::TimeZone::system())
                            .map_err(anyhow::Error::msg)?;
                        out.show(&crate::status::read_news_up_to(
                            &store,
                            args.after,
                            upto,
                            now,
                            &self.news_tiers,
                        )?)?;
                        return Ok(ExitCode::SUCCESS);
                    }
                    let after = match args.after {
                        Some(after) => after,
                        None => match tracker::Runs::new(&mut store).open_run()? {
                            Some(run) => tracker::Cursor::before(store.sql()?, run.started_at)?,
                            None => tracker::Cursor::START,
                        },
                    };
                    let shown = match (args.wait, &args.attended_by) {
                        (Some(wait), Some(name)) => crate::status::wait_for_news_as(
                            &mut store,
                            name,
                            after,
                            wait,
                            &SystemClock,
                            &self.news_tiers,
                        )?,
                        (Some(wait), None) => crate::status::wait_for_news(
                            &store,
                            after,
                            wait,
                            &SystemClock,
                            &self.news_tiers,
                        )?,
                        (None, _) => {
                            crate::status::read_news(&store, after, now, &self.news_tiers)?
                        }
                    };
                    out.show(&shown)?;
                    Ok(ExitCode::SUCCESS)
                })
            }
            FactoryCommand::Usage => crate::run(&cli.global, "usage", |_, clock, out| {
                let file = lane::usage_file().context(
                    "the usage file is under HOME, which is not set: set HOME or WF_USAGE_FILE",
                )?;
                let mut plans = self.plans();
                let first = plans.next();
                let now = clock();
                let show = |plan: lane::Plan| {
                    crate::usage::shown(Some(plan), &plan.file(&file), self.pause_below, now)
                };
                let mut usage = first
                    .map(show)
                    .unwrap_or_else(|| crate::usage::shown(None, &file, self.pause_below, now));
                for plan in plans {
                    if Some(plan) != first
                        && !usage.other_plans.iter().any(|p| p.provider == Some(plan))
                    {
                        usage.other_plans.push(show(plan));
                    }
                }
                out.show(&usage)?;
                Ok(ExitCode::SUCCESS)
            }),
            FactoryCommand::Keep => crate::run(&cli.global, "keep", |state_dir, _, out| {
                self.keep(state_dir, out)
            }),
        };
        crate::exit_code(ran)
    }

    fn lane_kinds(&self) -> Vec<lane::LaneKind> {
        if self.kinds.is_empty() {
            vec![lane::LaneKind::queue()]
        } else {
            self.kinds.clone()
        }
    }

    fn kind_named(&self, name: Option<&str>) -> anyhow::Result<lane::LaneKind> {
        let kinds = self.lane_kinds();
        let found = match name {
            None => kinds.first(),
            Some(name) => kinds.iter().find(|kind| kind.name() == name),
        };
        found.cloned().ok_or_else(|| {
            anyhow::anyhow!(
                "{} names no kind of lane {:?}: its kinds are {}",
                self.name,
                name.unwrap_or_default(),
                kinds
                    .iter()
                    .map(lane::LaneKind::name)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
    }

    fn work_lane(
        &self,
        args: &LaneArgs,
        state_dir: &Path,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let _name = lane::hold_name(state_dir, &args.name)?;
        let _awake = crate::awake::stay_awake(&format!("lane {} is working", args.name));
        let root = crate::logging::main_checkout().context(
            "a lane works the main git checkout of the directory it runs in, even from one of its worktrees",
        )?;
        check_tools(&self.tools).map_err(anyhow::Error::msg)?;
        if let Some(drift) = self.mcp_json_drift(Some(&root)) {
            out.show(&drift)?;
        }
        let exe = Factory::exe()?;
        let submit = vec![exe.clone(), String::from("submit")];
        let os = Systemd::new();
        let clock = SystemClock;
        let mut store = open_store(state_dir, clock.now())?;
        let repo = self.repo(root);
        let lane_root = repo.root.clone();
        let clock_now = || clock.now();
        let lane_run = LaneRun {
            exe: &exe,
            state_dir,
            root: &lane_root,
            holder: &args.name,
        };
        let run_due_between_polls = |store: &mut store::Store| match crate::schedule::run_one_due(
            store,
            &self.scheduled,
            &lane_run,
            &clock_now,
            out,
        ) {
            Ok(Some(name)) => lane::Between::Ran(name),
            Ok(None) => lane::Between::NothingDue,
            Err(error) => {
                tracing::warn!(
                    name: "schedule.between_polls_failed",
                    error = %error,
                    "schedule.between_polls_failed"
                );
                lane::Between::NothingDue
            }
        };
        let mut setup = Setup {
            store: &mut store,
            os: &os,
            clock: &clock,
            worker: &*self.worker,
            named_workers: self.named_workers.clone(),
            repo,
            state_dir: state_dir.to_path_buf(),
            settings: Settings {
                tools_command: self
                    .session_tools
                    .then(|| vec![exe.clone(), String::from("mcp")]),
                labels: args.labels(),
                build: os::Build::running()?.into(),
                ..self.settings(&args.name, submit)
            },
            passed_env: self.passed_env(),
            prepare: self.prepare,
            watched: lane::Watched::default(),
            between_polls: Some(&run_due_between_polls),
            kind: None,
            taken_by: None,
            scopes: self.scoped.clone(),
        };
        let run = args.run.map(tracker::RunId);
        setup.settings.run = run;
        let mut kind = self.kind_named(args.kind.as_deref())?;
        lane::end_waits_left_open(&mut setup)?;
        let mut serve = || -> anyhow::Result<ExitCode> {
            loop {
                if let Some(run) = run {
                    let found = tracker::Runs::new(setup.store).get(run)?;
                    setup.settings.labels = tracker::LabelFilter {
                        only: found.only.clone(),
                        not: args.not.clone(),
                    };
                    let seat = tracker::lane_of_holder(&args.name).unwrap_or(u32::MAX);
                    kind = self.kind_named(found.kind_of(seat).or(args.kind.as_deref()))?;
                    if lane::stops_claiming(&args.name, &found, clock.now()).is_some()
                        && Tracker::new(setup.store).held_by(&args.name)?.is_empty()
                        && !lane::finishes_waits(&mut setup, &found)?
                    {
                        return Ok(ExitCode::SUCCESS);
                    }
                }
                let ran_scheduled = crate::schedule::run_every_due(
                    setup.store,
                    &self.scheduled,
                    &lane_run,
                    &clock_now,
                    out,
                )?;
                setup.kind = Some(kind.clone());
                let settled = lane::work(&mut setup, &self.programs, Mode::Once)?;
                for one in &settled {
                    out.show(&SettledLine::from(one))?;
                }
                if settled.is_empty()
                    && !ran_scheduled
                    && lane::claims_held(state_dir, clock.now()).is_some()
                {
                    clock.sleep(args.idle.unwrap_or(self.idle).min(lane::HELD_RELOOK));
                    continue;
                }
                if args.once || (settled.is_empty() && !ran_scheduled && args.until_empty) {
                    return Ok(ExitCode::SUCCESS);
                }
                if settled.is_empty() && !ran_scheduled {
                    clock.sleep(args.idle.unwrap_or(self.idle));
                }
            }
        };
        let stopped = serve();
        let ended = lane::end_waits_left_open(&mut setup);
        let code = stopped?;
        ended?;
        Ok(code)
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
        let hand = Hand {
            store: (),
            state_dir,
            clock,
            root: crate::logging::git_toplevel(),
            gh: self.gh.clone(),
            scopes: self.scoped.clone(),
            out,
        };
        own.run.call(matches, hand)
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
                let (function, state, root, gh, scopes) = (
                    every.run.clone(),
                    state_dir.to_path_buf(),
                    crate::logging::git_toplevel(),
                    self.gh.clone(),
                    self.scoped.clone(),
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
                            gh,
                            scopes,
                            out,
                        };
                        match &function {
                            Runs::Own(function) => function(&mut hand).err(),
                            Runs::Probes(probes) => {
                                crate::schedule::run_probes(&mut hand, probes).err()
                            }
                        }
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
        check_tools(&self.tools).map_err(anyhow::Error::msg)?;
        let clock = SystemClock;
        let store = open_store(state_dir, clock.now())?;
        let session = match (args.unit, args.attempt, args.effect) {
            (Some(unit), Some(attempt), Some(effect)) => Served::Lane(Box::new(
                lane::session_scope(&store, state_dir, tracker::UnitId(unit), attempt, effect)?,
            )),
            (None, None, None) => Served::Owner(Box::new(self.owner_session(state_dir)?)),
            (unit, attempt, effect) => anyhow::bail!(crate::mcp::some_variables_missing(
                unit.is_some(),
                attempt.is_some(),
                effect.is_some()
            )),
        };
        let serves_from = clock.now();
        let os = Systemd::new();
        let holder = match &session {
            Served::Lane(scope) => format!("mcp of unit {}", scope.unit.id),
            Served::Owner(owner) => format!("mcp of the owner's session {}", owner.scope.server),
        };
        let settings = self.settings(&holder, Vec::new());
        let mut server = Server {
            gh: self.gh.impatient(),
            factory: &self.name,
            session,
            state_dir: state_dir.to_path_buf(),
            store,
            os: &os,
            clock: &clock,
            tools: &self.tools,
            job_targets: &self.job_targets,
            passed_env: self.passed_env(),
            memory_reserve: settings.memory_reserve,
            machine_file: settings.machine_file.clone(),
            stop_timeout: settings.stop_timeout,
            poll: settings.poll,
            room_poll: settings.room_poll,
            max_attempts: settings.max_attempts,
            unanswered: lane::Unanswered::new(),
            prepare: self.prepare,
        };
        let Served::Owner(owner) = &server.session else {
            return Ok(
                match server.serve(std::io::stdin().lines(), std::io::stdout().lock())? {
                    crate::mcp::Ended::InputClosed => ExitCode::SUCCESS,
                    crate::mcp::Ended::StoreMoved(moved) => ended_for_a_moved_store(moved),
                },
            );
        };
        let owner_session = owner.scope.server.clone();
        let span = tracing::info_span!("owner_session", owner_session);
        let _entered = span.enter();
        if let Some(taking) = &owner.taking
            && let Some(holder) = taking.holder.clone()
        {
            let lock = match &owner.session_lock {
                Some(Ok(_)) => Ok(()),
                Some(Err(why)) => Err(why.clone()),
                None => Err(String::from("it knows no session to hold")),
            };
            let program = lock.and_then(|()| {
                self.owners_program(state_dir, &holder, &taking.handover, span.clone())
            });
            let started = program.is_ok();
            if let Served::Owner(owner) = &mut server.session
                && let Some(taking) = &mut owner.taking
            {
                match program {
                    Ok(program) => taking.program = Some(program),
                    Err(why) => {
                        tracing::warn!(name: "mcp.program_not_started", why, "mcp.program_not_started");
                        owner.instructions.push('\n');
                        owner
                            .instructions
                            .push_str(&format!("This session's server cannot take a unit: {why}."));
                        taking.no_program = Some(why);
                    }
                }
            }
            if started
                && let Some(held) = server.pick_up_held().map_err(anyhow::Error::msg)?
                && let Served::Owner(owner) = &mut server.session
            {
                owner.instructions.push('\n');
                owner.instructions.push_str(&crate::mcp::holds_line(&held));
            }
        }
        let Served::Owner(owner) = &server.session else {
            return Ok(ExitCode::SUCCESS);
        };
        let session_lock = match &owner.session_lock {
            Some(Err(why)) => Err(why.clone()),
            Some(Ok(_)) | None => Ok(()),
        };
        let checkout = owner.scope.checkout.clone();
        let handover = owner.taking.as_ref().map(|taking| taking.handover.clone());
        let log_its_end = |to: Timestamp| {
            lane::OwnersServer {
                owner_session: &owner_session,
                ids: &lane::SessionIds::of(|name| std::env::var(name).ok()),
                session_lock: session_lock.as_ref().copied().map_err(String::as_str),
                checkout: &checkout,
                ran: lane::CallsWanted {
                    left_to_units: handover
                        .as_ref()
                        .map(|handover| handover.units_spans.so_far())
                        .unwrap_or_default(),
                    ..lane::CallsWanted::between(serves_from, to)
                },
            }
            .log_its_end();
        };
        tracing::info!(
            name: "mcp.owner_session_started",
            owner_session = owner.scope.server,
            checkout = %owner.scope.checkout.display(),
            state_dir = %state_dir.display(),
            "mcp.owner_session_started"
        );
        let incoming = crate::mcp::stdin_or_signal()?;
        server.stop_jobs_left_by_owner_sessions();
        let signalled = std::cell::Cell::new(None);
        let lines = incoming.iter().map_while(|incoming| match incoming {
            crate::mcp::Incoming::Line(line) => Some(line),
            crate::mcp::Incoming::Ended => None,
            crate::mcp::Incoming::Signal(signal) => {
                signalled.set(Some(signal));
                None
            }
        });
        let served = server.serve(lines, std::io::stdout().lock());
        let ended_at = clock.now();
        log_its_end(ended_at);
        if let Ok(crate::mcp::Ended::StoreMoved(moved)) = served {
            return Ok(ended_for_a_moved_store(moved));
        }
        let stopped = server.stop_owner_jobs();
        served?;
        stopped?;
        Ok(match signalled.get() {
            None => ExitCode::SUCCESS,
            Some(signal) => {
                tracing::info!(
                    name: "mcp.owner_session_signalled",
                    owner_session = owner_session,
                    signal,
                    "mcp.owner_session_signalled"
                );
                ExitCode::from(u8::try_from(128 + signal).unwrap_or(u8::MAX))
            }
        })
    }

    fn owners_program(
        &self,
        state_dir: &Path,
        holder: &str,
        handover: &std::sync::Arc<lane::Handover>,
        span: tracing::Span,
    ) -> Result<std::sync::mpsc::Sender<tracker::Claim>, String> {
        let root = crate::logging::main_checkout().map_err(|why| {
            format!("a unit's work needs the main git checkout of the factory's repo: {why}")
        })?;
        let checkout = crate::logging::git_toplevel().unwrap_or_else(|| root.clone());
        let exe = os::executable()
            .map_err(|error| error.to_string())?
            .to_string_lossy()
            .into_owned();
        let taken_by = lane::TakenBy {
            holder: holder.to_owned(),
            checkout,
            ids: lane::SessionIds::of(|name| std::env::var(name).ok()),
            handover: handover.clone(),
        };
        let programs = self.programs.clone();
        let worker = self.worker.clone();
        let named_workers = self.named_workers.clone();
        let repo = self.repo(root);
        let state_dir = state_dir.to_path_buf();
        let settings = Settings {
            lease_ttl: self.owner_lease,
            tools_command: self
                .session_tools
                .then(|| vec![exe.clone(), String::from("mcp")]),
            build: os::Build::running()
                .map_err(|error| error.to_string())?
                .into(),
            ..self.settings(holder, vec![exe.clone(), String::from("submit")])
        };
        let passed_env = self.passed_env();
        let prepare = self.prepare;
        let scopes = self.scoped.clone();
        let (send, claims) = std::sync::mpsc::channel::<tracker::Claim>();
        std::thread::Builder::new()
            .name(String::from("owners-program"))
            .spawn(move || {
                let _entered = span.enter();
                let clock = SystemClock;
                let os = Systemd::new();
                let mut store = match open_store(&state_dir, clock.now()) {
                    Ok(store) => store,
                    Err(error) => {
                        tracing::error!(
                            name: "mcp.program_not_started",
                            error = %error,
                            "mcp.program_not_started"
                        );
                        return;
                    }
                };
                let handover = taken_by.handover.clone();
                for claim in claims {
                    let mut setup = Setup {
                        store: &mut store,
                        os: &os,
                        clock: &clock,
                        worker: &*worker,
                        named_workers: named_workers.clone(),
                        repo: repo.clone(),
                        state_dir: state_dir.clone(),
                        settings: settings.clone(),
                        passed_env: passed_env.clone(),
                        prepare,
                        watched: lane::Watched::default(),
                        between_polls: None,
                        kind: None,
                        taken_by: Some(taken_by.clone()),
                        scopes: scopes.clone(),
                    };
                    let settled = lane::work_one(&mut setup, &programs, &claim);
                    let next = match &settled.settle {
                        lane::Settle::Suspended { .. } => format!(
                            "Its work tree is kept, and this session holds no unit now. Once what it waits on has ended, call take with unit {} to go on with it, unless a lane took it first.",
                            settled.unit
                        ),
                        _ => String::from(
                            "This session holds no unit now: call take with a unit to work another.",
                        ),
                    };
                    handover.set(lane::Handing::Ended {
                        unit: settled.unit,
                        attempt: settled.attempt,
                        how: format!("{}. {next}", SettledLine::from(&settled).human()),
                        heard: false,
                    });
                }
            })
            .map_err(|error| format!("cannot start the thread that runs a taken unit's program: {error}"))?;
        Ok(send)
    }

    fn owner_session(&self, state_dir: &Path) -> anyhow::Result<OwnerSession> {
        let checkout = match crate::logging::git_toplevel() {
            Some(top) => top,
            None => std::env::current_dir().context("cannot read the current directory")?,
        };
        let install = self.install().ok();
        let started_as = std::env::args_os().next().map(std::path::PathBuf::from);
        let command = match (&started_as, &install) {
            (Some(started_as), Some(install)) if crate::run_image::holds(state_dir, started_as) => {
                install.cargo_run()
            }
            (Some(started_as), _) => started_as.to_string_lossy().into_owned(),
            (None, _) => self.name.clone(),
        };
        let other_code = install
            .zip(os::executable().ok())
            .and_then(|(install, exe)| {
                install.other_code_than(&checkout, store::WFACTORY_REV, &exe)
            });
        let holder = lane::SessionIds::of(|name| std::env::var(name).ok()).holder();
        let session_lock = holder
            .as_deref()
            .map(|holder| hold_session_lock(state_dir, holder));
        let holds_the_lock = matches!(session_lock, Some(Ok(_)));
        if let Some(Err(why)) = &session_lock {
            tracing::warn!(
                name: "mcp.session_lock_not_held",
                holder = holder.as_deref().unwrap_or_default(),
                why,
                "mcp.session_lock_not_held"
            );
        }
        let scope = lane::OwnerScope::new(
            checkout,
            self.owner_jobs.clone(),
            holder.clone().filter(|_| holds_the_lock),
        )
        .with_checks(self.owner_checks.clone());
        let has_programs = self.programs.kinds().next().is_some();
        let instructions = crate::mcp::owner_instructions(&crate::mcp::OwnerRules {
            factory: &self.name,
            state_dir,
            command: &command,
            jobs: &self.owner_jobs,
            checks: &self.owner_checks,
            ground_rules: &self.ground_rules,
            takes: match (has_programs, &holder) {
                (false, _) => crate::mcp::Takes::NoPrograms,
                (true, None) => crate::mcp::Takes::NoSessionId,
                (true, Some(_)) => crate::mcp::Takes::Units,
            },
            other_code,
        });
        let taking = has_programs.then(|| crate::owner_take::Taking {
            held_while_paused: self.held_while_paused(holder.as_deref()),
            holder,
            lease: self.owner_lease,
            max_attempts: self.max_attempts,
            handover: std::sync::Arc::new(lane::Handover::new()),
            program: None,
            no_program: None,
            kinds: self.lane_kinds(),
            repo: self
                .repo(crate::logging::main_checkout().unwrap_or_else(|_| scope.checkout.clone())),
            git_limit: lane::DEFAULT_GIT_LIMIT,
            gh: self.gh.clone(),
        });
        Ok(OwnerSession {
            scope,
            instructions,
            taking,
            started: Vec::new(),
            checks: lane::OwnerChecks::new(),
            session_lock,
        })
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
            expects: self.expects.clone(),
            lease_ttl: self.lease,
            max_attempts: self.max_attempts,
            max_sessions: self.max_sessions,
            max_refusals: self.max_refusals,
            queue_cap: self.queue_cap,
            memory_reserve: self.memory_reserve,
            poll: self.poll,
            machine_file: Some(jobs::machine_file()),
            usage_file: lane::usage_file(),
            pause_below: self.pause_below,
            probes: self.probe_names(),
            gh: self.gh.clone(),
            builds_kept_unused: self.builds_kept_unused,
            ..Settings::new(holder, submit, os::ThisBuild::Running)
        }
    }

    fn land(&self, args: &LanderArgs, state_dir: &Path, out: Output) -> anyhow::Result<ExitCode> {
        let of = lane::LanderOf::chosen(self.scoped.as_ref(), args.scope.as_deref())?;
        let _lander = lane::hold_lander(state_dir, &self.branch, of.scope())?;
        let _awake = crate::awake::stay_awake(&match of.scope() {
            None => format!("the lander of {} is landing", self.branch),
            Some(scope) => format!("the lander of scope {scope} on {} is landing", self.branch),
        });
        let root = crate::logging::main_checkout().context(
            "a lander works the main git checkout of the directory it runs in, even from one of its worktrees",
        )?;
        let os = Systemd::new();
        let clock = SystemClock;
        let mut store = open_store(state_dir, clock.now())?;
        let mut setup = Setup {
            store: &mut store,
            os: &os,
            clock: &clock,
            worker: &*self.worker,
            named_workers: self.named_workers.clone(),
            repo: self.repo(root),
            state_dir: state_dir.to_path_buf(),
            settings: Settings {
                build: os::Build::running()?.into(),
                ..self.settings(&of.holder(), Vec::new())
            },
            passed_env: self.passed_env(),
            prepare: self.prepare,
            watched: lane::Watched::default(),
            between_polls: None,
            kind: None,
            taken_by: None,
            scopes: self.scoped.clone(),
        };
        lane::end_waits_left_open(&mut setup)?;
        let mut serve = || -> anyhow::Result<ExitCode> {
            loop {
                let settled = lane::land_queue(&mut setup, self.lander, &of, Mode::Once)?;
                for one in &settled {
                    out.show(&LandingLine::from(one))?;
                }
                if args.once {
                    return Ok(ExitCode::SUCCESS);
                }
                if settled.is_empty() {
                    if args.until_empty && of.is_quiet(setup.store, clock.now())? {
                        return Ok(ExitCode::SUCCESS);
                    }
                    clock.sleep(args.idle.unwrap_or(self.idle));
                }
            }
        };
        let stopped = serve();
        let ended = lane::end_waits_left_open(&mut setup);
        let code = stopped?;
        ended?;
        Ok(code)
    }
}

impl Factory {
    pub(crate) fn land_stacks(
        &self,
        args: &StackLanderArgs,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let Some((check, gate_status)) = &self.stack_lander else {
            anyhow::bail!(crate::stack_lander::NOT_SET_UP);
        };
        std::fs::create_dir_all(state_dir)?;
        let mut store = open_store(state_dir, clock())?;
        let kept_by = match args.run {
            Some(run) => Some(crate::stack_lander::KeptBy {
                run: tracker::RunId(run),
                build: os::Build::running()?,
            }),
            None => None,
        };
        let _held = match crate::stack_lander::hold(
            state_dir,
            &self.branch,
            kept_by.as_ref(),
            &mut store,
            args.idle,
        )? {
            Ok(held) => held,
            Err(let_go) => return Ok(crate::stack_lander::ended_between_gates(let_go)),
        };
        let _awake =
            crate::awake::stay_awake(&format!("the stack lander of {} is landing", self.branch));
        let root = crate::logging::main_checkout().context(
            "a stack lander lands on the branch of the git checkout it runs in, and this directory is not in one",
        )?;
        let state_dir = std::path::absolute(state_dir)?;
        let os = Systemd::new();
        let mut lander = self
            .lander_of_stacks(root, &state_dir, gate_status)
            .most(args.most);
        let ended_by = crate::job::ending_signals()?;
        let mut gate = crate::stack_lander::GateJobs {
            kept_by,
            ..self.gate_jobs(&mut store, &os, check, &state_dir, clock, &ended_by)
        };
        crate::stack_lander::land(&mut lander, &mut gate, args, out)
    }

    fn lander_of_stacks(
        &self,
        root: std::path::PathBuf,
        state_dir: &Path,
        gate_status: &str,
    ) -> lane::StackLander {
        lane::StackLander::new(self.gh.clone(), self.repo(root), state_dir, gate_status)
            .most_ignored_bytes(self.stack_lander_keeps)
            .resolve_with(self.stack_lander_resolvers.clone())
            .home(std::env::var_os("HOME").map(std::path::PathBuf::from))
    }

    fn gate_jobs<'a>(
        &self,
        store: &'a mut store::Store,
        os: &'a dyn Os,
        check: &'a lane::RunCheck,
        state_dir: &Path,
        clock: &'a dyn Fn() -> Timestamp,
        ended_by: &'a std::sync::mpsc::Receiver<i32>,
    ) -> crate::stack_lander::GateJobs<'a> {
        crate::stack_lander::GateJobs {
            store,
            os,
            policy: jobs::Policy {
                memory_reserve: self.memory_reserve,
                machine_file: Some(jobs::machine_file()),
                ..jobs::Policy::default()
            },
            check,
            env: self.passed_env(),
            output_dir: state_dir.join(lane::JOBS_DIR),
            poll: self.poll,
            room_poll: lane::DEFAULT_ROOM_POLL,
            clock,
            ended_by,
            ended: None,
            round_failed: false,
            kept_by: None,
        }
    }

    fn lacks_a_stack_lander(&self, run: &tracker::Run) -> bool {
        self.stack_lander.is_some() && !run.stack_lander
    }

    fn exe() -> anyhow::Result<String> {
        Ok(os::executable()?.to_string_lossy().into_owned())
    }

    fn up(
        &self,
        args: &UpArgs,
        acting: &Acting,
        state_dir: &Path,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let root = crate::logging::main_checkout().context(
            "up keeps lanes working the main git checkout of the directory it runs in, even from one of its worktrees",
        )?;
        if args.back {
            let line = self.back_on(
                &crate::up::systemd(),
                root,
                acting,
                state_dir,
                (&SystemClock, args.dry_run),
            )?;
            out.show(&line)?;
            return Ok(ExitCode::SUCCESS);
        }
        let exe = os::executable()?;
        let exe = exe.canonicalize().unwrap_or(exe);
        let built_from = std::env::var_os(crate::install::BUILT_FROM_ENV)
            .filter(|checkout| !checkout.is_empty())
            .map(std::path::PathBuf::from);
        let top = crate::logging::git_toplevel();
        if let Some(refused) =
            crate::install::a_worktrees_build(&exe, built_from.as_deref(), top.as_deref(), &root)
        {
            anyhow::bail!(refused);
        }
        if let Some(refused) = self.unrunnable_requirements() {
            anyhow::bail!(refused);
        }
        let os = crate::up::systemd();
        match self.up_on(&os, (&root, &exe), args, acting, state_dir, &SystemClock)? {
            Upped::Opened(line) => out.show(&*line)?,
            Upped::Previewed(line) => out.show(&line)?,
            Upped::HeldUp(line) => {
                out.show(&line)?;
                anyhow::bail!(crate::up::hand_back_refused(
                    line.held_up(),
                    crate::up::WaitedForQuiet::asked_by(args),
                ));
            }
        }
        Ok(ExitCode::SUCCESS)
    }

    fn back_on(
        &self,
        os: &dyn Os,
        root: std::path::PathBuf,
        acting: &Acting,
        state_dir: &Path,
        (clock, dry_run): (&dyn Clock, bool),
    ) -> anyhow::Result<crate::move_back::BackLine> {
        crate::move_back::move_back(
            &crate::move_back::Ground {
                os,
                clock,
                factory: &self.name,
                state_dir: &std::path::absolute(state_dir)?,
                repo: &self.repo(root),
                gh: &self.gh,
                passed_env: self.passed_env(),
                acting,
            },
            dry_run,
        )
    }

    fn up_on(
        &self,
        os: &dyn Os,
        (root, exe): (&Path, &Path),
        args: &UpArgs,
        acting: &Acting,
        state_dir: &Path,
        clock: &dyn Clock,
    ) -> anyhow::Result<Upped> {
        if let Some(refused) = crate::up::no_manager(os) {
            anyhow::bail!(refused);
        }
        let services_env = || os.environment().unwrap_or_default();
        if let Some(refused) = self.missing_github_sign_in(root, services_env)? {
            anyhow::bail!(refused);
        }
        if args.stack_lander == Some(true) && self.stack_lander.is_none() {
            anyhow::bail!(crate::stack_lander::NOT_SET_UP);
        }
        let lingering = os.lingering();
        std::fs::create_dir_all(state_dir)?;
        let state_dir = std::path::absolute(state_dir)?;
        let asked_at = clock.now();
        let until = args
            .until
            .map(|until| until.stop_time(asked_at, &jiff::tz::TimeZone::system()))
            .transpose()
            .map_err(anyhow::Error::msg)?
            .unwrap_or_default();
        let only = crate::up::only(&args.only).map_err(anyhow::Error::msg)?;
        let mut kinds = Vec::new();
        for (name, lanes) in &args.kind {
            let kind = self.kind_named(Some(name))?;
            kinds.extend((0..*lanes).map(|_| kind.name().to_owned()));
        }
        let by_kind = !args.kind.is_empty();
        let up = tracker::Up {
            lanes: if by_kind {
                Some(u32::try_from(kinds.len())?)
            } else {
                args.lanes
            },
            kinds: by_kind.then_some(kinds),
            until,
            only,
            grace: args.grace,
            stack_lander: args.stack_lander,
        };
        let build = os::Build::running()?;
        let settings = self.settings_that_change(os, &state_dir, &args.change_setting)?;
        if let Some(refused) = settings.refused.as_ref().filter(|_| !args.dry_run) {
            anyhow::bail!(refused.clone());
        }
        let look = |changes: Vec<crate::up::SettingChange>| {
            let replays = args.dry_run || !changes.is_empty();
            let in_flight = self.in_flight(&state_dir, root, &build, replays)?;
            anyhow::Ok(crate::up::InFlight {
                settings: changes,
                ..in_flight
            })
        };
        let refuse_ungranted = |in_flight: &crate::up::InFlight, at| -> anyhow::Result<()> {
            if let Some(run) = &in_flight.run {
                let needed = up.grants_needed(run, at)?;
                tracker::grants_used(acting, run.id, &needed, &in_flight.grants)?;
            }
            Ok(())
        };
        let looked_at = clock.now();
        let first = match look(settings.changes.clone()) {
            Ok(first) => {
                let names_lanes = by_kind || args.lanes.is_some();
                if first.run.is_none() && !names_lanes && !args.dry_run {
                    return Err(tracker::Error::FirstUpNeedsLanes.into());
                }
                if !args.dry_run {
                    refuse_ungranted(&first, looked_at)?;
                }
                first
            }
            Err(error) if args.hand_back => {
                tracing::warn!(name: "up.in_flight_unknown", why = %error, "up.in_flight_unknown");
                crate::up::InFlight {
                    settings: settings.changes,
                    ..crate::up::InFlight::default()
                }
            }
            Err(error) => return Err(error.context(crate::up::PREVIEW_FAILED)),
        };
        let claims = std::cell::RefCell::new(None);
        let (in_flight, waited) = match args.when_quiet {
            None => (first, None),
            Some(limit) => {
                let limit_ends = asked_at.saturating_add(limit)?;
                let give_up_at = match until {
                    tracker::StopTime::At(stop) => limit_ends.min(stop),
                    tracker::StopTime::Clear | tracker::StopTime::Keep => limit_ends,
                };
                if args.hold_claims {
                    let why = crate::up::why_claims_are_held(&first, &build);
                    claims.replace(Some(lane::ClaimHold::begin(
                        &state_dir, &why, give_up_at, clock,
                    )?));
                }
                let look_again = || {
                    if let Some(claims) = claims.borrow_mut().as_mut() {
                        claims.still_waits();
                    }
                    let named = &args.change_setting;
                    look(self.settings_that_change(os, &state_dir, named)?.changes)
                };
                let (mut in_flight, waited) =
                    crate::up::when_quiet((first, looked_at), &look_again, give_up_at, clock)
                        .context(crate::up::PREVIEW_FAILED)?;
                let lapsed = match claims.borrow_mut().as_mut() {
                    Some(claims) if in_flight.holds_up() == 0 => {
                        let lapsed = claims.has_lapsed();
                        claims.begin_the_move()?;
                        lapsed
                    }
                    _ => false,
                };
                if lapsed {
                    in_flight = look_again().context(crate::up::PREVIEW_FAILED)?;
                }
                (in_flight, Some(waited))
            }
        };
        let now = clock.now();
        let sign_ins_until = |stop| {
            self.worker_sign_ins(root, services_env)
                .into_iter()
                .filter_map(|(plan, sign_in)| crate::up::SignInLine::of(plan, sign_in, stop, now))
                .collect::<Vec<_>>()
        };
        let stop = match until {
            tracker::StopTime::At(at) => Some(at),
            tracker::StopTime::Clear => None,
            tracker::StopTime::Keep => in_flight.run.as_ref().and_then(|run| run.until),
        };
        if args.dry_run {
            return Ok(Upped::Previewed(
                in_flight
                    .line(build, lingering, sign_ins_until(stop), now)
                    .telling_how_to_settle(settings.how_to_settle),
            ));
        }
        if let Some(run) = waited.and_then(|waited| waited.stopped(in_flight.run.as_ref(), now)) {
            return Err(tracker::Error::RunStoppedInTheWait(run).into());
        }
        if waited.is_some() {
            let named = &args.change_setting;
            if let Some(refused) = self.settings_that_change(os, &state_dir, named)?.refused {
                anyhow::bail!(refused);
            }
        }
        if waited.is_some() {
            refuse_ungranted(&in_flight, now)?;
        }
        if in_flight.holds_up() > 0 && !args.hand_back {
            return Ok(Upped::HeldUp(in_flight.line(
                build,
                lingering,
                sign_ins_until(stop),
                now,
            )));
        }
        if let Some(until) = waited.and_then(|_| until.passed(now)) {
            return Err(tracker::Error::StopTimePassedInTheWait(until).into());
        }
        let mut image = crate::run_image::copy(&state_dir, &build, exe)?;
        let running_keeper = crate::up::open_runs_keeper(&state_dir)?;
        let mut leaving =
            crate::way_back::Leaving::new(&image, os, clock, &state_dir, running_keeper);
        let moved = (|| {
            let mut store =
                crate::commands::open_store_to_move_the_run(&state_dir, now, |standing| {
                    leaving.leave(standing, &build)
                })?;
            if store.migrated_on_open() {
                leaving.may_have_left();
                crate::up::warn_about_older_wf();
            }
            let mut runs = tracker::Runs::new(&mut store).acting(acting);
            let opened = match waited {
                None => runs.up(&up, now),
                Some(waited) => runs.up_after_a_wait(&up, waited, || clock.now()),
            }?;
            let name = crate::up::keeper_name(&store)?;
            let keeper = crate::up::KeeperService {
                factory: &self.name,
                exe: &image.publish()?.to_string_lossy(),
                state_dir: &state_dir,
                root,
                env: self.passed_env(),
            };
            leaving.may_have_left();
            let started =
                crate::up::start_keeper(os, &keeper.service(name.clone()), &opened.run, &build)?;
            anyhow::Ok((opened, name, started, store))
        })();
        let (opened, name, started, mut store) = match moved {
            Ok(moved) => moved,
            Err(error) => {
                leaving.failed();
                return Err(error);
            }
        };
        let (way_back, no_way_back) = leaving.moved();
        drop(image);
        if let Some(claims) = claims.into_inner() {
            if !opened.new
                && let Err(error) = crate::up::wait_for_the_lanes_to_move(
                    &mut store,
                    os,
                    &opened.run,
                    &build,
                    clock,
                )
            {
                tracing::warn!(
                    name: "up.lanes_not_seen_moved",
                    run = opened.run.id.0,
                    why = %format!("{error:#}"),
                    "up.lanes_not_seen_moved: a lane on the old wf build may claim before it is stopped"
                );
            }
            drop(claims);
        }
        let sign_ins = sign_ins_until(opened.run.until);
        Ok(Upped::Opened(Box::new(crate::up::UpLine {
            moves: !opened.new && !opened.run.on_build(&build),
            no_stack_lander: self.lacks_a_stack_lander(&opened.run),
            run: opened.run,
            new: opened.new,
            keeper: name.to_string(),
            installed: crate::up::installed_name(started.installed),
            lingering,
            build,
            unit_scopes: self.unit_scopes(),
            settings: in_flight.settings,
            in_flight: in_flight.units,
            sign_ins,
            way_back,
            no_way_back,
            now,
        })))
    }

    fn settings_that_change(
        &self,
        os: &dyn Os,
        state_dir: &Path,
        named: &[String],
    ) -> anyhow::Result<SettingsThatChange> {
        let Some(keeper) = crate::up::open_runs_keeper(state_dir)? else {
            return Ok(SettingsThatChange::default());
        };
        let changes = crate::up::changes_to_the_keepers(os, &keeper, &self.passed_env())?;
        let unnamed = crate::up::unnamed_changes(&changes, named);
        let how_to_settle =
            (!unnamed.is_empty()).then(|| crate::up::how_to_settle(&self.name, &keeper, &unnamed));
        Ok(SettingsThatChange {
            refused: how_to_settle
                .as_ref()
                .map(|how| crate::up::settings_refused(&unnamed, how)),
            changes,
            how_to_settle,
        })
    }

    fn in_flight(
        &self,
        state_dir: &Path,
        root: &Path,
        build: &os::Build,
        always: bool,
    ) -> anyhow::Result<crate::up::InFlight> {
        let live = state_dir.join(crate::commands::DATABASE_FILE);
        if !live.exists() {
            return Ok(crate::up::InFlight::default());
        }
        let dir = tempfile::Builder::new()
            .prefix(crate::up::PREVIEW_DIR_PREFIX)
            .tempdir_in(state_dir)?;
        let mut store =
            store::Store::read_a_copy(&live, &dir.path().join(crate::commands::DATABASE_FILE))
                .with_context(|| {
                    format!("cannot read a copy of the state at {}", live.display())
                })?;
        let runs = tracker::Runs::new(&mut store);
        let run = runs.open_run()?;
        let grants = runs.grants()?;
        if !always && run.as_ref().is_some_and(|run| run.on_build(build)) {
            return Ok(crate::up::InFlight {
                run,
                grants,
                ..crate::up::InFlight::default()
            });
        }
        let os = Systemd::new();
        let clock = SystemClock;
        let mut setup = Setup {
            store: &mut store,
            os: &os,
            clock: &clock,
            worker: &*self.worker,
            named_workers: self.named_workers.clone(),
            repo: self.repo(root.to_path_buf()),
            state_dir: state_dir.to_path_buf(),
            settings: Settings {
                build: build.clone().into(),
                ..self.settings(crate::up::PREVIEW_HOLDER, Vec::new())
            },
            passed_env: self.passed_env(),
            prepare: self.prepare,
            watched: lane::Watched::default(),
            between_polls: None,
            kind: None,
            taken_by: None,
            scopes: self.scoped.clone(),
        };
        let units = lane::preview(&mut setup, &self.programs, self.lander)?;
        Ok(crate::up::InFlight {
            run,
            units,
            grants,
            ..crate::up::InFlight::default()
        })
    }

    fn down(
        &self,
        os: &dyn Os,
        args: &DownArgs,
        acting: &Acting,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        std::fs::create_dir_all(state_dir)?;
        let mut store = open_store(state_dir, clock())?;
        let run = tracker::Runs::new(&mut store)
            .acting(acting)
            .down(args.now, clock())?;
        let name = crate::up::keeper_name(&store)?;
        if let Err(error) = os.start_service(&name, false) {
            tracing::warn!(name: "down.keeper_not_started", why = %error, "down.keeper_not_started");
        }
        out.show(&crate::up::DownLine { run, now: args.now })?;
        Ok(ExitCode::SUCCESS)
    }

    fn unit_scopes(&self) -> Vec<String> {
        self.scoped
            .as_ref()
            .map(lane::Scopes::unit_scope_names)
            .unwrap_or_default()
    }

    fn keep(&self, state_dir: &Path, out: Output) -> anyhow::Result<ExitCode> {
        let _held = lane::hold_keeper(state_dir)?;
        let root = crate::logging::main_checkout()
            .context("the keeper runs in the factory's main git checkout")?;
        let exe = Factory::exe()?;
        let os = crate::up::systemd();
        let clock = SystemClock;
        let mut store = match open_store(state_dir, clock.now()) {
            Ok(store) => store,
            Err(error) => return Ok(ExitCode::from(crate::up::keeper_cannot_open(error)?)),
        };
        let passed_env = self.passed_env();
        let state = state_dir.to_string_lossy().into_owned();
        let scoped = self.scoped.is_some();
        let launch = |member: lane::Member, run: &tracker::Run| {
            let mut command = vec![exe.clone(), String::from("--state-dir"), state.clone()];
            command.extend(member_arguments(member, scoped, run));
            jobs::Request {
                sandbox: None,
                command,
                dir: root.clone(),
                env: passed_env.clone(),
                output_dir: state_dir.join(lane::JOBS_DIR),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
                stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
                time_limit: None,
                tag: None,
            }
        };
        let on_down = self.on_down;
        let mut down_store = open_store(state_dir, clock.now())?;
        let mut run_on_down = |down_store: &mut store::Store| -> Result<(), String> {
            let Some(hook) = on_down else {
                return Ok(());
            };
            let mut hand = crate::hand::Hand {
                store: down_store,
                state_dir,
                clock: &crate::now,
                root: Some(root.clone()),
                gh: self.gh.clone(),
                scopes: self.scoped.clone(),
                out,
            };
            hook(&mut hand)
        };
        let file_build = |file: &Path| os::Build::of_file(file);
        let mut keeper = lane::Keeper::new(
            &mut store,
            &os,
            &clock,
            &launch,
            os::Build::running()?,
            &file_build,
        )
        .with_scopes(self.scoped.as_ref());
        let kept = crate::up::keep(&mut keeper, &mut down_store, &mut run_on_down, |store| {
            crate::run_image::tidy(state_dir, &exe, store, &os)
        })?;
        tracing::info!(name: "keeper.ended", kept = ?kept, "keeper.ended");
        Ok(ExitCode::from(crate::up::keeper_exit(&kept)))
    }
}

fn member_arguments(member: lane::Member, scoped: bool, run: &tracker::Run) -> Vec<String> {
    match member {
        lane::Member::Lane(lane) => vec![
            String::from("lane"),
            String::from("--name"),
            tracker::lane_holder(lane),
            String::from("--run"),
            run.id.to_string(),
        ],
        lane::Member::Lander if scoped => vec![
            String::from("lander"),
            String::from("--scope"),
            String::from(lane::SHARED_SCOPE),
        ],
        lane::Member::Lander => vec![String::from("lander")],
        lane::Member::StackLander => vec![
            String::from("stack-lander"),
            String::from("--run"),
            run.id.to_string(),
        ],
        lane::Member::ScopeLander { scope, .. } => vec![
            String::from("lander"),
            String::from("--scope"),
            scope,
            String::from("--until-empty"),
        ],
    }
}

fn ended_for_a_moved_store(moved: store::Moved) -> ExitCode {
    moved.log_the_end();
    ExitCode::from(store::MOVED_EXIT)
}

#[derive(Debug, Serialize)]
struct LandingLine {
    unit: i64,
    attempt: u32,
    candidate: i64,
    outcome: &'static str,
    note: String,
}

impl From<&LanderSettled> for LandingLine {
    fn from(settled: &LanderSettled) -> LandingLine {
        let note = match &settled.wrote {
            Err(error) => format!("not recorded: {error}"),
            Ok(Some(unit)) => format!("{}: unit now {}", settled.note(), unit.state),
            Ok(None) => settled.note(),
        };
        LandingLine {
            unit: settled.unit.0,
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
            "unit {} at attempt {}, candidate {}: {}: {}",
            self.unit, self.attempt, self.candidate, self.outcome, self.note
        )
    }
}

#[derive(Default)]
struct SettingsThatChange {
    changes: Vec<crate::up::SettingChange>,
    how_to_settle: Option<String>,
    refused: Option<String>,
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
    unit: i64,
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
            (lane::Settle::SetAside { note }, _)
            | (lane::Settle::Suspended { on: note }, _)
            | (lane::Settle::Drop { note }, _) => note.clone(),
            (lane::Settle::Nothing, _) => String::from("the claim was lost"),
        };
        SettledLine {
            unit: settled.unit.0,
            attempt: settled.attempt,
            outcome: settled.outcome_name(),
            note,
        }
    }
}

impl Render for SettledLine {
    fn human(&self) -> String {
        format!(
            "unit {} at attempt {}: {}: {}",
            self.unit, self.attempt, self.outcome, self.note
        )
    }
}

#[cfg(test)]
mod words_tests;

#[cfg(test)]
mod owner_act_tests;

#[cfg(test)]
mod settings_tests;

#[cfg(test)]
mod move_back_tests;
#[cfg(test)]
mod way_back_tests;

#[cfg(test)]
mod tests {
    use std::path::Path;

    use clap::Parser;
    use os::{Lingering, Scripted};

    use super::{Factory, member_arguments};
    use crate::cli::{FactoryCli, FactoryCommand};
    use crate::output::Render;
    use crate::up::Upped;

    fn asks_no_worker() -> Factory {
        Factory::new("f").env("PATH", "/no-worker-here")
    }

    fn up_said(os: &Scripted, dir: &Path, words: &[&str]) -> Result<String, String> {
        up_of(&asks_no_worker(), os, dir, words)
    }

    pub(super) struct Sleeps<'a> {
        pub(super) now: std::cell::Cell<jiff::Timestamp>,
        pub(super) on_sleep: &'a dyn Fn(jiff::Timestamp),
    }

    impl lane::Clock for Sleeps<'_> {
        fn now(&self) -> jiff::Timestamp {
            self.now.get()
        }

        fn awake(&self) -> jiff::SignedDuration {
            self.now.get().duration_since(jiff::Timestamp::UNIX_EPOCH)
        }

        fn sleep(&self, duration: jiff::SignedDuration) {
            self.now.set(self.now.get() + duration);
            (self.on_sleep)(self.now.get());
        }
    }

    fn up_of(
        factory: &Factory,
        os: &Scripted,
        dir: &Path,
        words: &[&str],
    ) -> Result<String, String> {
        up_sleeping(factory, os, dir, words, &|_| panic!("up waited unasked"))
    }

    fn up_sleeping(
        factory: &Factory,
        os: &Scripted,
        dir: &Path,
        words: &[&str],
        on_sleep: &dyn Fn(jiff::Timestamp),
    ) -> Result<String, String> {
        let owner = tracker::Acting::default();
        up_acting(factory, os, dir, (&owner, words), on_sleep)
    }

    fn up_acting(
        factory: &Factory,
        os: &Scripted,
        dir: &Path,
        (acting, words): (&tracker::Acting, &[&str]),
        on_sleep: &dyn Fn(jiff::Timestamp),
    ) -> Result<String, String> {
        let cli = FactoryCli::try_parse_from(["f", "up"].iter().chain(words)).unwrap();
        let FactoryCommand::Up(args) = cli.command else {
            panic!("up parses as up");
        };
        let upped = factory.up_on(
            os,
            (dir, Path::new("/bin/f")),
            &args,
            acting,
            &dir.join("state"),
            &Sleeps {
                now: std::cell::Cell::new(jiff::Timestamp::UNIX_EPOCH),
                on_sleep,
            },
        );
        match upped {
            Ok(Upped::Opened(line)) => Ok(line.human()),
            Ok(Upped::Previewed(line) | Upped::HeldUp(line)) => Ok(line.human()),
            Err(error) => Err(format!("{error:#}")),
        }
    }

    fn open_run(dir: &Path) -> Option<tracker::Run> {
        let mut store =
            crate::commands::open_store(&dir.join("state"), jiff::Timestamp::UNIX_EPOCH).unwrap();
        tracker::Runs::new(&mut store).open_run().unwrap()
    }

    #[test]
    fn status_knows_all_work_only_when_no_lane_takes_from_a_tracker_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let queue = lane::IssueQueue {
            repository: |_| Err(String::from("no repository")),
            label: "ready",
            kind: "issue",
            prerequisites: None,
            holds: None,
        };
        let knows = |factory: &Factory| {
            factory
                .queue_seen(dir.path(), jiff::Timestamp::UNIX_EPOCH)
                .lists_all_work
        };
        assert!(knows(&Factory::new("f")));
        let issues = Factory::new("f").issue_lane("issues", queue);
        assert!(knows(&issues));
        let issues = issues.queued_lane("measurements", &["measuring"]);
        assert!(knows(&issues));
        assert!(!knows(&issues.lane("board", |_| {
            Ok(lane::Took::Nothing(tracker::Wait::Empty))
        })));
    }

    #[test]
    fn up_and_its_dry_run_name_the_logout_a_run_does_not_outlive_only_while_lingering_is_not_on() {
        let dir = tempfile::tempdir().unwrap();
        let os = Scripted::new();
        for words in [&["--dry-run"][..], &["--lanes", "1"], &["--dry-run"]] {
            os.set_lingering(Lingering::Off);
            let off = up_said(&os, dir.path(), words).unwrap();
            assert!(
                off.contains("the run ends at your last logout")
                    && off.contains("reboot")
                    && off.contains("loginctl enable-linger"),
                "{words:?}: {off}"
            );
            os.set_lingering(Lingering::Unknown {
                why: String::from("permission denied"),
            });
            let unknown = up_said(&os, dir.path(), words).unwrap();
            assert!(
                unknown.contains("unknown") && unknown.contains("permission denied"),
                "{words:?}: {unknown}"
            );
            os.set_lingering(Lingering::On);
            let on = up_said(&os, dir.path(), words).unwrap();
            assert!(
                !on.contains("logout") && !on.contains("linger"),
                "{words:?}: {on}"
            );
        }
        assert_eq!(open_run(dir.path()).unwrap().lanes, 1);
    }

    fn works_in_a_tree(
        cx: &mut lane::Cx<'_>,
        _: &tracker::Unit,
    ) -> Result<lane::Outcome, lane::Stop> {
        cx.workspace()?;
        Ok(lane::Outcome::Finished {
            note: String::new(),
        })
    }

    fn holds_up_a_move(dir: &Path) -> tracker::Claim {
        let at = jiff::Timestamp::UNIX_EPOCH;
        std::fs::create_dir_all(dir.join("state")).unwrap();
        let mut store = crate::commands::open_store(&dir.join("state"), at).unwrap();
        let mut tracker = tracker::Tracker::new(&mut store);
        tracker.add("say hello", "", "unit", at).unwrap();
        let day = jiff::SignedDuration::from_hours(24);
        let claim = tracker.claim("lane-1", day, at).unwrap().unwrap();
        store
            .sql()
            .unwrap()
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at, build)
                 VALUES (?1, ?2, 0, 'session', '{}', 0, ?3)",
                rusqlite::params![
                    claim.unit.id.0,
                    claim.attempt,
                    os::Build::of(b"earlier").hex()
                ],
            )
            .unwrap();
        claim
    }

    #[test]
    fn up_when_quiet_moves_once_the_unit_in_the_way_is_through() {
        let dir = tempfile::tempdir().unwrap();
        let claim = holds_up_a_move(dir.path());
        let factory = asks_no_worker().program("unit", works_in_a_tree);
        let os = Scripted::new();
        let words = ["--lanes", "1"];
        let held = up_of(&factory, &os, dir.path(), &words).unwrap();
        assert!(held.contains("is handed back at step 0"), "{held}");
        assert_eq!(open_run(dir.path()), None);
        let sleeps = std::cell::Cell::new(0);
        let said = up_sleeping(
            &factory,
            &os,
            dir.path(),
            &["--lanes", "1", "--when-quiet", "2h"],
            &|now| {
                assert_eq!(open_run(dir.path()), None, "nothing moves while it waits");
                sleeps.set(sleeps.get() + 1);
                if sleeps.get() == 3 {
                    finish(dir.path(), &claim, now);
                }
            },
        )
        .unwrap();
        assert!(said.starts_with("opened run 1"), "{said}");
        assert_eq!(sleeps.get(), 3);
        assert_eq!(open_run(dir.path()).unwrap().lanes, 1);
    }

    fn held(dir: &Path, now: jiff::Timestamp) -> Option<lane::ClaimsHeld> {
        lane::claims_held(&dir.join("state"), now)
    }

    #[test]
    fn up_holds_claims_while_it_waits_and_until_the_last_old_lane_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let claim = holds_up_a_move(dir.path());
        opens_a_run_on_an_earlier_build(dir.path(), tracker::StopTime::Clear);
        let os = Scripted::new();
        let old_lane = |act: &dyn Fn(&mut jobs::Jobs<'_>)| {
            let at = jiff::Timestamp::UNIX_EPOCH;
            let mut store = crate::commands::open_store(&dir.path().join("state"), at).unwrap();
            act(&mut jobs::Jobs::new(&mut store, &os));
        };
        old_lane(&|jobs| {
            let request = jobs::Request {
                sandbox: None,
                command: vec![String::from("lane")],
                dir: dir.path().to_path_buf(),
                env: Default::default(),
                output_dir: dir.path().join("jobs"),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
                stop_timeout: std::time::Duration::from_secs(1),
                time_limit: None,
                tag: Some(String::from("run1.m1.n1")),
            };
            jobs.launch(&request, "keeper", jiff::Timestamp::UNIX_EPOCH)
                .unwrap();
        });
        let factory = asks_no_worker().program("unit", works_in_a_tree);
        let sleeps = std::cell::Cell::new(0);
        let said = up_sleeping(
            &factory,
            &os,
            dir.path(),
            &["--when-quiet", "2h", "--hold-claims"],
            &|now| {
                let held = held(dir.path(), now).expect("claims are held at every sleep");
                assert!(held.why.contains("move the run onto wf build"), "{held:?}");
                sleeps.set(sleeps.get() + 1);
                match sleeps.get() {
                    1 => assert!(held.until > now + jiff::SignedDuration::from_mins(119)),
                    2 => finish(dir.path(), &claim, now),
                    3 => on_the_runs(dir.path(), |runs| {
                        let run = runs.open_run().unwrap().unwrap();
                        runs.move_to_build(&run, &os::Build::running().unwrap(), || now)
                            .unwrap();
                    }),
                    4 => old_lane(&|jobs| {
                        let lane = &jobs.tagged_from("run1.m1.").unwrap()[0];
                        jobs.stop(lane.id, "keeper", "the run moved", now).unwrap();
                    }),
                    _ => panic!("up waits on after the old lane is gone"),
                }
            },
        )
        .unwrap();
        assert!(said.starts_with("changed run 1"), "{said}");
        assert_eq!(sleeps.get(), 4);
        assert_eq!(held(dir.path(), jiff::Timestamp::UNIX_EPOCH), None);
    }

    #[test]
    fn up_lets_claims_go_when_it_gives_up_and_holds_none_unless_asked() {
        for (words, holds) in [
            (&["--when-quiet", "100s", "--hold-claims"][..], true),
            (&["--when-quiet", "100s"], false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            holds_up_a_move(dir.path());
            opens_a_run_on_an_earlier_build(dir.path(), tracker::StopTime::Clear);
            let factory = asks_no_worker().program("unit", works_in_a_tree);
            let last = std::cell::Cell::new(jiff::Timestamp::UNIX_EPOCH);
            let said = up_sleeping(&factory, &Scripted::new(), dir.path(), words, &|now| {
                assert_eq!(held(dir.path(), now).is_some(), holds, "{words:?} at {now}");
                last.set(now);
            })
            .unwrap();
            assert!(said.contains("is handed back at step 0"), "{said}");
            assert_eq!(held(dir.path(), last.get()), None, "{words:?}");
        }
    }

    #[test]
    fn up_when_quiet_gives_up_at_its_length_or_the_stop_time_and_moves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        holds_up_a_move(dir.path());
        let factory = asks_no_worker().program("unit", works_in_a_tree);
        for (words, waits) in [
            (&["--when-quiet", "100s"][..], 100),
            (&["--when-quiet", "2h", "--until", "40s"], 40),
        ] {
            let last = std::cell::Cell::new(jiff::Timestamp::UNIX_EPOCH);
            let words = [&["--lanes", "1"], words].concat();
            let said = up_sleeping(&factory, &Scripted::new(), dir.path(), &words, &|now| {
                last.set(now);
            })
            .unwrap();
            assert!(said.contains("is handed back at step 0"), "{said}");
            assert_eq!(last.get().as_second(), waits, "{words:?}");
            assert_eq!(open_run(dir.path()), None);
        }
    }

    fn finish(dir: &Path, claim: &tracker::Claim, now: jiff::Timestamp) {
        let mut store = crate::commands::open_store(&dir.join("state"), now).unwrap();
        tracker::Tracker::new(&mut store)
            .finish(claim.unit.id, claim.attempt, "", now)
            .unwrap();
    }

    fn on_the_runs(dir: &Path, act: impl FnOnce(&mut tracker::Runs<'_>)) {
        let mut store =
            crate::commands::open_store(&dir.join("state"), jiff::Timestamp::UNIX_EPOCH).unwrap();
        act(&mut tracker::Runs::new(&mut store));
    }

    fn opens_a_run_on_an_earlier_build(dir: &Path, until: tracker::StopTime) {
        let at = jiff::Timestamp::UNIX_EPOCH;
        on_the_runs(dir, |runs| {
            let up = tracker::Up {
                lanes: Some(2),
                until,
                ..tracker::Up::default()
            };
            let run = runs.up(&up, at).unwrap().run;
            runs.move_to_build(&run, &os::Build::of(b"earlier"), || at)
                .unwrap();
        });
    }

    #[test]
    fn up_when_quiet_leaves_a_run_stopped_that_stopped_while_it_waited() {
        let stop = jiff::Timestamp::from_second(60).unwrap();
        for (by_down, closed, still_in_the_way) in [
            (false, false, false),
            (true, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            for more in [&[][..], &["--lanes", "1"], &["--until", "none"]] {
                let case = format!("{by_down} {closed} {still_in_the_way} {more:?}");
                let dir = tempfile::tempdir().unwrap();
                let claim = holds_up_a_move(dir.path());
                opens_a_run_on_an_earlier_build(
                    dir.path(),
                    if by_down {
                        tracker::StopTime::Clear
                    } else {
                        tracker::StopTime::At(stop)
                    },
                );
                let factory = asks_no_worker().program("unit", works_in_a_tree);
                let os = Scripted::new();
                let said = up_sleeping(
                    &factory,
                    &os,
                    dir.path(),
                    &[&["--when-quiet", "8h"], more].concat(),
                    &|now| {
                        assert!(now <= stop, "{case}: it waits on for a stopped run");
                        if now < stop {
                            return;
                        }
                        on_the_runs(dir.path(), |runs| {
                            if by_down {
                                runs.down(false, now).unwrap();
                            }
                            if closed {
                                let run = runs.open_run().unwrap().unwrap();
                                assert!(runs.close(&run, || now).unwrap());
                            }
                        });
                        if !still_in_the_way {
                            finish(dir.path(), &claim, now);
                        }
                    },
                )
                .unwrap_err();
                assert!(
                    said.contains("run 1 stopped while up waited"),
                    "{case}: {said}"
                );
                on_the_runs(dir.path(), |runs| {
                    let run = runs.get(tracker::RunId(1)).unwrap();
                    assert_eq!((run.until, run.lanes), (Some(stop), 2), "{case}");
                    assert_eq!(runs.open_run().unwrap().is_none(), closed, "{case}");
                });
                assert!(
                    !os.calls()
                        .iter()
                        .any(|call| matches!(call, os::Call::StartService { .. })),
                    "{case}: no keeper starts"
                );
            }
        }
    }

    #[test]
    fn up_when_quiet_asked_after_down_takes_the_down_back() {
        let dir = tempfile::tempdir().unwrap();
        let claim = holds_up_a_move(dir.path());
        opens_a_run_on_an_earlier_build(dir.path(), tracker::StopTime::Clear);
        on_the_runs(dir.path(), |runs| {
            runs.down(false, jiff::Timestamp::UNIX_EPOCH).unwrap();
        });
        let factory = asks_no_worker().program("unit", works_in_a_tree);
        let said = up_sleeping(
            &factory,
            &Scripted::new(),
            dir.path(),
            &["--when-quiet", "2h"],
            &|now| finish(dir.path(), &claim, now),
        )
        .unwrap();
        assert!(said.starts_with("changed run 1"), "{said}");
        assert_eq!(open_run(dir.path()).unwrap().until, None);
    }

    #[test]
    fn up_when_quiet_moves_nothing_when_the_way_clears_only_at_the_stop_time() {
        let dir = tempfile::tempdir().unwrap();
        let claim = holds_up_a_move(dir.path());
        let factory = asks_no_worker().program("unit", works_in_a_tree);
        let said = up_sleeping(
            &factory,
            &Scripted::new(),
            dir.path(),
            &["--lanes", "1", "--when-quiet", "2h", "--until", "40s"],
            &|now| {
                if now.as_second() == 40 {
                    finish(dir.path(), &claim, now);
                }
            },
        )
        .unwrap_err();
        assert!(said.contains("passed before up could move"), "{said}");
        assert_eq!(open_run(dir.path()), None);
    }

    #[test]
    fn up_when_quiet_looks_again_after_a_look_that_failed() {
        let at = jiff::Timestamp::UNIX_EPOCH;
        let looks = std::cell::Cell::new(0);
        let build = os::Build::of(b"next");
        let clock = Sleeps {
            now: std::cell::Cell::new(at),
            on_sleep: &|_| {},
        };
        let dir = tempfile::tempdir().unwrap();
        holds_up_a_move(dir.path());
        let factory = asks_no_worker().program("unit", works_in_a_tree);
        let look = || {
            looks.set(looks.get() + 1);
            match looks.get() {
                1 => factory.in_flight(&dir.path().join("state"), dir.path(), &build, false),
                2 => Err(anyhow::anyhow!("the disk was full")),
                _ => Ok(crate::up::InFlight::default()),
            }
        };
        let give_up_at = at + jiff::SignedDuration::from_hours(1);
        let first = (look().unwrap(), at);
        let (quiet, _) = crate::up::when_quiet(first, &look, give_up_at, &clock).unwrap();
        assert!(quiet.units.is_empty());
        assert_eq!(looks.get(), 3);
    }

    #[test]
    fn up_when_quiet_refuses_what_it_can_tell_is_wrong_before_it_waits_or_opens_the_store() {
        let dir = tempfile::tempdir().unwrap();
        holds_up_a_move(dir.path());
        let factory = asks_no_worker().program("unit", works_in_a_tree);
        for (words, why) in [
            (
                &["--kind", "isues=2"][..],
                "names no kind of lane \"isues\"",
            ),
            (
                &["--lanes", "1", "--only", "all", "--only", "bug"],
                "so give it alone",
            ),
            (&[], "no run is open, so up needs --lanes"),
        ] {
            let words = [&["--when-quiet", "8h"], words].concat();
            let refused = up_sleeping(&factory, &Scripted::new(), dir.path(), &words, &|_| {
                panic!("{words:?}: up waited before it refused")
            })
            .unwrap_err();
            assert!(refused.contains(why), "{words:?}: {refused}");
            let fresh = tempfile::tempdir().unwrap();
            let refused = up_said(&Scripted::new(), fresh.path(), &words).unwrap_err();
            assert!(refused.contains(why), "{words:?}: {refused}");
            let live = fresh
                .path()
                .join("state")
                .join(crate::commands::DATABASE_FILE);
            assert!(!live.exists(), "{words:?}: a refused up opened the store");
        }
        assert_eq!(open_run(dir.path()), None);
    }

    #[test]
    fn up_when_quiet_refuses_an_ungranted_change_before_it_waits_and_one_the_wait_made_ungranted() {
        let at = |minutes: i64| jiff::Timestamp::from_second(minutes * 60).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let claim = holds_up_a_move(dir.path());
        opens_a_run_on_an_earlier_build(dir.path(), tracker::StopTime::At(at(60)));
        let factory = asks_no_worker().program("unit", works_in_a_tree);
        let os = Scripted::new();
        let overseer = tracker::Acting::new("overseer-1", "a quiet night").unwrap();
        let up = |until: &str, on_sleep: &dyn Fn(jiff::Timestamp)| {
            let words = ["--when-quiet", "8h", "--until", until];
            up_acting(&factory, &os, dir.path(), (&overseer, &words), on_sleep).unwrap_err()
        };
        let refused = up("none", &|_| panic!("up waited before it refused"));
        assert!(refused.contains("`grant 1 later-stop --note"), "{refused}");
        assert_eq!(open_run(dir.path()).unwrap().until, Some(at(60)));

        let refused = up("30m", &|now| {
            on_the_runs(dir.path(), |runs| {
                let earlier = tracker::Up {
                    until: tracker::StopTime::At(at(10)),
                    ..tracker::Up::default()
                };
                runs.up(&earlier, now).unwrap();
            });
            finish(dir.path(), &claim, now);
        });
        assert!(refused.contains("`grant 1 later-stop --note"), "{refused}");
        assert_eq!(open_run(dir.path()).unwrap().until, Some(at(10)));
        assert!(!dir.path().join("state/run").exists());
    }

    #[test]
    fn up_and_its_dry_run_name_a_sign_in_that_ends_before_the_run_stops_or_within_a_week() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let factory = Factory::new("f").env("PATH", &format!("{}:/usr/bin:/bin", bin.display()));
        let said = |answer: &str, words: &[&str]| {
            let program =
                format!("#!/bin/sh\n[ \"$*\" = 'auth status --json' ] && echo '{answer}'\n");
            os::write_program(bin.join("claude"), program).unwrap();
            up_of(&factory, &Scripted::new(), dir.path(), words).unwrap()
        };
        let ends_on = |day: u32| {
            format!(r#"{{"loggedIn":true,"loginExpiresAt":"1970-01-{day:02}T00:00:00.000Z"}}"#)
        };
        for words in [
            &["--dry-run"][..],
            &["--dry-run", "--until", "100h"],
            &["--lanes", "1"],
            &["--dry-run"],
        ] {
            let warned = said(&ends_on(4), words);
            assert!(
                warned.contains("the sign-in of claude ends at 19")
                    && warned.contains("claude auth login"),
                "{words:?}: {warned}"
            );
        }
        let out = said(r#"{"loggedIn":false}"#, &["--dry-run"]);
        assert!(out.contains("claude is not signed in"), "{out}");
        for (answer, words) in [
            (ends_on(4), &["--dry-run", "--until", "48h"][..]),
            (ends_on(9), &["--dry-run"]),
            (String::from(r#"{"loggedIn":true}"#), &["--dry-run"]),
            (String::from("no such command"), &["--dry-run"]),
        ] {
            let quiet = said(&answer, words);
            assert!(!quiet.contains("claude"), "{answer} {words:?}: {quiet}");
        }
        assert!(!said(&ends_on(4), &["--until", "48h"]).contains("claude"));
        assert!(
            !said(&ends_on(4), &["--dry-run"]).contains("claude"),
            "a dry run without --until reads the open run's stop time"
        );
        assert!(said(&ends_on(4), &["--dry-run", "--until", "none"]).contains("claude"));
    }

    fn lands_stacks() -> Factory {
        let suite = lane::RunCheck {
            name: String::from("suite"),
            command: vec![String::from("run-suite")],
            time_limit: jiff::SignedDuration::from_mins(5),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            keyed: None,
            red_at_base: None,
        };
        asks_no_worker().stack_lander(suite, "gate")
    }

    #[test]
    fn up_says_a_run_without_the_stack_lander_needs_another_machine_that_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let os = Scripted::new();
        let says_so = |factory: &Factory, words: &[&str]| {
            let said = up_of(factory, &os, dir.path(), words).unwrap();
            let keeps = said.contains(", keeping the stack lander");
            assert_eq!(keeps, open_run(dir.path()).unwrap().stack_lander, "{said}");
            said.contains(crate::up::NO_STACK_LANDER)
        };
        assert!(!says_so(&asks_no_worker(), &["--lanes", "1"]));
        assert!(says_so(&lands_stacks(), &[]));
        assert!(!says_so(&lands_stacks(), &["--stack-lander"]));
        assert!(!says_so(&lands_stacks(), &["--lanes", "2"]));
        assert!(says_so(&lands_stacks(), &["--stack-lander=false"]));
    }

    #[test]
    fn the_stack_lander_gets_the_resolvers_its_factory_names() {
        let dir = tempfile::tempdir().unwrap();
        let list = lane::Resolver::new("list", ["list.txt"], |_, _| Ok(())).unwrap();
        let factory = lands_stacks().stack_lander_resolves_with(vec![list.clone()]);
        let lander = factory.lander_of_stacks(dir.path().to_path_buf(), dir.path(), "gate");
        assert_eq!(lander.resolvers(), [list]);
    }

    #[test]
    fn the_stack_lander_looks_at_its_gates_as_often_as_its_factory_looks_at_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = super::open_store(dir.path(), jiff::Timestamp::UNIX_EPOCH).unwrap();
        let (_signals, ended_by) = std::sync::mpsc::channel();
        let every = jiff::SignedDuration::from_millis(250);
        let factory = lands_stacks().looks_at_jobs_every(every);
        let (check, _) = factory.stack_lander.as_ref().unwrap();
        let gate = factory
            .gate_jobs(
                &mut store,
                &os::Scripted::new(),
                check,
                dir.path(),
                &|| jiff::Timestamp::UNIX_EPOCH,
                &ended_by,
            )
            .poll;
        assert_eq!(gate, every);
    }

    #[test]
    fn a_factory_may_not_look_at_its_jobs_more_than_ten_times_a_second() {
        let refused = |poll: jiff::SignedDuration| {
            let asked = std::panic::catch_unwind(|| Factory::new("f").looks_at_jobs_every(poll));
            asked
                .err()
                .map(|why| why.downcast_ref::<String>().unwrap().clone())
        };
        for ms in [-5, 0, 99] {
            let why = refused(jiff::SignedDuration::from_millis(ms)).unwrap();
            assert!(why.contains("is less than 100ms"), "{why}");
        }
        assert_eq!(refused(crate::cli::MIN_ROOM_POLL), None);
    }

    #[test]
    fn a_factory_with_a_queue_cap_of_nothing_is_refused_when_it_starts() {
        let refused = Factory::new("f")
            .queue_cap(0)
            .checked_queue_cap()
            .unwrap_err();
        assert!(
            refused.contains("queue_cap(0)") && refused.contains("a cap of at least one"),
            "{refused}"
        );
        assert_eq!(
            format!("{:?}", Factory::new("f").queue_cap(0).main()),
            format!("{:?}", std::process::ExitCode::FAILURE)
        );
        assert_eq!(Factory::new("f").queue_cap(1).checked_queue_cap(), Ok(()));
        assert_eq!(Factory::new("f").checked_queue_cap(), Ok(()));
    }

    #[test]
    fn a_factory_may_not_look_for_work_more_than_ten_times_a_second() {
        let looks_every = |ms| {
            std::panic::catch_unwind(|| {
                Factory::new("f").looks_for_work_every(jiff::SignedDuration::from_millis(ms))
            })
        };
        assert!(looks_every(99).is_err());
        assert!(looks_every(100).is_ok());
    }

    #[test]
    fn up_refuses_the_stack_lander_in_a_factory_that_lands_no_stacks_and_opens_no_run() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        for words in [
            &["--lanes", "1", "--stack-lander"][..],
            &["--dry-run", "--stack-lander"],
        ] {
            let refused = up_said(&Scripted::new(), dir.path(), words).unwrap_err();
            assert_eq!(refused, crate::stack_lander::NOT_SET_UP);
        }
        assert_eq!(open_run(dir.path()), None);
    }

    #[test]
    fn up_and_its_dry_run_refuse_while_no_service_manager_answers_and_open_or_move_no_run() {
        let dir = tempfile::tempdir().unwrap();
        let os = Scripted::new();
        let refuse = |words: &[&str]| {
            os.unreachable("Failed to connect to bus: No medium found");
            let refused = up_said(&os, dir.path(), words).unwrap_err();
            for part in [
                "No medium found",
                "ssh or a console",
                "loginctl enable-linger",
                "XDG_RUNTIME_DIR",
            ] {
                assert!(refused.contains(part), "{words:?}: {refused}");
            }
            os.reachable();
        };
        refuse(&["--dry-run"]);
        refuse(&["--lanes", "1"]);
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        assert_eq!(open_run(dir.path()), None, "a refused up opens no run");
        up_said(&os, dir.path(), &["--lanes", "1"]).unwrap();
        refuse(&["--dry-run"]);
        refuse(&["--lanes", "2"]);
        assert_eq!(
            open_run(dir.path()).unwrap().lanes,
            1,
            "a refused up leaves the open run as it was"
        );
    }

    #[test]
    #[should_panic(expected = "nonblank name")]
    fn blank_worker_names_are_refused() {
        Factory::new("f").named_worker(" ", lane::Codex::new("example"));
    }

    #[test]
    #[should_panic(expected = "already registered")]
    fn duplicate_worker_names_are_refused() {
        Factory::new("f")
            .named_worker("edit", lane::Codex::new("example"))
            .named_worker("edit", lane::ClaudeCode::new("example"));
    }

    #[test]
    fn an_issue_lane_or_pull_request_landing_needs_the_sign_in_the_lanes_will_have() {
        let dir = tempfile::tempdir().unwrap();
        let git = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(git.success());
        let program = dir.path().join("gh");
        os::write_program(&program, "#!/bin/sh\ntest -n \"$GH_TOKEN\"\n").unwrap();
        let plain = || {
            Factory::new("f").gh(lane::Gh {
                program: program.clone(),
                ..lane::Gh::default()
            })
        };
        let missing = |factory: &Factory, token: Option<&str>| {
            let services = token.map(|token| (String::from("GH_TOKEN"), token.to_owned()));
            factory
                .missing_github_sign_in(dir.path(), || services.into_iter().collect())
                .unwrap()
        };
        assert_eq!(missing(&plain(), None), None);
        let queue = lane::IssueQueue {
            kind: "k",
            label: "l",
            repository: |_| Ok(String::from("o/r")),
            prerequisites: None,
            holds: None,
        };
        for factory in [
            plain().issue_lane("issues", queue),
            plain().pull_requests(jiff::SignedDuration::from_mins(1)),
            plain().needs_github_sign_in(),
        ] {
            let refused = missing(&factory, None).unwrap();
            assert!(
                refused.contains("gh auth login --hostname github.com"),
                "{refused}"
            );
            assert_eq!(missing(&factory, Some("from-the-services")), None);
            let given = factory.env("GH_TOKEN", "from-the-factory");
            assert_eq!(missing(&given, None), None);
        }
    }

    #[test]
    fn a_factory_that_does_not_say_how_it_is_built_is_told_to_add_built_from() {
        let refused = Factory::new("x").install().unwrap_err().to_string();
        assert!(refused.contains("add .built_from(manifest"), "{refused}");
        let install = Factory::new("x")
            .built_from("f/Cargo.toml", "x-factory")
            .install()
            .unwrap();
        assert_eq!(install.bin, "x-factory");
        assert!(Factory::new("x").mcp_json_drift(None).is_none());
    }

    #[test]
    fn the_keeper_starts_the_one_lander_bare_the_shared_one_with_its_scope_and_a_unit_scopes_until_its_scope_is_empty()
     {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            store::Store::open(&dir.path().join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
        let run = tracker::Runs::new(&mut store)
            .up(
                &tracker::Up {
                    lanes: Some(2),
                    ..tracker::Up::default()
                },
                jiff::Timestamp::UNIX_EPOCH,
            )
            .unwrap()
            .run;
        let zelda = lane::Member::ScopeLander {
            seat: tracker::SCOPE_SEATS_FROM,
            scope: String::from("zelda"),
        };
        for (member, scoped, arguments) in [
            (lane::Member::Lander, false, vec!["lander"]),
            (
                lane::Member::Lander,
                true,
                vec!["lander", "--scope", "shared"],
            ),
            (
                zelda,
                true,
                vec!["lander", "--scope", "zelda", "--until-empty"],
            ),
            (
                lane::Member::StackLander,
                false,
                vec!["stack-lander", "--run", "1"],
            ),
            (
                lane::Member::Lane(2),
                true,
                vec!["lane", "--name", "lane-2", "--run", "1"],
            ),
        ] {
            assert_eq!(member_arguments(member, scoped, &run), arguments);
        }
    }

    fn shared_only(_: &tracker::Unit) -> String {
        String::from(lane::SHARED_SCOPE)
    }

    #[test]
    fn scopes_without_scope_of_or_scope_of_without_scopes_refuse_to_start_and_name_the_fix() {
        let shared = || lane::Scope::shared(["src/**"]).unwrap();
        let refused = Factory::new("f")
            .scope(shared())
            .checked_scopes()
            .unwrap_err();
        assert!(refused.contains("add .scope_of(fn)"), "{refused}");
        let refused = Factory::new("f")
            .scope_of(shared_only)
            .checked_scopes()
            .unwrap_err();
        assert!(
            refused.contains("add .scope(Scope::shared(patterns))"),
            "{refused}"
        );
        let refused = Factory::new("f")
            .scope(lane::Scope::new("zelda", ["fighters/zelda/**"]).unwrap())
            .scope_of(shared_only)
            .checked_scopes()
            .unwrap_err();
        assert!(refused.contains("none named \"shared\""), "{refused}");
        assert!(Factory::new("f").checked_scopes().unwrap().is_none());
        let scoped = Factory::new("f")
            .scope(shared())
            .scope_of(shared_only)
            .checked_scopes()
            .unwrap()
            .unwrap();
        assert_eq!(scoped.names(), [lane::SHARED_SCOPE]);
    }

    #[test]
    fn a_factorys_own_command_reads_the_scopes_the_factory_lands_by() {
        let mut factory = Factory::new("f")
            .scope(lane::Scope::shared(["src/**"]).unwrap())
            .scope(lane::Scope::new("zelda", ["fighters/zelda/**"]).unwrap())
            .scope_of(shared_only)
            .command(clap::Command::new("scopes"), |_, hand| {
                let names = hand.scopes().map(lane::Scopes::names);
                anyhow::ensure!(
                    names == Some(vec![lane::SHARED_SCOPE, "zelda"]),
                    "{names:?}"
                );
                Ok(())
            });
        factory.scoped = factory.checked_scopes().unwrap();
        let state_dir = tempfile::tempdir().unwrap();
        let ran = factory.own_command(
            &factory.commands[0],
            &clap::ArgMatches::default(),
            state_dir.path(),
            &crate::now,
            crate::output::Output { json: false },
        );
        assert!(ran.is_ok(), "{ran:?}");
    }

    #[test]
    fn only_the_command_that_declares_by_keeps_it_from_naming_who_acts() {
        let own = clap::Command::new("spent")
            .subcommand(clap::Command::new("unit"))
            .subcommand(clap::Command::new("jobs").arg(clap::Arg::new("by").long("by")));
        for (said, declared) in [
            (&["spent", "jobs", "--by", "memory"][..], true),
            (&["spent", "jobs"][..], true),
            (&["spent", "unit"][..], false),
            (&["spent"][..], false),
        ] {
            let asked = own.clone().try_get_matches_from(said).unwrap();
            assert_eq!(
                crate::schedule::declares_its_own_by(&own, &asked),
                declared,
                "{said:?}"
            );
        }
    }

    #[test]
    fn an_owners_session_whose_unit_another_build_handed_back_hears_why_at_its_next_call() {
        let stop = || lane::Stop::FromAnotherBuild {
            seq: 1,
            began_by: format!("wf build {}", os::Build::of(b"before")),
            build: os::Build::of(b"after"),
            journal: String::from("session {}"),
            program: String::from("session {\"prompt\":\"new\"}"),
        };
        let settled = lane::Settled {
            unit: tracker::UnitId(4),
            attempt: 2,
            settle: lane::settle_of(&Err(stop())),
            ended: Err(stop()),
            wrote: Ok(None),
        };
        let line = crate::output::Render::human(&super::SettledLine::from(&settled));
        assert_eq!(
            line,
            format!("unit 4 at attempt 2: from_another_build: {}", stop())
        );
        assert!(line.contains("handed back without counting"), "{line}");
        assert!(
            line.contains(&os::Build::of(b"after").to_string()),
            "{line}"
        );
    }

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

    #[test]
    fn an_owners_check_that_needs_a_unit_or_a_taken_name_is_refused_with_its_fix() {
        let plain = lane::RunCheck {
            name: String::from("gate"),
            command: vec![String::from("true")],
            time_limit: jiff::SignedDuration::from_mins(1),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            keyed: None,
            red_at_base: None,
        };
        let keyed = lane::RunCheck {
            keyed: lane::Keyed::reads(["src/**"]).ok(),
            ..plain.clone()
        };
        let red_at_base = lane::RunCheck {
            red_at_base: Some(lane::WhenRedAtBase::SameExit),
            ..plain.clone()
        };
        let refused = |checks: Vec<lane::RunCheck>| {
            checks
                .into_iter()
                .fold(Factory::new("f"), Factory::owner_check)
                .refused_owner_checks()
        };
        assert_eq!(refused(vec![plain.clone()]), Ok(()));
        for (checks, fix) in [
            (vec![keyed], "set keyed to None"),
            (vec![red_at_base], "set red_at_base to None"),
            (vec![plain.clone(), plain], "rename one"),
        ] {
            let why = refused(checks).err().unwrap_or_default();
            assert!(why.contains("\"gate\"") && why.contains(fix), "{why}");
        }
    }
}

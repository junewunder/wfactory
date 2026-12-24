use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use jiff::Timestamp;
use lane::{Clock, Settings, Setup};
use os::Systemd;

use super::work_lane::SettledLine;
use super::{Factory, SystemClock};
use crate::cli::McpArgs;
use crate::commands::open_store;
use crate::mcp::{OwnerSession, Served, Server, check_tools};
use crate::output::Render;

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

impl Factory {
    pub(super) fn mcp(&self, args: &McpArgs, state_dir: &Path) -> anyhow::Result<ExitCode> {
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
            new_tests_command: self.new_tests_command()?,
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
        server.remove_copies_left();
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
        server.remove_copies_left();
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

    fn new_tests_command(&self) -> anyhow::Result<Vec<String>> {
        Ok(match self.proves_new_tests {
            true => vec![
                Factory::exe()?,
                String::from(crate::new_tests::IN_A_COPY),
                String::from("--base"),
            ],
            false => Vec::new(),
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
            copies: lane::OwnerCopies::new(),
            session_lock,
        })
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
}

fn ended_for_a_moved_store(moved: store::Moved) -> ExitCode {
    moved.log_the_end();
    ExitCode::from(store::MOVED_EXIT)
}

use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use lane::{Clock, Settings, Setup};
use tracker::ServerWas;

use super::personal::ReadFrom;
use super::work_lane::SettledLine;
use super::{Factory, SystemClock};
use crate::asked_review::Reviewing;
use crate::cli::{McpArgs, TryToolsArgs};
use crate::commands::{open_store, open_store_reporting_moves};
use crate::guard::ways::Ways;
use crate::mcp::{
    Ended, Explainers, GuardsHere, OwnerSession, OwnerText, Served, Server, SessionTool,
    check_tools, send, unanswered,
};
use crate::new_tests::Proving;
use crate::opened::Opened;
use crate::output::{Output, Render};
use crate::own_build::{FailedBuild, Keeps, Moves};
use crate::room_waits::RoomWaits;
use crate::script_tools::{ScriptTools, Sources, ToolsOfAFile};
use crate::session_end::{CallsLeft, EndsAs, EndsOnce, SessionEnd};
use crate::session_input::{Closed, Lines, SessionInput, UntilClosed};
use crate::session_server;
use crate::takeover::{HandedOver, NextServer, StartedBefore, WaitedBefore};

pub const SESSION_LOCK_TRIES: u32 = 15;
pub const SESSION_LOCK_RETRY_AFTER: std::time::Duration = std::time::Duration::from_millis(200);
const AN_ENDING_SESSION_HAS: std::time::Duration = std::time::Duration::from_secs(3);
const A_CALL_HANDED_OVER_WAS_HEARD_WITHIN: SignedDuration = SignedDuration::from_mins(1);
const NO_SESSION_TO_HOLD: &str = "it knows no session to hold";
const PICKED_UP_PROGRAM_SPEAKS_WITHIN: std::time::Duration = std::time::Duration::from_secs(20);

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
                    "another server for {holder} is running, and runs its units' programs and holds its jobs: take units through that one"
                ));
            }
            Err(error) => return Err(error.to_string()),
        }
    }
}

fn session_lock_of(
    state_dir: &Path,
    holder: Option<&str>,
) -> Option<Result<std::sync::Arc<lane::NameGuard>, String>> {
    let holder = holder?;
    let lock = hold_session_lock(state_dir, holder).map(std::sync::Arc::new);
    if let Err(why) = &lock {
        tracing::warn!(
            name: "mcp.session_lock_not_held",
            holder,
            why,
            "mcp.session_lock_not_held"
        );
    }
    Some(lock)
}

fn works_out_the_build_before_an_answer_is_waited_for() {
    let _kept_for_later_asks = os::Build::running();
}

struct HandedCall<'a> {
    line: &'a str,
    refusal: &'a serde_json::Value,
    waited: Vec<WaitedBefore>,
}

impl Factory {
    pub(super) fn mcp(&self, args: &McpArgs, state_dir: &Path) -> anyhow::Result<ExitCode> {
        let _serving = crate::removal::while_in_use(state_dir)?;
        if let Some(review) = args.review {
            return self.serve_reviewer(review, state_dir);
        }
        let Some(path) = &args.takes_over else {
            return self.serve_session(args, state_dir, &mut None);
        };
        let handed = HandedOver::read(path)?;
        if args.start_only {
            check_tools(&self.tools).map_err(anyhow::Error::msg)?;
            let store = open_store(state_dir, SystemClock.now())?;
            if let (Some(unit), Some(attempt), Some(effect)) =
                (args.unit, args.attempt, args.effect)
            {
                lane::session_scope(&store, state_dir, tracker::UnitId(unit), attempt, effect)?;
            }
            return Ok(ExitCode::SUCCESS);
        }
        std::fs::remove_file(path).with_context(|| format!("cannot remove {}", path.display()))?;
        let mut not_serving_yet = Some(handed);
        let served = self.serve_session(args, state_dir, &mut not_serving_yet);
        match (served, not_serving_yet) {
            (Err(error), Some(handed)) => {
                crate::output::error(&error);
                tracing::error!(
                    name: "mcp.take_over_failed",
                    error = format!("{error:#}"),
                    "mcp.take_over_failed"
                );
                send(&mut std::io::stdout(), &handed.refusal_if_not_served)?;
                session_server::ends_for_a_newer_build(state_dir, SystemClock.now());
                Ok(ExitCode::from(store::MOVED_EXIT))
            }
            (served, _) => served,
        }
    }

    fn serve_session(
        &self,
        args: &McpArgs,
        state_dir: &Path,
        handed: &mut Option<HandedOver>,
    ) -> anyhow::Result<ExitCode> {
        check_tools(&self.tools).map_err(anyhow::Error::msg)?;
        let clock = SystemClock;
        let mut store = open_store_reporting_moves(state_dir, clock.now())?;
        let os = jobs::job_runner_picked_at_each_use()?;
        let mut session = match (args.unit, args.attempt, args.effect) {
            (Some(unit), Some(attempt), Some(effect)) => Served::Lane(Box::new(
                lane::session_scope(&store, state_dir, tracker::UnitId(unit), attempt, effect)?,
            )),
            (None, None, None) => Served::Owner(Box::new(
                self.owner_session(
                    state_dir,
                    (&mut store, &*os),
                    handed
                        .as_ref()
                        .map(|handed| handed.servers.clone())
                        .unwrap_or_default(),
                    handed
                        .as_ref()
                        .and_then(|handed| handed.codex_thread.clone()),
                )?,
            )),
            (unit, attempt, effect) => anyhow::bail!(crate::mcp::some_variables_missing(
                unit.is_some(),
                attempt.is_some(),
                effect.is_some()
            )),
        };
        let serves_from = handed
            .as_ref()
            .map_or_else(|| clock.now(), |handed| handed.served_until);
        let hooks_count_from = match &handed {
            Some(handed) => handed.served_until - A_CALL_HANDED_OVER_WAS_HEARD_WITHIN,
            None => clock.now(),
        };
        let holder = match &session {
            Served::Lane(scope) => format!("mcp of unit {}", scope.unit.id),
            Served::Owner(owner) => format!("mcp of session {} someone opened", owner.scope.server),
        };
        let mut settings = self.settings(&holder, Vec::new());
        let mut gh = self.gh.impatient();
        if matches!(session, Served::Owner(_)) {
            gh.token_command = None;
            if self.fresh_reviewer.is_some() {
                settings.session_path = self.session_path(state_dir, &Factory::exe()?)?;
            }
        }
        if let Err(error) = lane::cut_old_outputs(
            &mut store,
            state_dir,
            &settings.job_outputs_kept,
            clock.now(),
        ) {
            tracing::warn!(name: "mcp.outputs_not_cut", error = %error, "mcp.outputs_not_cut");
        }
        let checkout = match &session {
            Served::Lane(scope) => &scope.workspace,
            Served::Owner(owner) => &owner.scope.checkout,
        };
        let starting = lane::Starting {
            repo: self.repo(checkout.clone()),
            prepare: self.prepare,
            issue_queues: self.issue_queues(),
            opens_drafts: !self.starts_without_a_draft,
            holder: match &session {
                Served::Lane(_) => None,
                Served::Owner(owner) => owner.ids.holder(),
            },
        };
        let script_runs = self.runs_ended_with_the_session.clone();
        let scripts = self.script_tools_in(checkout, &script_runs);
        self.tell_servers_of_gone_checkouts_to_stop(
            checkout,
            state_dir,
            (&mut store, &*os),
            settings.stop_timeout,
        );
        for left in &scripts.left_out {
            tracing::warn!(
                name: "mcp.script_tool_left_out",
                file = left.place(),
                why = left.why,
                "mcp.script_tool_left_out"
            );
        }
        for left in self.left_out_of_its_files() {
            tracing::warn!(
                name: "mcp.guard_left_out",
                file = left.place(),
                why = left.why,
                "mcp.guard_left_out"
            );
        }
        let reads_github = !matches!(lane::KeptTexts::in_state_dir(state_dir), Ok(None))
            || self.reads_github_from(checkout);
        if let Served::Owner(owner) = &mut session {
            owner.instructions.without_script_tools(&scripts.left_out);
            owner
                .instructions
                .without_guards(self.left_out_of_its_files());
            if let Some(held_back) = self.held_back_file() {
                tracing::warn!(name: "mcp.harness_file_held_back", why = held_back, "mcp.harness_file_held_back");
                owner.instructions.without_the_file(held_back);
            }
            if !reads_github {
                owner.instructions.without_github_read();
            }
        }
        let tools: Vec<SessionTool> = self.tools.iter().cloned().chain(scripts.tools).collect();
        crate::scratch::begin_to_remove_unused(
            state_dir.to_path_buf(),
            clock.now(),
            tracing::Span::current(),
        );
        let held = args
            .handed_over
            .as_deref()
            .map(crate::mcp::take_held_request)
            .transpose()?;
        let input = SessionInput::after(read_before(held.as_deref(), handed));
        let until_closed = UntilClosed(input.clone());
        let room_waits = matches!(session, Served::Owner(_)).then(|| {
            let state_dir = state_dir.to_path_buf();
            RoomWaits::in_threads_that_open(move || {
                let store = open_store_reporting_moves(&state_dir, SystemClock.now())?;
                Ok((store, jobs::job_runner_picked_at_each_use()?))
            })
        });
        let mut server = Server {
            gh,
            default_branch: self.default_branch(),
            factory: &self.name,
            session,
            state_dir: state_dir.to_path_buf(),
            store,
            os: &*os,
            clock: &until_closed,
            harness_tools: crate::mcp::HARNESS_TOOLS,
            tools: &tools,
            job_targets: &self.job_targets,
            job_variables: &self.job_variables,
            dev_servers: &self.dev_servers,
            passed_env: self.passed_env(),
            memory_reserve: settings.memory_reserve,
            slot_limits: settings.slot_limits.clone(),
            machine_file: settings.machine_file.clone(),
            stop_timeout: settings.stop_timeout,
            poll: settings.poll,
            room_poll: settings.room_poll,
            max_attempts: settings.max_attempts,
            questions_take_defaults_after: *self.questions_take_defaults_after,
            unanswered: lane::Unanswered::new(),
            prepare: self.prepare,
            starting,
            instructions_unheard: held.is_some()
                || handed
                    .as_ref()
                    .is_some_and(|handed| handed.instructions_unheard),
            reads_github,
            copies: lane::FilesCopies::new(),
            moves: self.moves_to_its_own_build(),
            proving: self.proving()?,
            reviewing: self.reviewing(&settings)?,
            panics: crate::mcp::ToolPanics::default(),
            guards: GuardsHere::of(
                &self.name,
                self.hooks_written_by(),
                &self
                    .guards
                    .to_judge(&Ways::read(state_dir).unwrap_or_default())
                    .collect::<Vec<_>>(),
                hooks_count_from,
            ),
            explainers: Explainers {
                each: self.explains_failures.clone(),
                surroundings: Some(self.surroundings()(state_dir.to_path_buf())),
            },
            searches_sessions: self.searches_sessions,
            room_waits: room_waits.clone(),
            this_call: None,
        };
        let Served::Owner(owner) = &server.session else {
            return self.serve_lane(&mut server, read_before(held.as_deref(), handed), handed);
        };
        let owner_session = owner.scope.server.clone();
        let span = tracing::info_span!("owner_session", owner_session);
        let _entered = span.enter();
        self.begin_to_hold(&mut server, state_dir, &span, handed.is_some())?;
        let Served::Owner(owner) = &server.session else {
            return Ok(ExitCode::SUCCESS);
        };
        let over = owner.instructions.over();
        let crate::mcp::Fitted {
            advice_left_out,
            still_over,
            ..
        } = owner.instructions.fitted();
        let checkout = owner.scope.checkout.clone();
        let ids = owner.ids.clone();
        let served_as = session_server::ServedAs::by(owner);
        let ends = EndsOnce::new(SessionEnd {
            state_dir: state_dir.to_path_buf(),
            ends_as: EndsAs::of(owner),
            opened: owner.opened.clone(),
            handover: owner.taking.as_ref().map(|taking| taking.handover.clone()),
            serves_from,
            room_waits,
            script_runs,
        });
        let opened_session = server.opened_session_was(match handed {
            None => ServerWas::Started,
            Some(_) => ServerWas::Called,
        });
        session_server::serves(state_dir, served_as, clock.now());
        tracing::info!(
            name: "mcp.owner_session_started",
            owner_session,
            holder = ids.holder(),
            parent = ids.parent,
            opened_session = opened_session.map(|opened| opened.0),
            checkout = %checkout.display(),
            state_dir = %state_dir.display(),
            began_before_the_build = held.is_some(),
            "mcp.owner_session_started"
        );
        if over > 0 {
            tracing::warn!(
                name: "mcp.instructions_too_long",
                owner_session,
                over,
                advice_left_out,
                still_over,
                "mcp.instructions_too_long"
            );
        }
        for before in handed.iter().flat_map(|handed| &handed.started) {
            server.remember_started(&before.run, jobs::JobId(before.job));
        }
        for before in handed.iter().flat_map(|handed| &handed.waited) {
            server.goes_on_waiting_for_room(before);
        }
        let took_over_from = handed.as_ref().and_then(|handed| handed.servers.last());
        if let Some(from) = took_over_from {
            tracing::info!(name: "mcp.took_over", owner_session, from, "mcp.took_over");
        }
        works_out_the_build_before_an_answer_is_waited_for();
        input.hear_stdin_and_signals()?;
        ends.close_when_a_call_outlasts(input.clone(), span.clone());
        server.stop_jobs_left_by_owner_sessions();
        server.remove_copies_left();
        if handed.take().is_some() {
            send(&mut std::io::stdout(), &crate::mcp::tools_changed())?;
        }
        if std::env::var_os(os::DOCTOR_STATE_DIR).is_none() {
            self.keep_the_build_current(state_dir, &settings, span.clone());
        }
        let put_back = std::cell::Cell::new(None);
        let mut lines = std::iter::from_fn(|| put_back.take().map(Ok).or_else(|| input.next()));
        let served = loop {
            let served = server.serve(&mut lines, input.noting_each_answer(std::io::stdout()));
            let call = match served {
                Ok(Ended::NewerBuild(call)) => call,
                Ok(Ended::SessionNamed(call)) => {
                    self.name_the_session(&mut server, call.codex_thread, state_dir, &span, &ends);
                    put_back.set(Some(call.line));
                    continue;
                }
                served => break served,
            };
            if signalled(&input) {
                break Ok(Ended::InputClosed);
            }
            let moves_at = clock.now();
            let handed = HandedCall {
                line: &call.line,
                refusal: &call.refusal,
                waited: Vec::new(),
            };
            let build = std::slice::from_ref(&call.placed.path);
            if let Some(next) = self.next_server(&server, build, &handed, &input, moves_at) {
                ends.copy_calls_until(moves_at);
                tracing::info!(
                    name: "mcp.handed_over",
                    owner_session,
                    build = %next.build.display(),
                    why = "the factory's own build of newer code is in place",
                    "mcp.handed_over"
                );
                let held = ends.hold();
                let error = next.replace_this_process();
                drop(held);
                tracing::error!(name: "mcp.not_handed_over", owner_session, error = %error, "mcp.not_handed_over");
            }
            input.go_on_reading();
            if let Some(moves) = &mut server.moves {
                moves.pass_over(&call.placed);
            }
            put_back.set(Some(call.line));
        };
        let ended_at = clock.now();
        if let Ok(Ended::StoreMoved(call)) = &served {
            let builds = self
                .install()
                .map(|install| {
                    install.builds_in_the_launchers_order(
                        crate::logging::git_toplevel().as_deref(),
                        crate::logging::main_checkout().ok().as_deref(),
                        &server.state_dir,
                    )
                })
                .unwrap_or_default();
            let handed = HandedCall {
                line: &call.line,
                refusal: &call.refusal,
                waited: server
                    .room_waits
                    .as_ref()
                    .map(RoomWaits::leave_to_the_next_server)
                    .unwrap_or_default(),
            };
            let next = self
                .next_server(&server, &builds, &handed, &input, ended_at)
                .filter(|_| !signalled(&input));
            if next.is_none() {
                send(&mut std::io::stdout(), &call.refusal)?;
            }
            ends.copy_calls_until(ended_at);
            let _never_closed_here = ends.hold().take();
            if let Some(next) = next {
                tracing::info!(
                    name: "mcp.handed_over",
                    owner_session,
                    build = %next.build.display(),
                    why = %call.moved,
                    "mcp.handed_over"
                );
                let error = next.replace_this_process();
                tracing::error!(name: "mcp.not_handed_over", owner_session, error = %error, "mcp.not_handed_over");
                send(&mut std::io::stdout(), &call.refusal)?;
            }
            session_server::ends_for_a_newer_build(state_dir, ended_at);
            return Ok(ended_for_a_moved_store(call.moved));
        }
        let closed = input.closed().unwrap_or(Closed::InputEnded);
        let stopped = ends.close(&mut server.store, &*os, closed);
        if let Err(error) = served.and(stopped) {
            return match server.store.moved() {
                Ok(Some(moved)) => {
                    session_server::ends_for_a_newer_build(state_dir, ended_at);
                    Ok(ended_for_a_moved_store(moved))
                }
                Ok(None) | Err(_) => Err(error),
            };
        }
        Ok(closed.exit_code())
    }

    pub(super) fn copy_calls(
        &self,
        left: &CallsLeft,
        state_dir: &Path,
    ) -> anyhow::Result<ExitCode> {
        let owner_session = &left.owner_session;
        let _entered = tracing::info_span!("owner_session", owner_session).entered();
        if !left.server_ended {
            left.copy(state_dir);
            return Ok(ExitCode::SUCCESS);
        }
        let clock = SystemClock;
        let store = open_store(state_dir, clock.now());
        crate::session_end::wait_until_the_server_is_gone()?;
        let mut store = match store {
            Ok(store) => store,
            Err(error) => {
                left.copy(state_dir);
                return Err(error);
            }
        };
        let os = jobs::job_runner()?;
        let settings = self.settings(crate::session_end::COPY_CALLS, Vec::new());
        let passed_env = self.passed_env();
        let mut runner = lane::CheckRunner {
            inside_hold: None,
            store: &mut store,
            os: &*os,
            clock: &clock,
            state_dir,
            passed_env: &passed_env,
            memory_reserve: settings.memory_reserve,
            slot_limits: &settings.slot_limits,
            machine_file: settings.machine_file.as_deref(),
            stop_timeout: settings.stop_timeout,
            poll: settings.poll,
            room_poll: settings.room_poll,
            prepare: self.prepare,
            max_attempts: settings.max_attempts,
        };
        let ended = lane::OwnerScope {
            server: owner_session.clone(),
            ..lane::OwnerScope::new(left.checkout.clone(), Vec::new(), None)
        };
        if let Err(error) = ended.stop_what_the_ended_server_still_started(&mut runner) {
            tracing::warn!(
                name: "mcp.left_jobs_not_stopped",
                error = %error,
                "mcp.left_jobs_not_stopped"
            );
        }
        left.copy(state_dir);
        let reviewing = self.reviewing(&settings)?;
        let reader = reviewing.as_ref().map(Reviewing::reader);
        ended.remove_copies_after_session_end(&mut runner, reader.as_ref())?;
        Ok(ExitCode::SUCCESS)
    }

    fn begin_to_hold(
        &self,
        server: &mut Server<'_>,
        state_dir: &Path,
        span: &tracing::Span,
        waits_for_its_program: bool,
    ) -> anyhow::Result<()> {
        let Served::Owner(owner) = &mut server.session else {
            return Ok(());
        };
        let Some(taking) = &mut owner.taking else {
            return Ok(());
        };
        let (None, Some(holder)) = (&taking.no_program, &taking.holder) else {
            return Ok(());
        };
        let lock = match &owner.session_lock {
            Some(Ok(_)) => Ok(()),
            Some(Err(why)) => Err(why.clone()),
            None => Err(String::from(NO_SESSION_TO_HOLD)),
        };
        let program = lock.and_then(|()| {
            let personal = self
                .personal_settings(ReadFrom::Shell)
                .map_err(|error| format!("{error:#}"))?;
            server.passed_env.extend(personal.variables());
            self.owners_program(
                state_dir,
                (holder, &owner.ids),
                &taking.handover,
                server.passed_env.clone(),
                span.clone(),
            )
        });
        match program {
            Ok(program) => taking.program = Some(program),
            Err(why) => {
                tracing::warn!(name: "mcp.program_not_started", why, "mcp.program_not_started");
                owner.instructions.cannot_take(&why);
                taking.no_program = Some(why);
                return Ok(());
            }
        }
        let held = server.pick_up_held().map_err(anyhow::Error::msg)?;
        if let Some(held) = held
            && let Served::Owner(owner) = &mut server.session
        {
            owner.instructions.holding(&held);
            if waits_for_its_program && let Some(taking) = &owner.taking {
                taking.handover.wait_while(
                    |handing| {
                        matches!(
                            handing,
                            lane::Handing::Running {
                                out_of_reach: None,
                                ..
                            }
                        )
                    },
                    PICKED_UP_PROGRAM_SPEAKS_WITHIN,
                );
            }
        }
        Ok(())
    }

    fn name_the_session(
        &self,
        server: &mut Server<'_>,
        codex_thread: String,
        state_dir: &Path,
        span: &tracing::Span,
        ends: &EndsOnce,
    ) {
        let Served::Owner(owner) = &mut server.session else {
            return;
        };
        owner.ids.parent = or_unread(Opened::parent_of_an_unrecorded_server(
            &server.store,
            Some(&codex_thread),
            None,
        ));
        owner.ids.codex_thread = Some(codex_thread);
        let holder = owner.ids.holder();
        owner.session_lock = session_lock_of(state_dir, holder.as_deref());
        owner.scope.holder = holder
            .clone()
            .filter(|_| matches!(owner.session_lock, Some(Ok(_))));
        ends.now_end_as(EndsAs::of(owner));
        tracing::info!(
            name: "mcp.owner_session_named",
            owner_session = owner.scope.server,
            holder,
            parent = owner.ids.parent,
            "mcp.owner_session_named"
        );
        if let Some(taking) = &mut owner.taking {
            match &owner.ids.parent {
                Some(parent) => owner.instructions.started_by(parent),
                None => owner.instructions.can_take(),
            }
            taking.held_while_paused = self.held_while_paused(holder.as_deref());
            taking.no_program = owner.ids.parent.as_deref().map(taking_belongs_to);
            taking.holder = holder;
        }
        session_server::serves(
            state_dir,
            session_server::ServedAs::by(owner),
            server.clock.now(),
        );
        server.goes_on_waiting();
        if let Err(error) = self.begin_to_hold(server, state_dir, span, true)
            && let Served::Owner(owner) = &mut server.session
            && let Some(taking) = &mut owner.taking
        {
            let why = format!("the unit it may hold was not picked up: {error:#}");
            tracing::warn!(name: "mcp.held_unit_not_picked_up", why, "mcp.held_unit_not_picked_up");
            taking.no_program = Some(why);
        }
    }

    fn serve_lane(
        &self,
        server: &mut Server<'_>,
        read_before: Vec<u8>,
        handed: &mut Option<HandedOver>,
    ) -> anyhow::Result<ExitCode> {
        let personal = self.personal_settings(ReadFrom::Run)?;
        for variable in personal.defaulted_variables() {
            tracing::warn!(
                name: "mcp.personal_setting_missing",
                variable,
                fix = "pass the run's variable to the tool server to override the default",
                "mcp.personal_setting_missing"
            );
        }
        server.passed_env.extend(personal.variables());
        let mut input = Lines::of_stdin_after(read_before)?;
        if handed.take().is_some() {
            tracing::info!(name: "mcp.took_over", session = server.serves(), "mcp.took_over");
            send(&mut std::io::stdout(), &crate::mcp::tools_changed())?;
        }
        let served = server.serve(
            std::iter::from_fn(|| input.next().transpose()),
            std::io::stdout(),
        )?;
        let Ended::StoreMoved(call) = served else {
            return Ok(ExitCode::SUCCESS);
        };
        let handed = HandedOver {
            servers: Vec::new(),
            started: Vec::new(),
            waited: Vec::new(),
            served_until: server.clock.now(),
            refusal_if_not_served: call.refusal.clone(),
            instructions_unheard: server.instructions_unheard,
            codex_thread: None,
            input: unanswered(&call.line, input.read_ahead()),
        };
        match NextServer::of_the_run(&server.state_dir, &handed) {
            Ok(Some(next)) => {
                tracing::info!(
                    name: "mcp.handed_over",
                    session = server.serves(),
                    build = %next.build.display(),
                    why = %call.moved,
                    "mcp.handed_over"
                );
                let error = next.replace_this_process();
                tracing::error!(name: "mcp.not_handed_over", session = server.serves(), error = %error, "mcp.not_handed_over");
            }
            Ok(None) => {
                tracing::warn!(name: "mcp.not_handed_over", session = server.serves(), error = "no copy of the run's build can serve it", "mcp.not_handed_over");
            }
            Err(error) => {
                tracing::warn!(name: "mcp.not_handed_over", session = server.serves(), error = format!("{error:#}"), "mcp.not_handed_over");
            }
        }
        send(&mut std::io::stdout(), &call.refusal)?;
        Ok(ended_for_a_moved_store(call.moved))
    }

    pub(super) fn script_sources(&self) -> Sources {
        let files: Vec<ToolsOfAFile> = self.tools_of_the_files().cloned().collect();
        let mut folders = self.script_folders.clone();
        for folder in files.iter().filter_map(|file| file.folder.as_ref()) {
            if !folders.contains(folder) {
                folders.push(folder.clone());
            }
        }
        Sources { folders, files }
    }

    pub(super) fn script_tools_in(&self, checkout: &Path, runs: &os::RunsWithInput) -> ScriptTools {
        ScriptTools::of(&self.script_sources(), checkout, &self.tools, runs)
    }

    pub(super) fn try_tools(&self, args: &TryToolsArgs, out: Output) -> anyhow::Result<ExitCode> {
        anyhow::ensure!(
            !self.script_sources().are_none(),
            "{} has no script tools: a factory names their folder with Factory::script_tools, and a wf.toml with tools = \"FOLDER\" or [tool.NAME]",
            self.name
        );
        let checkout = crate::logging::toplevel_by_files_or_git()
            .context("try-tools runs the script tools of a checkout, so run it inside one")?;
        let ended_by = crate::job::ending_signals()?;
        let runs = os::RunsWithInput::default();
        let found = self.script_tools_in(&checkout, &runs);
        crate::script_tools::try_tools(args, &found, &checkout, (&runs, &ended_by), out)
    }

    pub(super) fn script_tool_names(&self) -> Vec<String> {
        let sources = self.script_sources();
        if sources.are_none() {
            return Vec::new();
        }
        crate::logging::toplevel_by_files_or_git()
            .map(|top| sources.names(&top))
            .unwrap_or_default()
    }

    fn moves_to_its_own_build(&self) -> Option<Moves> {
        (*self.keeps_its_build_current)?;
        let main = crate::logging::main_checkout().ok()?;
        let checkout = crate::logging::git_toplevel().unwrap_or_else(|| main.clone());
        let running = os::Build::running().ok()?;
        Some(Moves::of_a_server(
            self.install().ok()?,
            checkout,
            main,
            &running,
        ))
    }

    fn keep_the_build_current(&self, state_dir: &Path, settings: &Settings, span: tracing::Span) {
        let Some(asked) = *self.keeps_its_build_current else {
            return;
        };
        let (Ok(install), Ok(main), Ok(exe)) = (
            self.install(),
            crate::logging::main_checkout(),
            Factory::exe(),
        ) else {
            return;
        };
        let serves_a_worktrees_own_build = crate::logging::git_toplevel()
            .is_some_and(|top| top != main && Path::new(&exe).starts_with(&top));
        if serves_a_worktrees_own_build {
            return;
        }
        Keeps {
            install,
            main,
            state_dir: state_dir.to_path_buf(),
            asked,
            exe,
            env: self.passed_env(),
            memory_reserve: settings.memory_reserve,
            slot_limits: settings.slot_limits.clone(),
            machine_file: settings.machine_file.clone(),
            stop_timeout: settings.stop_timeout,
            room_poll: settings.room_poll,
        }
        .begin(span);
    }

    fn serve_reviewer(&self, review: i64, state_dir: &Path) -> anyhow::Result<ExitCode> {
        let clock = SystemClock;
        crate::mcp::ReviewerServer {
            factory: &self.name,
            review,
            store: open_store(state_dir, clock.now())?,
            clock: &clock,
        }
        .serve(std::io::stdin().lines(), std::io::stdout())?;
        Ok(ExitCode::SUCCESS)
    }

    fn reviewing(&self, settings: &Settings) -> anyhow::Result<Option<Reviewing<'_>>> {
        let Some(reviewer) = &self.fresh_reviewer else {
            return Ok(None);
        };
        let exe = Factory::exe()?;
        let worker = self
            .worker_for(&reviewer.worker)
            .context("the reviewer's worker is not registered: add it with named_worker")?;
        Ok(Some(Reviewing {
            reviewer,
            worker,
            submit_command: vec![
                exe.clone(),
                String::from(crate::asked_review::SUBMIT_REVIEW),
            ],
            tools_command: self.session_tools.then(|| vec![exe, String::from("mcp")]),
            settings: settings.clone(),
        }))
    }

    fn proving(&self) -> anyhow::Result<Proving> {
        Ok(Proving {
            command: vec![Factory::exe()?, String::from(crate::new_tests::IN_A_COPY)],
            test_files: self.test_files.clone(),
            in_owners_sessions: self.proves_new_tests,
            remote: self.remote.clone(),
            branch: self.branch.clone(),
        })
    }

    fn next_server(
        &self,
        server: &Server<'_>,
        builds: &[std::path::PathBuf],
        call: &HandedCall<'_>,
        input: &SessionInput,
        served_until: Timestamp,
    ) -> Option<NextServer> {
        let Served::Owner(owner) = &server.session else {
            return None;
        };
        let mut servers = owner.scope.took_over_from.clone();
        servers.push(owner.scope.server.clone());
        let handed = HandedOver {
            servers,
            started: owner
                .started
                .all()
                .into_iter()
                .map(|started| StartedBefore {
                    run: started.run,
                    job: started.job.0,
                })
                .collect(),
            waited: call.waited.clone(),
            served_until,
            refusal_if_not_served: call.refusal.clone(),
            instructions_unheard: server.instructions_unheard,
            codex_thread: owner.ids.codex_thread.clone(),
            input: unanswered(call.line, input.leave_the_rest_to_the_next_server()),
        };
        NextServer::first_that_starts(builds, &server.state_dir, &handed).unwrap_or_else(|error| {
            tracing::warn!(
                name: "mcp.not_handed_over",
                owner_session = owner.scope.server,
                error = format!("{error:#}"),
                "mcp.not_handed_over"
            );
            None
        })
    }

    fn owners_program(
        &self,
        state_dir: &Path,
        (holder, ids): (&str, &lane::SessionIds),
        handover: &std::sync::Arc<lane::Handover>,
        passed_env: std::collections::BTreeMap<String, String>,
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
            ids: ids.clone(),
            handover: handover.clone(),
        };
        let programs = self.programs.clone();
        let kinds = self.lane_kinds();
        let worker = self.worker.clone();
        let named_workers = self.named_workers.clone();
        let repo = self.repo(root);
        let state_dir = state_dir.to_path_buf();
        let settings = Settings {
            lease_ttl: *self.owner_lease,
            session_path: self
                .session_path(&state_dir, &exe)
                .map_err(|error| error.to_string())?,
            tools_command: self
                .session_tools
                .then(|| vec![exe.clone(), String::from("mcp")]),
            build: os::Build::running()
                .map_err(|error| error.to_string())?
                .into(),
            ..self.settings(holder, vec![exe.clone(), String::from("submit")])
        };
        let prepare = self.prepare;
        let scopes = self.scoped.clone();
        let landing_limit = self.landing_limit();
        let branch = self.branch.clone();
        let (send, claims) = std::sync::mpsc::channel::<tracker::Claim>();
        std::thread::Builder::new()
            .name(String::from("owners-program"))
            .spawn(move || {
                let _entered = span.enter();
                let clock = SystemClock;
                let opened = || {
                    let store = open_store_reporting_moves(&state_dir, clock.now())?;
                    anyhow::Ok((store, jobs::job_runner_picked_at_each_use()?))
                };
                let (mut store, os) = match opened() {
                    Ok(opened) => opened,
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
                    let settled = loop {
                    let mut setup = Setup {
                        store: &mut store,
                        os: &*os,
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
                        kind: kinds.iter().find(|kind| kind.issue_queue().is_some_and(|queue| queue.kind == claim.unit.kind)).cloned(),
                        taken_by: Some(taken_by.clone()),
                        scopes: scopes.clone(),
                    };
                    let settled = lane::work_one(&mut setup, &programs, &claim);
                    if settled.wrote.is_ok() || !has_moved(&store) {
                        break settled;
                    }
                    wait_out_the_move(&store, &settled, &handover, &clock, settings.poll);
                    };
                    let next = match &settled.settle {
                        lane::Settle::Suspended { .. } => format!(
                            "Its work tree is kept, and this session holds no unit now. Once what it waits on has ended, call take with unit {} to go on with it, unless a lane took it first. Called sooner, take waits along for up to wait_seconds.",
                            settled.unit
                        ),
                        _ => String::from(
                            "This session holds no unit now: call take with a unit to work another.",
                        ),
                    };
                    let landers = crate::status::Landers {
                        branch: &branch,
                        scopes: scopes.as_ref(),
                        landing_limit,
                        fetched_base: None,
                    };
                    let no_lander = no_lander_for_its_work(&mut store, &*os, &landers, &settled)
                        .map(|says| format!("{says} "))
                        .unwrap_or_default();
                    handover.set(lane::Handing::Ended {
                        unit: settled.unit,
                        attempt: settled.attempt,
                        how: format!("{}. {no_lander}{next}", SettledLine::from(&settled).human()),
                        heard: false,
                    });
                }
            })
            .map_err(|error| format!("cannot start the thread that runs a taken unit's program: {error}"))?;
        Ok(send)
    }

    fn owner_session(
        &self,
        state_dir: &Path,
        (store, os): (&mut store::Store, &dyn os::Os),
        took_over_from: Vec<String>,
        codex_thread: Option<String>,
    ) -> anyhow::Result<OwnerSession> {
        let top = crate::logging::git_toplevel();
        let install = self.install().ok();
        let strangers = install
            .as_ref()
            .zip(top.as_deref())
            .and_then(|(install, top)| install.strangers(top));
        let checkout = match top {
            Some(top) => top,
            None => std::env::current_dir().context("cannot read the current directory")?,
        };
        let started_as = std::env::args_os().next().map(std::path::PathBuf::from);
        let command_of = |program: Option<std::path::PathBuf>| match (program, &install) {
            (Some(program), Some(install))
                if strangers.is_none() && crate::run_image::holds(state_dir, &program) =>
            {
                install.cargo_run()
            }
            (Some(program), _) => lane::shell_join(&[program.to_string_lossy().into_owned()]),
            (None, _) => self.name.clone(),
        };
        let command_from_any_folder = command_of(
            started_as
                .clone()
                .map(crate::person_command::program_from_any_folder),
        );
        let command = command_of(started_as);
        let other_code = match strangers {
            Some(holds) => Some(crate::install::withheld_from_a_session(&holds)),
            None => install
                .zip(os::executable().ok())
                .and_then(|(install, exe)| {
                    let revision = store::wfactory_rev();
                    let wf_builds_it = self.keeps_its_build_current.is_some()
                        && crate::logging::main_checkout().is_ok_and(|main| main == checkout);
                    if wf_builds_it {
                        let failed = own_build_that_failed(&checkout, store, os, state_dir);
                        crate::install::other_code_that_wf_builds(
                            &checkout,
                            revision,
                            &exe,
                            failed.as_ref(),
                        )
                    } else {
                        install.other_code_than(&checkout, revision, &exe)
                    }
                })
                .or_else(crate::pinned_version::told_to_a_session),
        };
        let mut ids = lane::SessionIds::of(|name| std::env::var(name).ok());
        ids.codex_thread = codex_thread.filter(|_| !ids.are_in_the_environment());
        let mut opened = Opened::by_a_server(&ids, &checkout);
        ids.parent = or_unread(match &mut opened {
            Some(opened) => opened.parent_of_a_server(store, AN_ENDING_SESSION_HAS),
            None => Opened::parent_of_an_unrecorded_server(
                store,
                ids.codex_thread.as_deref(),
                ids.thread.as_deref(),
            ),
        });
        let holder = ids.holder();
        let session_lock = session_lock_of(state_dir, holder.as_deref());
        let holds_the_lock = matches!(session_lock, Some(Ok(_)));
        let scope = lane::OwnerScope::new(
            checkout,
            self.owner_jobs.clone(),
            holder.clone().filter(|_| holds_the_lock),
        )
        .with_jobs_of_the_checkout(self.checkout_jobs.clone())
        .with_checks(self.owner_checks.clone())
        .with_deciding_files(self.deciding_files.clone())
        .with_checks_by_eye(self.checks_by_eye.clone())
        .with_steps_left_to_ci(self.left_to_ci.clone())
        .taking_over_from(took_over_from);
        let repo = self.repo(scope.checkout.clone());
        let has_programs = self.programs.kinds().next().is_some();
        let main_checkout =
            crate::logging::main_checkout().unwrap_or_else(|_| scope.checkout.clone());
        let hands_over_to = self.hands_over_to(main_checkout.clone());
        let mut instructions = self.owner_text(
            &scope.checkout,
            state_dir,
            &command,
            holder.is_some(),
            other_code,
        );
        if let Some(parent) = &ids.parent {
            instructions.started_by(parent);
        }
        let taking = has_programs.then(|| crate::owner_take::Taking {
            held_while_paused: self.held_while_paused(holder.as_deref()),
            holder,
            lease: *self.owner_lease,
            max_attempts: *self.max_attempts,
            handover: std::sync::Arc::new(lane::Handover::new()),
            program: None,
            no_program: ids.parent.as_deref().map(taking_belongs_to),
            programs_with_lander: self.programs_with_lander.clone(),
            kinds: self.lane_kinds(),
            repo: self.repo(main_checkout),
            git_limit: lane::DEFAULT_GIT_LIMIT,
            gh: self.gh.clone(),
            probes: self.probes.clone(),
            wishes: *self.takes_wishes,
        });
        Ok(OwnerSession {
            ids,
            scope,
            instructions,
            taking,
            started: crate::mcp::StartedJobs::default(),
            checks: lane::OwnerChecks::new(),
            repo,
            session_lock,
            opened,
            hands_over_to,
            command_from_any_folder,
        })
    }

    pub(super) fn reads_github_from(&self, checkout: &Path) -> bool {
        match self.gh.forge_of(checkout) {
            Ok(lane::Forge::ServedByGh) => true,
            Ok(lane::Forge::Another) => false,
            Ok(lane::Forge::NoHostNamed) => self.programs.kinds().next().is_some(),
            Err(error) => {
                tracing::warn!(name: "mcp.remotes_unread", error = %error, "mcp.remotes_unread");
                true
            }
        }
    }

    pub(super) fn owner_text(
        &self,
        checkout: &Path,
        state_dir: &Path,
        command: &str,
        knows_its_session: bool,
        other_code: Option<String>,
    ) -> OwnerText {
        let has_programs = self.programs.kinds().next().is_some();
        crate::mcp::owner_text(&crate::mcp::OwnerRules {
            factory: &self.name,
            state_dir,
            command,
            jobs: &self.owner_jobs,
            checks: &self.owner_checks,
            by_eye: &self.checks_by_eye,
            ground_rules: &self.ground_rules,
            tools: &self.tools,
            takes: match (has_programs, knows_its_session) {
                (false, _) => crate::mcp::Takes::NoPrograms,
                (true, false) => crate::mcp::Takes::NoSessionId,
                (true, true) => crate::mcp::Takes::Units,
            },
            has_commands: !self.commands.is_empty(),
            other_code,
            hands_over: self.stack_lander.is_some(),
        })
        .served_from(checkout)
    }

    fn held_while_paused(&self, holder: Option<&str>) -> Option<crate::owner_take::LanesPlan> {
        let plan = self
            .worker
            .plan()
            .filter(|_| *self.holds_takes_while_paused)?;
        Some(crate::owner_take::LanesPlan {
            plan,
            settings: self.settings(holder?, Vec::new()),
        })
    }
}

fn or_unread(parent: anyhow::Result<Option<String>>) -> Option<String> {
    parent.unwrap_or_else(|error| {
        tracing::warn!(name: "mcp.parent_unread", error = format!("{error:#}"), "mcp.parent_unread");
        None
    })
}

fn taking_belongs_to(parent: &str) -> String {
    format!(
        "another session, {parent}, started this one, and taking a unit belongs to that session"
    )
}

fn own_build_that_failed(
    main: &Path,
    store: &mut store::Store,
    os: &dyn os::Os,
    state_dir: &Path,
) -> Option<FailedBuild> {
    FailedBuild::of_the_code_in(main, store, os, state_dir, SystemClock.now()).unwrap_or_else(
        |error| {
            tracing::warn!(name: "mcp.own_build_unread", why = format!("{error:#}"), "mcp.own_build_unread");
            None
        },
    )
}

fn signalled(input: &SessionInput) -> bool {
    matches!(input.closed(), Some(Closed::Signal(_)))
}

fn read_before(held: Option<&str>, handed: &Option<HandedOver>) -> Vec<u8> {
    let mut read = held
        .map(|request| format!("{request}\n").into_bytes())
        .unwrap_or_default();
    read.extend(handed.iter().flat_map(|handed| &handed.input));
    read
}

fn no_lander_for_its_work(
    store: &mut store::Store,
    os: &dyn os::Os,
    landers: &crate::status::Landers<'_>,
    settled: &lane::Settled,
) -> Option<String> {
    if !matches!(settled.settle, lane::Settle::HandedOff { .. }) {
        return None;
    }
    if os.runner_name() == os::JOB_SUPERVISOR {
        return Some(crate::owner_take::NO_LOCAL_LANDER.to_owned());
    }
    crate::status::no_lander_for(store, landers, settled.unit).unwrap_or_else(|error| {
        tracing::warn!(
            name: "mcp.lander_unread",
            unit = settled.unit.0,
            error = format!("{error:#}"),
            "mcp.lander_unread"
        );
        None
    })
}

fn has_moved(store: &store::Store) -> bool {
    matches!(store.moved(), Ok(Some(_)))
}

fn wait_out_the_move(
    store: &store::Store,
    settled: &lane::Settled,
    handover: &lane::Handover,
    clock: &dyn Clock,
    poll: jiff::SignedDuration,
) {
    let (unit, attempt) = (settled.unit, settled.attempt);
    tracing::warn!(
        name: "mcp.program_waits_for_a_newer_build",
        unit = unit.0,
        attempt,
        "mcp.program_waits_for_a_newer_build"
    );
    handover.set(lane::Handing::Ended {
        unit,
        attempt,
        how: format!(
            "This factory moved to a newer wf build while the program of unit {unit} ran, and that build goes on with it: call take with no unit."
        ),
        heard: false,
    });
    while has_moved(store) {
        clock.sleep(poll);
    }
    handover.set(lane::Handing::running(unit, attempt));
}

fn ended_for_a_moved_store(moved: store::Moved) -> ExitCode {
    moved.log_the_end();
    ExitCode::from(store::MOVED_EXIT)
}

use std::cell::LazyCell;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use store::NotOpened;

use super::{Chosen, Factory};
use crate::branch_fetch::{Fetched, Fetches, SHORTEST_INTERVAL};
use crate::cli::{Global, HookArgs};
use crate::commands::DATABASE_FILE;
use crate::describe::wf_tools;
use crate::first_look::work_tree::WorkTree;
use crate::guard::packs::{InForce, Way};
use crate::guard::refusals::{self, Settled};
use crate::guard::standing::{self, Standings as GuardStandings, Tried};
use crate::guard::ways::{self, MainsCode, Ways};
use crate::guard::{
    self, Asked as AskedOf, Guard, Judging, LooksAgain, LooksBack, Pack, Reached, ToLog,
    asked_calls, watched_calls,
};
use crate::hook::branch_news::{self, BRANCH_NEWS, Work};
use crate::hook::checked_line;
use crate::hook::hearing::{self, Ask, Failure, Hearing, Hooked, Said, Surroundings};
use crate::hook::hidden_by_a_pipe;
use crate::hook::issue_news::{self, ISSUE_NEWS};
use crate::hook::job_ended;
use crate::hook::left_unchecked;
use crate::hook::made_by_hand;
use crate::hook::missing_tools;
use crate::hook::reply::{Given, Reply};
use crate::hook::standing::Standings;
use crate::hook::state_not_opened;
use crate::hook::still_held;
use crate::hook::stop_held_again;
use crate::hook::told::Untold;
use crate::hook::tools_heard;
use crate::hook::unread::why_unread;
use crate::hook::untold;
use crate::hook::warning::{Warning, WarnsOf};
use crate::hook::which_build::{self, Hands};
use crate::hook::{
    Answer, App, Concerns, Event, Handler, Limits, Moment, StateDir, Step,
    is_of_a_session_wf_started, is_of_an_asked_reviewer,
};
use crate::last_look::AskedBy;
use crate::mcp::ToolsOffered;
use crate::opened::{Mark, Opened};
use crate::output;
use crate::panics::caught;
use crate::start::{self, Asked, LINES_WAIT, LeftOut, START_TEXT, Start, StartLine, StartText};
use crate::unit_stands::AskingSession;

const HARNESS_FILE_UNREAD: &str = "hook-harness-file-unread";
const OPENED_SESSION: &str = "opened_session";
const TOGETHER_WORTH_LOGGING: Duration = Duration::from_millis(100);
const AROUND_THE_HANDLERS: Duration = Duration::from_secs(2);
const ENDING_DESCENDANTS: Duration = Duration::from_millis(250);
const LOGGING_ONCE_NOTHING_HOLDS_IT: Duration = Duration::from_secs(1);

impl Factory {
    pub fn on_hook(self, name: &str, handler: Handler) -> Factory {
        self.add_hook(name, None, handler)
    }

    pub fn on_hook_where(self, name: &str, concerns: Concerns, handler: Handler) -> Factory {
        self.add_hook(name, Some(concerns), handler)
    }

    pub fn has_hook(&self, name: &str) -> bool {
        self.hooks.iter().any(|hooked| hooked.name == name)
    }

    pub fn drops_hook(mut self, name: &str) -> Factory {
        assert!(
            self.has_hook(name),
            "drops_hook({name:?}) names no handler registered before it: name one that is, such as {:?}, which every factory begins with",
            made_by_hand::NAME
        );
        self.hooks.retain(|hooked| hooked.name != name);
        self
    }

    pub fn refuses_a_stop_at_most(mut self, times: u32) -> Factory {
        assert!(
            times > 0,
            "refuses_a_stop_at_most(0) would hold no session at its stop: register no handler that refuses one instead"
        );
        self.refuses_a_stop_at_most = Chosen::by_factory(times);
        self
    }

    fn add_hook(mut self, name: &str, concerns: Option<Concerns>, handler: Handler) -> Factory {
        assert!(
            !self.has_hook(name),
            "hook handler {name:?} is already registered, give each handler a different name"
        );
        self.hooks.push(Hooked {
            name: name.to_owned(),
            concerns,
            handler,
        });
        self
    }

    pub fn tells_the_person_what_was_checked(self) -> Factory {
        self.on_hook(checked_line::NAME, checked_line::HANDLER)
    }

    pub fn tells_the_person_when_tools_are_missing(self) -> Factory {
        self.on_hook_where(
            missing_tools::NAME,
            missing_tools::concerns,
            missing_tools::HANDLER,
        )
    }

    pub fn tells_a_session_what_it_still_holds(self) -> Factory {
        self.on_hook_where(still_held::NAME, still_held::concerns, still_held::HANDLER)
    }

    pub fn tells_a_session_when_its_job_ended(self) -> Factory {
        self.on_hook_where(job_ended::NAME, job_ended::concerns, job_ended::HANDLER)
    }

    pub fn tells_a_session_what_it_left_unchecked(self) -> Factory {
        self.on_hook_where(
            left_unchecked::NAME,
            left_unchecked::concerns,
            left_unchecked::HANDLER,
        )
    }

    pub fn tells_a_session_of_a_failure_a_pipe_hid(self) -> Factory {
        self.on_hook_where(
            hidden_by_a_pipe::NAME,
            hidden_by_a_pipe::concerns,
            hidden_by_a_pipe::HANDLER,
        )
    }

    pub(super) fn tools_offered(&self) -> ToolsOffered {
        ToolsOffered {
            factory: self.name.clone(),
            install: self.entries().ok(),
            ground_rules: self.ground_rules.clone(),
            tools: self.tools.iter().map(|tool| tool.name.clone()).collect(),
            script_tools: self.script_tool_names(),
            from_files: self.read_from_files(),
            to_owners_sessions: wf_tools(&self.of_an_owners_session())
                .into_iter()
                .filter(|tool| tool.owners_sessions)
                .map(|tool| tool.name)
                .collect(),
        }
    }

    pub(super) fn says_where_the_checked_line_shows(&self) -> Option<String> {
        self.hooks
            .iter()
            .any(|hooked| hooked.name == checked_line::NAME)
            .then(checked_line::where_it_shows)
    }

    #[track_caller]
    pub fn guard(mut self, guard: Guard) -> Factory {
        self.places
            .guards
            .insert(guard.name.clone(), std::panic::Location::caller());
        self.add_guard(guard)
    }

    pub(super) fn add_guard(mut self, guard: Guard) -> Factory {
        self.guards.add(guard);
        self.guards.add_those_of_wf();
        self
    }

    #[track_caller]
    pub fn guard_pack(mut self, pack: Pack) -> Factory {
        for guard in &pack.guards {
            self.places
                .guards
                .insert(guard.name.clone(), std::panic::Location::caller());
        }
        self.guards.add_pack(pack);
        self.guards.add_those_of_wf();
        self
    }

    pub fn drops_guard(mut self, name: &str) -> Factory {
        self.guards.drop_one(name);
        self
    }

    pub fn softens_guard(mut self, name: &str) -> Factory {
        self.guards.soften_one(name);
        self
    }

    pub fn watches_guard(mut self, name: &str) -> Factory {
        self.guards.watch_one(name);
        self
    }

    pub fn guards(&self) -> &[Guard] {
        self.guards.in_force()
    }

    pub fn hook_limits(mut self, limits: Limits) -> Factory {
        for (moment, limit) in limits.each() {
            assert!(
                limit > SignedDuration::ZERO,
                "hook_limits gives the handlers {limit:#} at {moment}, so none could answer: give it a positive time"
            );
        }
        self.hook_limits = Chosen::by_factory(limits);
        self
    }

    pub fn start_line(mut self, line: StartLine) -> Factory {
        self.start_lines.push(line);
        self
    }

    pub fn start_text_bytes(mut self, most: usize) -> Factory {
        self.start_text_bytes = Chosen::by_factory(most);
        self
    }

    pub fn tells_of_named_issues(mut self) -> Factory {
        self.tells_of_named_issues = true;
        self
    }

    pub fn fetches_the_branch_every(mut self, interval: SignedDuration) -> Factory {
        assert!(
            interval >= SHORTEST_INTERVAL,
            "fetches_the_branch_every({interval:#}) would ask the remote all the time: give it at least {SHORTEST_INTERVAL:#}, such as SignedDuration::from_mins(15)"
        );
        self.fetches_the_branch_every = Chosen::by_factory(Some(interval));
        self
    }

    pub(super) fn fetch_the_branch(
        &self,
        clock: &dyn Fn() -> Timestamp,
    ) -> anyhow::Result<ExitCode> {
        let top = crate::logging::git_toplevel().context(
            "the default branch is fetched into a git checkout, and this directory is not in one",
        )?;
        let tree = WorkTree::around(&top)
            .with_context(|| format!("cannot find the repository of {}", top.display()))?;
        let fetches = Fetches::in_repository(Path::new(&tree.repository), &self.default_branch());
        match fetches.fetch(&top, clock) {
            Ok(Some(Fetched { tip, .. })) => {
                tracing::info!(name: "branch_fetch.fetched", tip, "branch_fetch.fetched");
            }
            Ok(None) => {
                tracing::info!(name: "branch_fetch.left_to_another", "branch_fetch.left_to_another");
            }
            Err(error) => {
                tracing::info!(name: "branch_fetch.failed", error = format!("{error:#}"), "branch_fetch.failed");
                return Err(error);
            }
        }
        Ok(ExitCode::SUCCESS)
    }

    fn branch_work(&self, event: &Event, state_dir: &StateDir) -> Option<Work> {
        let every = (*self.fetches_the_branch_every)?;
        let state_dir = state_dir.find().ok()?;
        branch_news::work_at(
            event,
            &state_dir,
            self.default_branch(),
            every,
            crate::now(),
        )
    }

    pub(super) fn answer_hook(&self, args: &HookArgs, global: &Global) -> ExitCode {
        let in_a_lane = std::env::var_os(lane::WF_UNIT).is_some();
        let answers_nothing =
            self.guards().is_empty() && (is_of_an_asked_reviewer() || self.only_guards());
        let reply = Arc::new(Reply::to(args.app));
        if is_of_a_session_wf_started() && answers_nothing {
            reply.give_once(&[]);
            return ExitCode::SUCCESS;
        }
        let not_opened = match which_build::answers(global.state_dir.as_deref(), in_a_lane) {
            Hands::Over => return ExitCode::from(which_build::PASSES_EXIT),
            Hands::Here(not_opened) => not_opened,
        };
        if let Err(error) = self.hear(
            args,
            global,
            &reply,
            not_opened
                .as_ref()
                .filter(|_| !answers_nothing && !is_of_an_asked_reviewer()),
        ) {
            output::error(&error);
        }
        end_with_all_it_started(&reply)
    }

    fn only_guards(&self) -> bool {
        self.start_lines.is_empty()
            && self
                .hooks
                .iter()
                .all(|hooked| hooked.name == made_by_hand::NAME)
    }

    fn hear(
        &self,
        args: &HookArgs,
        global: &Global,
        reply: &Arc<Reply>,
        not_opened: Option<&NotOpened>,
    ) -> anyhow::Result<()> {
        let mut input = Vec::new();
        std::io::Read::read_to_end(&mut std::io::stdin(), &mut input)
            .context("cannot read the hook's input")?;
        let sent_by = args.app.that_sent(&input);
        if self.is_heard_through_a_file_of_its_own(args.app, sent_by) {
            return Ok(());
        }
        let Some(event) = Event::read(args.app, &input, Step::of_this_process()) else {
            return self.counts_unread(sent_by, &input, global, reply);
        };
        let limit = self.hook_limits.at(&event.moment).unsigned_abs();
        end_after(limit.saturating_add(AROUND_THE_HANDLERS), Arc::clone(reply))?;
        let adopted = os::adopt_orphans();
        let event = Arc::new(event);
        let named = self.issues_to_tell_of(&event);
        let to_look_in = StateDir::given_as(global.state_dir.as_deref());
        let ran_already = !self.guards().is_empty()
            && tools_heard::hears_of_a_call_only_after_it(&event, &to_look_in);
        let is_over = matches!(event.moment, Moment::AfterTool { .. });
        let is_compared = is_over
            && self
                .guards()
                .iter()
                .any(guard::Guard::compares_after_the_call);
        let input_of = event.input_judged(ran_already);
        let starts = matches!(event.moment, Moment::SessionStarts(_));
        let (guard_standings, ways, ends_a_way) = (input_of.is_some() || is_compared || starts)
            .then(|| to_look_in.find().ok())
            .flatten()
            .map(|state_dir| {
                let ways = Ways::read(&state_dir).unwrap_or_default();
                let ends_a_way =
                    ways.has_one_to_end(&self.guards) && MainsCode::running(&state_dir).is_some();
                (GuardStandings::read(&state_dir), ways, ends_a_way)
            })
            .unwrap_or_default();
        let mut guards = self.guards_and_the_one_on_allowing(&ways);
        let not_noted = if guards.is_empty() {
            None
        } else {
            tools_heard::note(&event, &to_look_in, crate::now()).err()
        };
        guards.retain(|held| !guard_standings.leaves_out(&held.guard.name, crate::now()));
        let opened = Opened::by_a_hook(&event);
        let somebody_may_be_there = opened.is_some();
        let told_in_the_log = Global {
            quiet: true,
            ..global.clone()
        };
        crate::logging::hold_until_the_log_opens(told_in_the_log.verbosity(), "hook")?;
        let judging = self
            .judge(&guards, (&event, ran_already), global, limit)
            .where_a_person_can_be_asked(somebody_may_be_there && event.can_ask_a_person());
        let judged = LazyCell::new(move || judging.judged());
        let tried = LazyCell::new(|| judged.tried(input_of));
        let standings_stay = || guard_standings.has_nothing_to_learn_from(&tried, crate::now());
        let judged_nothing = || judged.has_nothing_to_log() && standings_stay();
        let concerned: Vec<&Hooked> = self
            .hooks
            .iter()
            .filter(|_| !is_of_an_asked_reviewer())
            .filter(|hooked| hooked.is_concerned_by(&event, &to_look_in))
            .collect();
        let branch_work = self.branch_work(&event, &to_look_in);
        let is_followed = event.is_about_a_command()
            && guards
                .iter()
                .any(|held| held.guard.follows_commands.is_some());
        let may_end_a_watched_call = is_over
            && to_look_in
                .find()
                .is_ok_and(|state_dir| watched_calls::has_any(&state_dir, &event.session));
        let may_settle_an_asked_call = !matches!(event.moment, Moment::BeforeTool(_))
            && to_look_in
                .find()
                .is_ok_and(|state_dir| asked_calls::has_any(&state_dir, &event.session));
        let warnings: Vec<Warning> = self
            .to_warn_of(not_opened)
            .into_iter()
            .filter_map(|of| Warning::due(of, &event, &to_look_in))
            .collect();
        let asks_no_other = concerned.is_empty()
            && !ends_a_way
            && !may_end_a_watched_call
            && !may_settle_an_asked_call
            && warnings.is_empty()
            && named.is_empty()
            && branch_work.is_none()
            && !self.tells_the_start(&event.moment);
        if asks_no_other && opened.is_none() && !is_followed && judged_nothing() {
            return Ok(());
        }
        let state_dir = to_look_in.find()?;
        let mark = opened
            .as_ref()
            .filter(|_| !matches!(event.moment, Moment::SessionStarts(_) | Moment::SessionEnds))
            .and_then(|opened| opened.fresh_mark(&state_dir, crate::now()));
        if asks_no_other && (opened.is_none() || mark.is_some()) && judged_nothing() {
            if !is_followed {
                return Ok(());
            }
            let surroundings = self.surroundings()(state_dir.clone());
            let followed = (&*event, false, Given::InTime);
            let to_log = guard::follow_commands(&guards, &judged, followed, &surroundings.hand());
            return log_only(to_log, &event, mark, &told_in_the_log, &state_dir);
        }
        if let Err(error) = crate::logging::create_state_dir(&state_dir) {
            output::error(&error);
        }
        crate::run_in(&state_dir, &told_in_the_log, "hook", |state_dir, clock, _| {
            let span = span_of(&event, mark);
            let _entered = span.enter();
            if let Err(error) = adopted
                && error.kind() != std::io::ErrorKind::Unsupported
            {
                tracing::warn!(name: "hook.orphans_not_adopted", %error, "hook.orphans_not_adopted");
            }
            if let Some(error) = not_noted {
                tracing::warn!(name: "hook.tool_heard_not_kept", error = format!("{error:#}"), "hook.tool_heard_not_kept");
            }
            let standings = Standings::of(state_dir, &event);
            let left_out = standings.left_out();
            let asked_of_the_factory: Vec<&Hooked> = concerned
                .into_iter()
                .filter(|hooked| !left_out.contains(&hooked.name))
                .collect();
            let surroundings = self.surroundings()(state_dir.to_path_buf());
            let database = state_dir.join(DATABASE_FILE);
            let there_before_the_recording = database.exists();
            let tells_of_issues = !named.is_empty()
                && there_before_the_recording
                && !left_out.contains(ISSUE_NEWS);
            let recording = opened.filter(|_| mark.is_none()).and_then(|opened| {
                let top = surroundings.root.clone();
                opened.record_beside(&event, top, state_dir, clock())
            });
            let known = there_before_the_recording.then_some(database);
            let start_lines = self.ask_start_lines(&event, state_dir, known, clock(), limit);
            let issue_news =
                tells_of_issues.then(|| self.ask_issue_news(named, &event, &surroundings));
            let branch_news = branch_work
                .filter(|_| !left_out.contains(BRANCH_NEWS))
                .map(|work| ask_branch_news(work, &event, state_dir, clock(), limit));
            let wfs_own = issue_news.into_iter().chain(branch_news);
            let hearing = hearing::hear(&asked_of_the_factory, wfs_own, &event, &surroundings, limit);
            let start_text = start_lines.map(|asked| asked.text(*self.start_text_bytes));
            let told_at_the_start = start_text
                .iter()
                .map(|told| Answer::ForAgent(told.text.clone()));
            let settled = if somebody_may_be_there && !is_over {
                judged.settled(&event, state_dir, clock())
            } else {
                Settled::default()
            };
            let beside_a_question = judged.warnings_beside_a_question(&settled);
            let of_the_guards = if ran_already {
                judged.told_after(&event)
            } else {
                judged.answer(&settled, &self.name)
            };
            let warned: Vec<(&Warning, Answer)> = warnings
                .iter()
                .filter_map(|warning| Some((warning, warning.say(clock())?)))
                .collect();
            let answers: Vec<Answer> = [of_the_guards, beside_a_question]
                .into_iter()
                .chain(warned.iter().map(|(_, said)| said.clone()))
                .chain(told_at_the_start)
                .chain(hearing.answers())
                .collect();
            let held_again =
                stop_held_again::counted(&event, *self.refuses_a_stop_at_most, state_dir, clock());
            let told = event.tell_at_a_stop(&answers, held_again);
            let is_refused = event.is_refused_by(&answers);
            let mut watched = judged.watched_call(is_refused && !is_over, clock());
            if let Some(watched) = watched.as_ref().filter(|watched| watched.may_run()) {
                if is_over {
                    watched_calls::ended_already(&watched.id, &event);
                } else {
                    watched_calls::begins(&watched.id, &event, state_dir, clock());
                }
            }
            let given = reply.give_once(&told.lines());
            let is_too_late = given == Given::TooLate;
            let asked = judged
                .call_asked_about(&settled, is_refused, clock())
                .filter(|_| !is_too_late);
            if let Some(asked) = &asked {
                asked_calls::begins(asked, &event, state_dir, clock());
            }
            if is_too_late {
                refusals::take_back_the_untold(&settled, &event.session, state_dir, clock());
                if let Some(watched) = watched.as_mut().filter(|watched| !watched.may_run()) {
                    watched.runs_all_the_same();
                    watched_calls::begins(&watched.id, &event, state_dir, clock());
                }
            }
            let is_refused = is_refused && !is_too_late;
            if is_refused && matches!(event.moment, Moment::BeforeTool(_)) {
                tell_of_the_refusal(&asked_of_the_factory, &event, &surroundings);
            }
            let untold: &[Untold] = if is_too_late {
                &[Untold::ForAgent, Untold::ForPerson]
            } else {
                &told.untold
            };
            for (warning, said) in &warned {
                warning.say_again_what_was_untold(said, untold, clock());
            }
            if may_end_a_watched_call {
                watched_calls::ends(&event, state_dir, clock());
            }
            if may_settle_an_asked_call {
                asked_calls::settles(&event, state_dir, clock());
            }
            let followed = (&*event, is_refused, given);
            for log in guard::follow_commands(&guards, &judged, followed, &surroundings.hand()) {
                log();
            }
            if !is_too_late {
                untold::log_once(&told.untold, &event, state_dir, clock());
            }
            if let Some(id) = recording.and_then(|recording| recording.within(limit)) {
                span.record(OPENED_SESSION, id.0);
            }
            if let Some(start_text) = &start_text {
                log_start_text(start_text, given);
            }
            let reached = if is_too_late {
                Reached::NobodyInTime
            } else {
                Reached::TheApp {
                    asked: asked.as_deref(),
                }
            };
            judged.log(
                &event,
                &settled,
                ran_already,
                watched.as_ref(),
                reached,
                state_dir,
            );
            if let Some((app, Err(why))) = &tried.input_of {
                log_unread(*app, why);
            }
            if !standings_stay() {
                standing::note(&tried, state_dir, clock());
            }
            if starts {
                self.guards.note_or_log(state_dir, clock());
            }
            if ends_a_way {
                ways::end_or_log(&self.guards, state_dir, clock());
            }
            log(&hearing, limit, given);
            standings.note(&hearing.said, clock());
            Ok(ExitCode::SUCCESS)
        })
        .map(|_: ExitCode| ())
    }

    fn to_warn_of(&self, not_opened: Option<&NotOpened>) -> Vec<WarnsOf> {
        let of_the_state = not_opened.map(|not_opened| {
            let build = self.install().ok().map(|install| install.build_words());
            WarnsOf {
                kept_in: state_not_opened::DIR,
                told_again_when_this_changes: String::new(),
                text: state_not_opened::text(not_opened, &self.name, build.as_deref()),
            }
        });
        let of_the_file = self
            .tells_a_session_of_the_file()
            .filter(|_| !is_of_an_asked_reviewer())
            .map(|text| WarnsOf {
                kept_in: HARNESS_FILE_UNREAD,
                told_again_when_this_changes: text.clone(),
                text,
            });
        of_the_state.into_iter().chain(of_the_file).collect()
    }

    fn counts_unread(
        &self,
        sent_by: App,
        input: &[u8],
        global: &Global,
        reply: &Arc<Reply>,
    ) -> anyhow::Result<()> {
        let limit = self.hook_limits.before_tool.unsigned_abs();
        end_after(limit.saturating_add(AROUND_THE_HANDLERS), Arc::clone(reply))?;
        reply.give_once(&[]);
        let why = why_unread(input);
        let error =
            anyhow::anyhow!("the hook's input is no moment that wf knows of {sent_by}: {why}");
        let state_dir = StateDir::given_as(global.state_dir.as_deref()).find()?;
        crate::logging::create_state_dir(&state_dir)?;
        let told_in_the_log = Global {
            quiet: true,
            ..global.clone()
        };
        crate::run_in(
            &state_dir,
            &told_in_the_log,
            "hook",
            |state_dir, clock, _| {
                log_unread(sent_by, &why);
                let tried = Tried {
                    guards: Vec::new(),
                    input_of: Some((sent_by, Err(why))),
                };
                standing::note(&tried, state_dir, clock());
                Err(error)
            },
        )
        .map(|_: ExitCode| ())
    }

    fn is_heard_through_a_file_of_its_own(&self, asked_as: App, sent_by: App) -> bool {
        asked_as == App::ClaudeCode
            && sent_by == App::Cursor
            && self
                .entries()
                .ok()
                .zip(crate::logging::toplevel_by_files_or_git())
                .is_some_and(|(install, top)| install.has_cursors_own_hooks(&top))
    }

    pub(super) fn guards_and_the_one_on_allowing(&self, here: &Ways) -> Vec<InForce> {
        if self.guards().is_empty() {
            return Vec::new();
        }
        let runs = os::executable().ok();
        let runs = runs
            .as_deref()
            .and_then(|program| program.file_name()?.to_str());
        let built = self.crate_built_from().map(|(_, binary)| binary);
        let programs: Vec<&str> = [Some(self.name.as_str()), built, runs]
            .into_iter()
            .flatten()
            .collect();
        let on_allowing = InForce {
            guard: guard::that_only_a_person_allows(&programs),
            way: Way::Strict,
        };
        self.guards.to_judge(here).chain([on_allowing]).collect()
    }

    fn judge<'g>(
        &self,
        guards: &'g [InForce],
        (event, ran_already): (&Arc<Event>, bool),
        global: &Global,
        limit: Duration,
    ) -> Judging<'g> {
        crate::guard::hides_what_is_listed_where_it_acts(event);
        let given = global.state_dir.clone();
        let surroundings = self.surroundings();
        let surroundings = move || {
            let state_dir = crate::logging::state_dir(given.as_deref())?;
            anyhow::Ok(surroundings(state_dir))
        };
        if matches!(event.moment, Moment::AfterTool { .. }) {
            let look_back = LooksBack::with_what_is_around(surroundings);
            return Judging::of_a_call_that_ran(guards, (event, ran_already), look_back, limit);
        }
        let look_again =
            move |looks: LooksAgain, asked: &AskedOf<'_>| looks(asked, &surroundings()?.hand());
        Judging::all_at_once(guards, event, look_again, limit)
    }

    pub(super) fn surroundings(&self) -> impl Fn(PathBuf) -> Surroundings + Clone + Send + use<> {
        let (gh, scopes) = (self.gh.clone(), self.scoped.clone());
        let (owner_checks, owner_jobs) = (self.owner_checks.clone(), self.owner_jobs.clone());
        let default_worker = self.default_worker();
        let checks_by_eye = self.checks_by_eye.clone();
        let deciding_files = self.deciding_files.clone();
        let stack_gates = self.stack_gates();
        let default_branch = self.default_branch();
        let starts = self.starts_by();
        let issue_queues = self.issue_queues();
        let memory_reserve = *self.memory_reserve;
        let slot_limits = self.slot_limits.clone();
        let offers = self.tools_offered();
        let guards = self.guards.in_force().to_vec();
        move |state_dir| Surroundings {
            state_dir,
            root: crate::logging::toplevel_by_files_or_git(),
            gh: gh.clone(),
            scopes: scopes.clone(),
            owner_checks: owner_checks.clone(),
            checks_by_eye: checks_by_eye.clone(),
            deciding_files: deciding_files.clone(),
            default_branch: default_branch.clone(),
            starts,
            memory_reserve,
            slot_limits: slot_limits.clone(),
            offers: offers.clone(),
            guards: guards.clone(),
            answer_by: None,
            owner_jobs: owner_jobs.clone(),
            default_worker: Some(default_worker.clone()),
            stack_gates: stack_gates.clone(),
            issue_queues: issue_queues.clone(),
        }
    }

    fn queues_to_tell_of(&self) -> Vec<lane::IssueQueue> {
        if !self.tells_of_named_issues {
            return Vec::new();
        }
        self.issue_queues()
    }

    fn issues_to_tell_of(&self, event: &Event) -> Vec<lane::NamedIssue> {
        if is_of_an_asked_reviewer() || self.queues_to_tell_of().is_empty() {
            return Vec::new();
        }
        issue_news::issues_a_person_named(event)
    }

    fn ask_issue_news(
        &self,
        named: Vec<lane::NamedIssue>,
        event: &Arc<Event>,
        surroundings: &Surroundings,
    ) -> (String, Ask<Answer>) {
        let queues = self.queues_to_tell_of();
        let event = Arc::clone(event);
        let surroundings = surroundings.clone();
        let ask: Ask<Answer> =
            Box::new(move || issue_news::told(&event, &named, &queues, &surroundings.hand()));
        (ISSUE_NEWS.to_owned(), ask)
    }

    fn tells_the_start(&self, moment: &Moment) -> bool {
        !self.start_lines.is_empty()
            && !is_of_an_asked_reviewer()
            && matches!(moment, Moment::SessionStarts(_))
    }

    fn ask_start_lines(
        &self,
        event: &Event,
        state_dir: &Path,
        database: Option<PathBuf>,
        now: Timestamp,
        limit: Duration,
    ) -> Option<Asked> {
        if !self.tells_the_start(&event.moment) {
            return None;
        }
        let wait = LINES_WAIT.min(limit);
        let start = Start::new(
            event.folder.clone(),
            (&self.remote, &self.branch),
            now,
            wait,
        )
        .knowing_the_units_in(database, AskingSession::of(event))
        .asked_by(Opened::by_a_hook(event).map(|_| AskedBy {
            app: event.app,
            session: event.session.clone(),
            state_dir: state_dir.to_path_buf(),
        }));
        Some(start::ask(&self.start_lines, &start, wait))
    }
}

fn tell_of_the_refusal(hooked: &[&Hooked], event: &Event, surroundings: &Surroundings) {
    for Hooked { name, handler, .. } in hooked {
        let hand = surroundings.hand();
        let heard = caught(|| handler.hears_that_the_call_was_refused(event, &hand))
            .unwrap_or_else(|panicked| Err(anyhow::anyhow!("it panicked: {}", panicked.words)));
        if let Err(error) = heard {
            tracing::warn!(name: "hook.refusal_not_heard", handler = name, error = format!("{error:#}"), "hook.refusal_not_heard");
        }
    }
}

fn log_only(
    to_log: Vec<ToLog>,
    event: &Event,
    mark: Option<Mark>,
    told_in_the_log: &Global,
    state_dir: &Path,
) -> anyhow::Result<()> {
    if to_log.is_empty() {
        return Ok(());
    }
    crate::run_in(state_dir, told_in_the_log, "hook", |_, _, _| {
        let _entered = span_of(event, mark).entered();
        to_log.into_iter().for_each(|log| log());
        Ok(ExitCode::SUCCESS)
    })
    .map(|_: ExitCode| ())
}

fn ask_branch_news(
    work: Work,
    event: &Arc<Event>,
    state_dir: &Path,
    now: Timestamp,
    limit: Duration,
) -> (String, Ask<Answer>) {
    let (event, state_dir) = (Arc::clone(event), state_dir.to_path_buf());
    let ask: Ask<Answer> = Box::new(move || work.done(&event, &state_dir, now, limit));
    (BRANCH_NEWS.to_owned(), ask)
}

fn end_after(limit: Duration, reply: Arc<Reply>) -> anyhow::Result<()> {
    std::thread::Builder::new()
        .name(String::from("hook limit"))
        .spawn(move || {
            std::thread::sleep(limit);
            reply.give_once(&[]);
            os::start_nothing_more_and_kill_descendants_for_those_who_wait_on_them(
                ENDING_DESCENDANTS,
            );
            std::thread::sleep(LOGGING_ONCE_NOTHING_HOLDS_IT);
            end_with_all_it_started(&reply)
        })
        .context("cannot start the thread that ends the hook at its limit")?;
    Ok(())
}

fn end_with_all_it_started(reply: &Reply) -> ! {
    reply.give_once(&[]);
    os::start_nothing_more_and_end_descendants(ENDING_DESCENDANTS);
    std::process::exit(0)
}

fn span_of(event: &Event, mark: Option<Mark>) -> tracing::Span {
    tracing::info_span!(
        "hook",
        app = %event.app,
        moment = <&str>::from(&event.moment),
        session = event.session,
        opened_session = mark.map(|mark| mark.id.0),
        subagent = event.subagent,
        review = std::env::var(lane::WF_REVIEW).ok().and_then(|id| id.parse::<i64>().ok()),
        unit = event.step.map(|step| step.unit.0),
        attempt = event.step.map(|step| step.attempt),
        effect = event.step.map(|step| step.effect),
    )
}

fn log_start_text(StartText { text, left_out }: &StartText, given: Given) {
    for LeftOut { name, why, error } in left_out {
        tracing::warn!(name: "hook.start_line_left_out", line = name, why = %why, error, "hook.start_line_left_out");
    }
    if text.is_empty() {
        return;
    }
    if given == Given::TooLate {
        log_too_late(START_TEXT, "for_agent");
    } else {
        let bytes = text.len();
        tracing::info!(name: "hook.answered", handler = START_TEXT, answered = "for_agent", bytes, "hook.answered");
    }
}

fn log_too_late(handler: &str, answered: &str) {
    tracing::warn!(name: "hook.answered_too_late", handler, answered, "hook.answered_too_late");
}

fn log(hearing: &Hearing, limit: Duration, given: Given) {
    let slow = hearing.together > TOGETHER_WORTH_LOGGING;
    for Said {
        handler,
        answer,
        took,
    } in &hearing.said
    {
        match answer {
            Ok(Answer::Nothing) => {}
            Ok(answer) if given == Given::TooLate => log_too_late(handler, answer.into()),
            Ok(answer) => {
                let answered: &str = answer.into();
                tracing::info!(name: "hook.answered", handler, answered, "hook.answered");
            }
            Err(Failure::Error(error) | Failure::StateNotOpened(error)) => {
                tracing::warn!(name: "hook.failed", handler, error, "hook.failed");
            }
            Err(Failure::Panicked { at }) => {
                tracing::warn!(name: "hook.panicked", handler, at, "hook.panicked");
            }
            Err(Failure::OverTime) => {
                tracing::warn!(name: "hook.over_time", handler, given_ms = millis(limit), "hook.over_time");
            }
        }
        if slow && *answer != Err(Failure::OverTime) {
            tracing::info!(name: "hook.took", handler, took_ms = millis(*took), "hook.took");
        }
    }
}

fn log_unread(app: App, why: &str) {
    tracing::warn!(name: "hook.input_unread", app = %app, why, "hook.input_unread");
}

fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

mod at;
mod attach_picture;
mod backup;
mod base_on_remote;
mod chosen;
mod clean;
mod clock;
mod describe;
mod dev;
mod dispatch;
mod doctor;
mod extension;
mod file_guards;
mod fork;
mod git_hook;
mod github_tokens;
mod goal_lane;
mod guards;
mod harness_file;
mod hook;
mod in_flight;
mod in_the_lanes;
mod install;
mod keeper;
mod landing;
mod last_run;
mod mcp;
mod merging;
mod needed_checks;
mod news;
mod personal;
mod planned_checks;
mod question_comments;
mod rehearsed;
mod remote_branches;
mod restart;
mod restore;
mod run_answers;
mod run_changes;
mod run_check;
mod saw;
mod schedule;
mod session;
mod session_settings;
mod sign_in;
mod stack_landing;
mod stand_in;
mod status;
mod trees;
mod trust;
mod unapproved;
mod unused;
mod up;
mod update;
mod usage;
mod verified;
mod verify;
mod why;
mod work_lane;

use std::collections::{BTreeMap, BTreeSet};

use jiff::SignedDuration;
use lane::{
    ClaudeCode, DEFAULT_LEASE_TTL, Lander, Prepare, Program, Programs, Repo, Settings, Worker,
};

use crate::mcp::{ExplainsFailures, JobTarget, SessionTool, TakesATarget};
use crate::schedule::{
    CommandFn, EveryFn, ExitCodeFn, Handler, OwnCommand, OwnRun, Runs, Scheduled,
};
use crate::start::{DEFAULT_START_TEXT_BYTES, StartLine};

pub use chosen::{Chosen, ChosenBy};
pub use clock::SystemClock;
pub use file_guards::GivesGuides;
pub(crate) use file_guards::WrongInAFile;
pub(crate) use git_hook::REFUSES_EXIT as GIT_HOOK_REFUSES_EXIT;
pub use git_hook::{SET_BY_AN_AGENT_APP, set_by_an_agent_app};
pub(crate) use github_tokens::path_with_session_gh;
pub(crate) use harness_file::tools_left_out_of_the_file;
pub use rehearsed::{Rehearsed, Stage};
pub(crate) use run_answers::ANSWERS_ITSELF_ENV;
pub(crate) use run_check::{NO_VERDICT_EXIT, checked_to_the_end};

pub const DEFAULT_MODEL: &str = "opus";
const DEFAULT_IDLE: SignedDuration = SignedDuration::from_secs(5);

enum Built {
    NotSaid,
    From { manifest: String, bin: String },
    OnThePath { program: String },
    NotHere,
}

pub struct Factory {
    name: String,
    programs: Programs,
    programs_with_lander: BTreeSet<String>,
    named_workers: lane::NamedWorkers,
    worker: Chosen<std::sync::Arc<dyn Worker + Send + Sync>>,
    keeps_the_choice_of_worker: Chosen<Option<String>>,
    remote: Chosen<String>,
    branch: Chosen<String>,
    code_also_on: BTreeSet<String>,
    fork: Option<String>,
    operator_sign_off: Option<bool>,
    max_attempts: Chosen<u32>,
    max_sessions: Chosen<Option<u32>>,
    max_tokens: Chosen<Option<lane::MaxTokens>>,
    max_session_time: Chosen<Option<SignedDuration>>,
    max_refusals: Chosen<u32>,
    checks_run_again: Chosen<u32>,
    queue_cap: Chosen<u32>,
    lands_in_stacks_of: Chosen<u32>,
    questions_take_defaults_after: Chosen<Option<SignedDuration>>,
    lease: Chosen<SignedDuration>,
    owner_lease: Chosen<SignedDuration>,
    lander: Chosen<Lander>,
    session_tools: Chosen<bool>,
    tools: Vec<SessionTool>,
    script_folders: Vec<std::path::PathBuf>,
    explains_failures: Vec<ExplainsFailures>,
    searches_sessions: Option<crate::mcp::SearchesSessions>,
    tells_of_lines: Option<crate::TellsOfLines>,
    ground_rules: Vec<String>,
    owner_jobs: Vec<lane::Run>,
    checkout_jobs: BTreeSet<String>,
    dev_servers: Vec<lane::DevServer>,
    owner_checks: Vec<lane::OperatorCheck>,
    places: verify::Places,
    checks_by_eye: Vec<lane::CheckByEye>,
    left_to_ci: Vec<lane::LeftToCi>,
    extensions: Vec<extension::Extension>,
    deciding_files: Option<lane::DecidingFiles>,
    builds_make_again: Option<lane::MadeAgain>,
    proves_new_tests: bool,
    test_files: Option<proof::TestFiles>,
    refuses_commits_left_unchecked: bool,
    fresh_reviewer: Option<crate::FreshReviewer>,
    job_targets: Vec<TakesATarget>,
    runs_ended_with_the_session: os::RunsWithInput,
    job_variables: Vec<crate::JobVariables>,
    personal: Vec<personal::Declaration>,
    env: Vec<(String, String)>,
    prepare: Option<Prepare>,
    starts_without_a_draft: bool,
    memory_reserve: Chosen<u64>,
    slot_limits: std::collections::BTreeMap<String, u32>,
    poll: Chosen<SignedDuration>,
    idle: Chosen<SignedDuration>,
    commands: Vec<OwnCommand>,
    scheduled: Vec<Scheduled>,
    probes: Vec<tracker::Probe>,
    expects: BTreeMap<String, SignedDuration>,
    on_down: Option<EveryFn>,
    pause_below: Chosen<u32>,
    holds_takes_while_paused: Chosen<bool>,
    takes_wishes: Chosen<Option<crate::Wishes>>,
    kinds: Vec<lane::LaneKind>,
    gh: Chosen<lane::Gh>,
    session_token_command: Option<Vec<String>>,
    pull_requests_every: Option<SignedDuration>,
    merge_method: Option<lane::MergeMethod>,
    news_tiers: BTreeMap<tracker::NewsKind, tracker::Tier>,
    sends_messages_with: Option<crate::up::Sender>,
    quiet_hours: Option<crate::up::ReadsQuietHours>,
    reads_replies_with: Option<crate::up::ReadsReplies>,
    builds_kept_unused: Chosen<SignedDuration>,
    job_outputs_whole_for: Chosen<SignedDuration>,
    job_outputs_at_most: Chosen<u64>,
    scopes: Vec<lane::Scope>,
    scope_of: Option<lane::ScopeOf>,
    scoped: Option<lane::Scopes>,
    built: Built,
    harness_file: Option<harness_file::Loaded>,
    private_file: Option<harness_file::Loaded>,
    gives_guides: Option<GivesGuides>,
    from_files: file_guards::FromFiles,
    keeps_its_build_current: Chosen<Option<crate::own_build::KeepsCurrent>>,
    requires: Vec<String>,
    refuses_up_when: Vec<fn() -> Option<String>>,
    needs_github_sign_in: bool,
    stack_lander: Option<(lane::RunCheck, String)>,
    stack_lander_quick_check: Option<lane::RunCheck>,
    stack_lander_named_tests: Option<crate::stack_lander::NamedTests>,
    stack_lander_same_check: Vec<lane::RunCheck>,
    stack_lander_toolchain: Vec<String>,
    stack_lander_keeps: Chosen<u64>,
    stack_lander_waits_for_company: Chosen<Option<SignedDuration>>,
    stack_lander_resolvers: Vec<lane::Resolver>,
    stack_lander_settles_with: Option<lane::RunCheck>,
    stack_lander_checks_reused_with: Option<lane::RunCheck>,
    guards: crate::guard::packs::Declared,
    names_within: Option<crate::room::NamesFactoriesWithin>,
    hooks: Vec<crate::hook::hearing::Hooked>,
    hook_limits: Chosen<crate::hook::Limits>,
    refuses_a_stop_at_most: Chosen<u32>,
    start_lines: Vec<StartLine>,
    start_text_bytes: Chosen<usize>,
    tells_of_named_issues: bool,
    fetches_the_branch_every: Chosen<Option<SignedDuration>>,
    undoes_with: Option<String>,
    updates_with: Option<String>,
    planned_env: BTreeMap<String, String>,
}

impl Factory {
    pub fn new(name: &str) -> Factory {
        Factory {
            name: name.to_owned(),
            programs: Programs::new(),
            programs_with_lander: BTreeSet::new(),
            named_workers: BTreeMap::new(),
            worker: Chosen::by_wf(std::sync::Arc::new(ClaudeCode::new(DEFAULT_MODEL))),
            keeps_the_choice_of_worker: Chosen::by_wf(None),
            remote: Chosen::by_wf(String::from("origin")),
            branch: Chosen::by_wf(String::from("main")),
            code_also_on: BTreeSet::new(),
            fork: None,
            operator_sign_off: None,
            max_attempts: Chosen::by_wf(tracker::DEFAULT_MAX_ATTEMPTS),
            max_sessions: Chosen::by_wf(None),
            max_tokens: Chosen::by_wf(None),
            max_session_time: Chosen::by_wf(None),
            max_refusals: Chosen::by_wf(tracker::DEFAULT_MAX_REFUSALS),
            checks_run_again: Chosen::by_wf(lane::DEFAULT_CHECKS_RUN_AGAIN),
            queue_cap: Chosen::by_wf(tracker::DEFAULT_QUEUE_CAP),
            lands_in_stacks_of: Chosen::by_wf(landing::STACKS_OF),
            questions_take_defaults_after: Chosen::by_wf(None),
            lease: Chosen::by_wf(DEFAULT_LEASE_TTL),
            owner_lease: Chosen::by_wf(lane::DEFAULT_OWNER_LEASE),
            lander: Chosen::by_wf(lane::serial),
            session_tools: Chosen::by_wf(true),
            tools: Vec::new(),
            script_folders: Vec::new(),
            explains_failures: Vec::new(),
            searches_sessions: None,
            tells_of_lines: None,
            ground_rules: Vec::new(),
            owner_jobs: Vec::new(),
            checkout_jobs: BTreeSet::new(),
            dev_servers: Vec::new(),
            owner_checks: Vec::new(),
            places: verify::Places::default(),
            checks_by_eye: Vec::new(),
            left_to_ci: Vec::new(),
            extensions: Vec::new(),
            deciding_files: None,
            builds_make_again: None,
            proves_new_tests: false,
            test_files: None,
            refuses_commits_left_unchecked: false,
            fresh_reviewer: None,
            job_targets: Vec::new(),
            runs_ended_with_the_session: os::RunsWithInput::default(),
            job_variables: Vec::new(),
            personal: Vec::new(),
            env: Vec::new(),
            prepare: None,
            starts_without_a_draft: false,
            memory_reserve: Chosen::by_wf(jobs::DEFAULT_MEMORY_RESERVE),
            slot_limits: std::collections::BTreeMap::new(),
            poll: Chosen::by_wf(lane::DEFAULT_POLL),
            idle: Chosen::by_wf(DEFAULT_IDLE),
            commands: Vec::new(),
            scheduled: Vec::new(),
            probes: Vec::new(),
            expects: BTreeMap::new(),
            on_down: None,
            pause_below: Chosen::by_wf(lane::DEFAULT_PAUSE_BELOW),
            holds_takes_while_paused: Chosen::by_wf(false),
            takes_wishes: Chosen::by_wf(None),
            kinds: Vec::new(),
            session_token_command: None,
            gh: Chosen::by_wf(lane::Gh {
                factory: Some(name.to_owned()),
                ..lane::Gh::on(SystemClock)
            }),
            pull_requests_every: None,
            merge_method: None,
            news_tiers: BTreeMap::new(),
            sends_messages_with: None,
            quiet_hours: None,
            reads_replies_with: None,
            builds_kept_unused: Chosen::by_wf(lane::DEFAULT_BUILDS_KEPT_UNUSED),
            job_outputs_whole_for: Chosen::by_wf(jobs::DEFAULT_OUTPUTS_KEPT.whole_for),
            job_outputs_at_most: Chosen::by_wf(jobs::DEFAULT_OUTPUTS_KEPT.at_most),
            scopes: Vec::new(),
            scope_of: None,
            scoped: None,
            built: Built::NotSaid,
            harness_file: None,
            private_file: None,
            gives_guides: None,
            from_files: file_guards::FromFiles::default(),
            keeps_its_build_current: Chosen::by_wf(None),
            requires: Vec::new(),
            refuses_up_when: Vec::new(),
            needs_github_sign_in: false,
            stack_lander: None,
            stack_lander_quick_check: None,
            stack_lander_named_tests: None,
            stack_lander_same_check: Vec::new(),
            stack_lander_toolchain: Vec::new(),
            stack_lander_keeps: Chosen::by_wf(lane::DEFAULT_MOST_IGNORED_BYTES),
            stack_lander_waits_for_company: Chosen::by_wf(None),
            stack_lander_resolvers: Vec::new(),
            stack_lander_settles_with: None,
            stack_lander_checks_reused_with: None,
            hooks: vec![crate::hook::hearing::Hooked {
                name: crate::hook::made_by_hand::NAME.to_owned(),
                concerns: Some(crate::hook::made_by_hand::concerns),
                handler: crate::hook::made_by_hand::HANDLER,
            }],
            guards: crate::guard::packs::Declared::default(),
            names_within: None,
            hook_limits: Chosen::by_wf(crate::hook::Limits::default()),
            refuses_a_stop_at_most: Chosen::by_wf(1),
            start_lines: Vec::new(),
            start_text_bytes: Chosen::by_wf(DEFAULT_START_TEXT_BYTES),
            tells_of_named_issues: false,
            fetches_the_branch_every: Chosen::by_wf(None),
            undoes_with: None,
            updates_with: None,
            planned_env: BTreeMap::new(),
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

    pub fn refuses_up_when(mut self, why: fn() -> Option<String>) -> Factory {
        self.refuses_up_when.push(why);
        self
    }

    pub fn needs_github_sign_in(mut self) -> Factory {
        self.needs_github_sign_in = true;
        self
    }

    pub fn built_from(mut self, manifest: &str, bin: &str) -> Factory {
        self.built = Built::From {
            manifest: manifest.to_owned(),
            bin: bin.to_owned(),
        };
        self
    }

    pub fn installed_as(mut self, program: &str) -> Factory {
        self.built = Built::OnThePath {
            program: program.to_owned(),
        };
        self
    }

    fn installed_program(&self) -> Option<&str> {
        match &self.built {
            Built::OnThePath { program } => Some(program),
            Built::NotSaid | Built::NotHere | Built::From { .. } => None,
        }
    }

    fn crate_built_from(&self) -> Option<(&str, &str)> {
        match &self.built {
            Built::From { manifest, bin } => Some((manifest, bin)),
            Built::NotSaid | Built::NotHere | Built::OnThePath { .. } => None,
        }
    }

    pub fn keeps_its_build_current(mut self, build: crate::own_build::KeepsCurrent) -> Factory {
        self.keeps_its_build_current = Chosen::by_factory(Some(build));
        self
    }

    fn checked_own_build(&self) -> Result<(), String> {
        if self.keeps_its_build_current.is_some() && self.crate_built_from().is_none() {
            return Err(String::from(
                "the factory sets keeps_its_build_current and does not say how it is built: add .built_from(manifest, env!(\"CARGO_BIN_NAME\")) with its Cargo.toml relative to the repo's top, or drop keeps_its_build_current",
            ));
        }
        Ok(())
    }

    #[track_caller]
    pub fn scope(mut self, scope: lane::Scope) -> Factory {
        for check in scope.checks() {
            self.places.landing(check);
        }
        self.scopes.push(scope);
        self
    }

    pub fn scope_of(mut self, scope_of: lane::ScopeOf) -> Factory {
        self.scope_of = Some(scope_of);
        self
    }

    fn checked_queue_cap(&self) -> Result<(), String> {
        match *self.queue_cap {
            0 => Err(String::from(
                "the factory sets queue_cap(0), so no lane could ever claim a unit: set a cap of at least one, such as .queue_cap(1), or drop queue_cap for the default",
            )),
            _ => Ok(()),
        }
    }

    fn checked_question_defaults(&self) -> Result<(), String> {
        match *self.questions_take_defaults_after {
            Some(shortest) if shortest < SignedDuration::from_mins(1) => Err(format!(
                "the factory sets questions_take_defaults_after({shortest:#}), which leaves nobody time to answer: give at least a minute, such as SignedDuration::from_hours(4), or drop it so that questions wait for the operator"
            )),
            _ => Ok(()),
        }
    }

    fn checked_kinds_worked_from_a_body(&self) -> Result<(), String> {
        self.checked_works_from_a_body(
            "undoes_with",
            self.undoes_with.as_deref(),
            "read an issue and build the change again",
        )?;
        self.checked_works_from_a_body(
            "updates_with",
            self.updates_with.as_deref(),
            "look for an issue and not find the change notes and the errors",
        )
    }

    fn checked_works_from_a_body(
        &self,
        setting: &str,
        kind: Option<&str>,
        would: &str,
    ) -> Result<(), String> {
        let Some(kind) = kind else {
            return Ok(());
        };
        if self.issue_kinds().iter().any(|issues| issues == kind) {
            return Err(format!(
                "the factory sets {setting}({kind:?}), whose units come from GitHub issues, so its program would {would}: name a kind whose program works from the unit's body and accepts a session that changes nothing"
            ));
        }
        let kinds = self.program_kinds();
        if !kinds.iter().any(|worked| worked == kind) {
            return Err(format!(
                "the factory sets {setting}({kind:?}), and no program works that kind: add .program({kind:?}, ...), or name one of {}",
                kinds.join(", ")
            ));
        }
        Ok(())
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

    fn program_kinds(&self) -> Vec<String> {
        self.programs.kinds().map(str::to_owned).collect()
    }

    fn issue_queues(&self) -> Vec<lane::IssueQueue> {
        self.kinds
            .iter()
            .filter_map(lane::LaneKind::issue_queue)
            .collect()
    }

    fn issue_kinds(&self) -> Vec<String> {
        self.issue_queues()
            .iter()
            .map(|queue| queue.kind.to_owned())
            .collect()
    }

    pub fn issue_lane(mut self, name: &str, queue: lane::IssueQueue) -> Factory {
        self.kinds.push(lane::LaneKind::issues(name, queue));
        self.needs_github_sign_in()
    }

    pub fn lane(
        mut self,
        name: &str,
        take: impl Fn(&mut lane::Take<'_>) -> Result<lane::Took, lane::TakeFailed>
        + Send
        + Sync
        + 'static,
    ) -> Factory {
        self.kinds.push(lane::LaneKind::new(name, take));
        self
    }

    pub fn queued_lane(mut self, name: &str, kinds: &[&str]) -> Factory {
        self.kinds.push(lane::LaneKind::queued(name, kinds));
        self
    }

    pub fn undoes_with(mut self, kind: &str) -> Factory {
        self.undoes_with = Some(kind.to_owned());
        self
    }

    pub fn updates_with(mut self, kind: &str) -> Factory {
        self.updates_with = Some(kind.to_owned());
        self
    }

    pub fn builds_kept_unused(mut self, unused_for: SignedDuration) -> Factory {
        self.builds_kept_unused = Chosen::by_factory(unused_for);
        self
    }

    pub fn job_outputs_whole_for(mut self, since_the_job_ended: SignedDuration) -> Factory {
        self.job_outputs_whole_for = Chosen::by_factory(since_the_job_ended);
        self
    }

    pub fn job_outputs_at_most(mut self, bytes: u64) -> Factory {
        self.job_outputs_at_most = Chosen::by_factory(bytes);
        self
    }

    pub fn pause_below(mut self, percent_left: u32) -> Factory {
        self.pause_below = Chosen::by_factory(percent_left);
        self
    }

    pub fn holds_takes_while_paused(mut self, holds: bool) -> Factory {
        self.holds_takes_while_paused = Chosen::by_factory(holds);
        self
    }

    pub fn takes_wishes(mut self, wishes: crate::Wishes) -> Factory {
        self.takes_wishes = Chosen::by_factory(Some(wishes));
        self
    }

    pub fn news_tier(mut self, kind: tracker::NewsKind, tier: tracker::Tier) -> Factory {
        self.news_tiers.insert(kind, tier);
        self
    }

    pub fn sends_messages_with(
        mut self,
        sender: impl Fn(&tracker::Message) -> Result<(), String> + Send + Sync + 'static,
    ) -> Factory {
        self.sends_messages_with = Some(std::sync::Arc::new(sender));
        self
    }

    pub fn holds_messages_in(
        mut self,
        quiet_hours: impl Fn() -> Option<tracker::QuietHours> + Send + Sync + 'static,
    ) -> Factory {
        self.quiet_hours = Some(std::sync::Arc::new(quiet_hours));
        self
    }

    pub fn reads_replies_with(
        mut self,
        reader: impl Fn(Option<&str>) -> Result<tracker::Replies, String> + Send + Sync + 'static,
    ) -> Factory {
        self.reads_replies_with = Some(std::sync::Arc::new(reader));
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
        self,
        command: clap::Command,
        on_error: u8,
        subcommands: impl IntoIterator<Item = (clap::Command, Handler)>,
    ) -> Factory {
        let command = command
            .subcommand_required(true)
            .arg_required_else_help(true);
        self.with_subcommands(command, on_error, None, subcommands)
    }

    pub fn command_with_subcommands(
        self,
        command: clap::Command,
        on_error: u8,
        with_none: Handler,
        subcommands: impl IntoIterator<Item = (clap::Command, Handler)>,
    ) -> Factory {
        self.with_subcommands(command, on_error, Some(with_none), subcommands)
    }

    fn with_subcommands(
        mut self,
        mut command: clap::Command,
        on_error: u8,
        with_none: Option<Handler>,
        subcommands: impl IntoIterator<Item = (clap::Command, Handler)>,
    ) -> Factory {
        let mut runs = BTreeMap::new();
        for (sub, run) in subcommands {
            runs.insert(sub.get_name().to_owned(), run);
            command = command.subcommand(sub);
        }
        self.commands.push(OwnCommand {
            command,
            run: OwnRun::Subcommands {
                with_none,
                runs,
                on_error,
            },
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

    pub fn backs_up_every(
        mut self,
        interval: SignedDuration,
        into: impl Into<std::path::PathBuf>,
        keep: u32,
    ) -> Factory {
        assert!(
            keep > 0,
            "backs_up_every keeps at least one backup, the one just made: give it how many to keep, such as 7"
        );
        self.scheduled.push(Scheduled {
            name: String::from(crate::backup::BACKUP_FUNCTION),
            interval,
            run: Runs::Backup {
                into: into.into(),
                keep,
            },
        });
        self
    }

    pub fn posts_questions_every(self, interval: SignedDuration) -> Factory {
        self.every(question_comments::NAME, interval, question_comments::post)
    }

    pub fn deletes_landed_remote_branches_every(mut self, interval: SignedDuration) -> Factory {
        self.scheduled.push(Scheduled {
            name: String::from(remote_branches::REMOTE_BRANCHES_FUNCTION),
            interval,
            run: Runs::Own(remote_branches::delete_leftovers),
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

    #[track_caller]
    pub fn stack_lander(mut self, gate: lane::RunCheck, gate_status: &str) -> Factory {
        self.places.landing(&gate);
        self.stack_lander = Some((gate, gate_status.to_owned()));
        self
    }

    #[track_caller]
    pub fn stack_lander_quick_check(mut self, check: lane::RunCheck) -> Factory {
        self.places.landing(&check);
        self.stack_lander_quick_check = Some(check);
        self
    }

    #[track_caller]
    pub fn stack_lander_sorts_by_tests(
        mut self,
        failed: lane::FailureNames,
        run_them: lane::RunCheck,
    ) -> Factory {
        self.places.landing(&run_them);
        self.stack_lander_named_tests = Some(crate::stack_lander::NamedTests {
            failed,
            run: run_them,
        });
        self
    }

    #[track_caller]
    pub fn stack_lander_takes_passes_of(mut self, same_check: lane::RunCheck) -> Factory {
        self.places.landing(&same_check);
        self.stack_lander_same_check.push(same_check);
        self
    }

    pub fn stack_lander_same_check(&self) -> &[lane::RunCheck] {
        &self.stack_lander_same_check
    }

    fn landing_checks(&self) -> impl Iterator<Item = &lane::RunCheck> {
        self.scopes
            .iter()
            .flat_map(lane::Scope::checks)
            .chain(self.stack_lander.iter().map(|(gate, _)| gate))
            .chain(&self.stack_lander_quick_check)
            .chain(&self.stack_lander_same_check)
            .chain(&self.stack_lander_settles_with)
            .chain(&self.stack_lander_checks_reused_with)
            .chain(self.stack_lander_named_tests.iter().map(|tests| &tests.run))
    }

    pub(crate) fn stack_gates(&self) -> Vec<crate::checks::GateOfStacks> {
        let full = self
            .stack_lander
            .iter()
            .map(|(gate, _)| crate::checks::GateOfStacks::of(gate, &self.stack_lander_same_check));
        let quick = self.stack_lander_quick_check.iter();
        full.chain(quick.map(|gate| crate::checks::GateOfStacks::of(gate, &[])))
            .collect()
    }

    pub fn stack_lander_toolchain(mut self, printed_by: &[&str]) -> Factory {
        self.stack_lander_toolchain = printed_by.iter().map(|arg| (*arg).to_owned()).collect();
        self
    }

    pub fn stack_lander_keeps_at_most(mut self, ignored_bytes: u64) -> Factory {
        self.stack_lander_keeps = Chosen::by_factory(ignored_bytes);
        self
    }

    pub fn stack_lander_waits_for_company(mut self, at_most: SignedDuration) -> Factory {
        self.stack_lander_waits_for_company = Chosen::by_factory(Some(at_most));
        self
    }

    pub fn stack_lander_resolves_with(mut self, resolvers: Vec<lane::Resolver>) -> Factory {
        self.stack_lander_resolvers = resolvers;
        self
    }

    #[track_caller]
    pub fn stack_lander_settles_conflicts_with(mut self, command: lane::RunCheck) -> Factory {
        self.places.landing(&command);
        self.stack_lander_settles_with = Some(command);
        self
    }

    #[track_caller]
    pub fn stack_lander_checks_reused_conflicts_with(mut self, check: lane::RunCheck) -> Factory {
        self.places.landing(&check);
        self.stack_lander_checks_reused_with = Some(check);
        self
    }

    pub fn stack_lander_resolvers(&self) -> &[lane::Resolver] {
        &self.stack_lander_resolvers
    }

    pub fn pull_requests(mut self, every: SignedDuration) -> Factory {
        self.pull_requests_every = Some(every);
        self.needs_github_sign_in()
    }

    pub fn checks_merge_method(mut self, method: lane::MergeMethod) -> Factory {
        self.merge_method = Some(method);
        self
    }

    pub fn gh(mut self, gh: lane::Gh) -> Factory {
        self.gh = Chosen::by_factory(lane::Gh {
            factory: gh.factory.or_else(|| Some(self.name.clone())),
            ..gh
        });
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
        self.memory_reserve = Chosen::by_factory(bytes);
        self
    }

    #[track_caller]
    pub fn slot(mut self, name: &str, at_once: u32) -> Factory {
        assert!(
            jobs::is_slot_name(name),
            "slot({name:?}, ..) {}",
            jobs::SLOT_NAME_RULE
        );
        assert!(
            at_once > 0,
            "slot({name:?}, 0) would let no job with this slot start: give how many may run at once, which is 1 or more"
        );
        self.slot_limits.insert(name.to_owned(), at_once);
        self
    }

    pub fn looks_at_jobs_every(mut self, poll: SignedDuration) -> Factory {
        assert!(
            poll >= crate::cli::MIN_ROOM_POLL,
            "{poll:#} is less than {:#}, the least looks_at_jobs_every takes: every look reads each running job from the job runner",
            crate::cli::MIN_ROOM_POLL
        );
        self.poll = Chosen::by_factory(poll);
        self
    }

    pub fn looks_for_work_every(mut self, idle: SignedDuration) -> Factory {
        assert!(
            idle >= crate::cli::MIN_ROOM_POLL,
            "{idle:#} is less than {:#}, the least looks_for_work_every takes: every idle lane and lander reads the store at each look",
            crate::cli::MIN_ROOM_POLL
        );
        self.idle = Chosen::by_factory(idle);
        self
    }

    pub fn session_tools(mut self, served: bool) -> Factory {
        self.session_tools = Chosen::by_factory(served);
        self
    }

    pub fn tool(mut self, tool: SessionTool) -> Factory {
        self.tools.push(tool);
        self
    }

    #[doc = "Serves each script in a folder of the checkout that has a TOML file of the same name beside it, as a tool of that name. `find_word.toml` declares `find_word.sh`:

```toml
description = \"Find the files that hold a word\"
time = \"10s\"
size = \"8K\"
reads = [\"notes/**/*.md\"]

[input.word]
type = \"string\"
description = \"The word to look for\"

[input.depth]
type = \"integer\"
description = \"How many folders deep to look\"
optional = true

[[example]]
input = { word = \"lamp\" }
contains = \"a lamp\"
```

A type is string, integer, number or boolean, and `size`, the most the answer may hold, may be left out. The script runs at the top of the checkout. It gets the inputs as one JSON object on stdin and each as a variable, here `$INPUT_WORD` and `$INPUT_DEPTH`; one left out is unset. Its stdout is the answer, and a non-zero exit refuses the call with the end of its stderr.

`reads` names every file the answer depends on, helper scripts included, and wf then keeps the answer until one of them, the script or its declaration changes, by the rules of `SessionTool::reads`. A session that is open when the declaration changes goes on with the old one, and until its server starts again it runs the script at every call and keeps nothing. Leave it out and nothing is kept, as for a script that reads the network, a database or the clock: wf cannot see those change, and would go on giving the old answer.

A `wf.toml` read through `Factory::reads_wf_toml` can do the same with `tools = \"FOLDER\"`, and declare one tool in place as `[tool.NAME]`, with these keys and `command`. For such a tool, wf finds the scripts whose paths the command spells out, from the top of the checkout or in full, also inside a shell line; `reads` also names any other, such as one behind a pattern or an input. A name used in both is served from neither.

A declaration that cannot be used is named as the server starts, and the other tools are served. The command `try-tools` runs the examples; its `--help` says what one may hold."]
    #[track_caller]
    pub fn script_tools(mut self, folder: impl Into<std::path::PathBuf>) -> Factory {
        self.places
            .script_folders
            .push(std::panic::Location::caller());
        self.script_folders.push(folder.into());
        self
    }

    pub fn explains_failures(mut self, explains: ExplainsFailures) -> Factory {
        self.explains_failures.push(explains);
        self
    }

    pub fn past_answers_search_sessions(
        mut self,
        searches: crate::mcp::SearchesSessions,
    ) -> Factory {
        self.searches_sessions = Some(searches);
        self
    }

    pub fn why_tells_of_lines(mut self, tells: crate::TellsOfLines) -> Factory {
        self.tells_of_lines = Some(tells);
        self
    }

    pub fn ground_rules(mut self, text: &str) -> Factory {
        self.ground_rules.push(text.to_owned());
        self
    }

    #[deprecated(note = "use Factory::operator_job")]
    #[track_caller]
    pub fn owner_job(self, run: lane::Run) -> Factory {
        self.operator_job(run)
    }

    #[track_caller]
    pub fn operator_job(mut self, run: lane::Run) -> Factory {
        self.places
            .jobs
            .insert(run.name.clone(), std::panic::Location::caller());
        self.owner_jobs.push(run);
        self
    }

    #[track_caller]
    pub fn checkout_job(mut self, run: lane::Run) -> Factory {
        self.checkout_jobs.insert(run.name.clone());
        self.operator_job(run)
    }

    pub fn job_variables(mut self, variables: crate::JobVariables) -> Factory {
        self.job_variables.push(variables);
        self
    }

    fn refused_job_variables(&self) -> Result<(), String> {
        for (n, of) in self.job_variables.iter().enumerate() {
            let job = &of.job;
            let is_offered = self.owner_jobs.iter().any(|run| run.name == *job);
            if !is_offered && self.refused_file().is_ok() {
                return Err(format!(
                    "job_variables names the job {job:?}, and no such job is offered: add it with operator_job, or correct the name"
                ));
            }
            if self.job_variables[..n]
                .iter()
                .any(|other| other.job == *job)
            {
                return Err(format!(
                    "job_variables is called twice for the job {job:?}: name all its variables in one call"
                ));
            }
            for (at, name) in of.names().enumerate() {
                if let Some(why) = crate::job_variables::refused_name(name) {
                    return Err(format!(
                        "job_variables names the variable {name:?} for the job {job:?}: {why}"
                    ));
                }
                if of.names().take(at).any(|other| other == name) {
                    return Err(format!(
                        "job_variables names the variable {name} twice for the job {job:?}: say once whether the job needs it or takes it if it is set"
                    ));
                }
                if self.env.iter().any(|(set, _)| set == name)
                    || self.personal.iter().any(|s| &s.variable == name)
                {
                    return Err(format!(
                        "the factory sets {name} with env or personal, and job_variables takes it from the environment for the job {job:?}, so it is unclear which value the job gets: keep one of them"
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn names_factories_within(
        mut self,
        names: fn(&std::path::Path) -> BTreeMap<String, String>,
    ) -> Factory {
        self.names_within = Some(names);
        self
    }

    #[deprecated(note = "use Factory::operator_check")]
    #[track_caller]
    pub fn owner_check(self, check: impl Into<lane::OperatorCheck>) -> Factory {
        self.operator_check(check)
    }

    #[track_caller]
    pub fn operator_check(mut self, check: impl Into<lane::OperatorCheck>) -> Factory {
        let check = check.into();
        let named_at = (check.run.name.clone(), std::panic::Location::caller());
        self.places.checks.push(named_at);
        self.owner_checks.push(check);
        self
    }

    pub fn refuses_commits_left_unchecked(mut self) -> Factory {
        self.refuses_commits_left_unchecked = true;
        self
    }

    #[track_caller]
    pub fn check_by_eye(mut self, check: lane::CheckByEye) -> Factory {
        let named_at = (check.name().to_owned(), std::panic::Location::caller());
        self.places.checks.push(named_at);
        self.checks_by_eye.push(check);
        self
    }

    pub fn left_to_ci(mut self, step: lane::LeftToCi) -> Factory {
        self.left_to_ci.push(step);
        self
    }

    pub fn deciding_files(mut self, files: lane::DecidingFiles) -> Factory {
        self.deciding_files = Some(files);
        self
    }

    pub fn proves_new_tests(mut self) -> Factory {
        self.proves_new_tests = true;
        self
    }

    pub fn test_files(mut self, files: proof::TestFiles) -> Factory {
        self.test_files = Some(files);
        self
    }

    fn refused_checks_by_eye(&self) -> Result<(), String> {
        for (n, check) in self.checks_by_eye.iter().enumerate() {
            let name = check.name();
            let is_a_commands = self.owner_checks.iter().any(|other| other.run.name == name);
            let is_another = self.checks_by_eye[..n]
                .iter()
                .any(|other| other.name() == name);
            if let Some(each) = self.check_whose_packages_take(name) {
                return Err(format!(
                    "the check by eye {name:?} is named as the check {each:?} is on one package, {each}:PACKAGE: rename one"
                ));
            }
            let places = || self.places_that_name_the_check(name).join(" and ");
            if name == lane::ALL_NEEDED {
                return Err(format!(
                    "the check by eye {name:?}, at {}, has the word for all of the checks as its name: rename it",
                    places()
                ));
            }
            if is_a_commands || is_another {
                return Err(format!(
                    "the check by eye {name:?} has the name of another check, at {}: rename one",
                    places()
                ));
            }
        }
        Ok(())
    }

    pub fn offers_reviews(mut self, reviewer: crate::FreshReviewer) -> Factory {
        self.fresh_reviewer = Some(reviewer);
        self
    }

    fn refused_reviewer(&self) -> Result<(), String> {
        let Some(reviewer) = &self.fresh_reviewer else {
            return Ok(());
        };
        if let Some(why) = reviewer.refused() {
            return Err(format!(
                "the reviewer given to offers_reviews is refused: {why}"
            ));
        }
        match self.worker_for(&reviewer.worker) {
            Some(_) => Ok(()),
            None => Err(format!(
                "the reviewer given to offers_reviews names the worker {:?}, which is not registered: add it with named_worker, or leave the name out for the factory's own worker",
                reviewer.worker.name.as_deref().unwrap_or_default()
            )),
        }
    }

    fn check_whose_packages_take(&self, name: &str) -> Option<&str> {
        self.owner_checks
            .iter()
            .find(|check| check.runs_for_each_package() && check.is_asked_for_by(name))
            .map(|check| check.run.name.as_str())
    }

    fn refused_remedies(&self) -> Result<(), String> {
        for check in &self.owner_checks {
            let name = &check.run.name;
            let Some(lane::Remedy::Job(job)) = check.readiness().map(lane::Readiness::remedy)
            else {
                continue;
            };
            if !self.owner_jobs.iter().any(|run| run.name == *job) {
                return Err(format!(
                    "the check {name:?} names the job {job:?} as what to do when it is not ready, and no such job is offered: add it with operator_job, or say what to do with Remedy::words"
                ));
            }
            if self.job_targets.iter().any(|target| target.job == *job) {
                return Err(format!(
                    "the check {name:?} names the job {job:?} as what to do when it is not ready, and that job starts only with a target: name a job without one, or say what to do with Remedy::words"
                ));
            }
        }
        Ok(())
    }

    fn refused_owner_checks(&self) -> Result<(), String> {
        self.refused_remedies()?;
        if self.proves_new_tests
            && self.refused_file().is_ok()
            && self
                .owner_checks
                .iter()
                .all(|check| check.runs_for_each_package() || !check.runs_whole())
        {
            return Err(String::from(
                "the factory sets proves_new_tests and names no check to run the tests with, one for each package or with targets of a wf.toml not counted: add .operator_check(check) with the command that runs them, or drop proves_new_tests",
            ));
        }
        for (n, check) in self.owner_checks.iter().map(|check| &check.run).enumerate() {
            let name = &check.name;
            if name == lane::ALL_NEEDED {
                return Err(format!(
                    "a check for sessions someone opened is named {name:?}, the word that has run_check run every check a change calls for: rename the check"
                ));
            }
            if check.keyed.is_some() {
                return Err(format!(
                    "the check {name:?} sets keyed, and this check runs in the session's checkout, not in a tree of its own: set keyed to None in the check given to operator_check"
                ));
            }
            if check.red_at_base.is_some() {
                return Err(format!(
                    "the check {name:?} sets red_at_base, and a session with no unit has no base to compare with: set red_at_base to None in the check given to operator_check"
                ));
            }
            if self.owner_checks[..n]
                .iter()
                .any(|earlier| earlier.run.name == *name)
            {
                return Err(format!(
                    "two of the checks for sessions someone opened are named {name:?}, at {}: rename one",
                    self.places_that_name_the_check(name).join(" and ")
                ));
            }
            if let Some(each) = self.check_whose_packages_take(name) {
                return Err(format!(
                    "the check {name:?} is named as the check {each:?} is on one package, {each}:PACKAGE: rename one"
                ));
            }
        }
        self.refused_fixes()
    }

    fn refused_fixes(&self) -> Result<(), String> {
        let fixed = || {
            self.owner_checks
                .iter()
                .filter_map(|check| Some((&check.run.name, check.fix()?)))
        };
        for (n, (check, fix)) in fixed().enumerate() {
            let name = &fix.run.name;
            let is_a_job = self.owner_jobs.iter().any(|job| job.name == *name)
                || self.job_targets.iter().any(|target| target.job == *name);
            if is_a_job
                || fixed()
                    .take(n)
                    .any(|(_, earlier)| earlier.run.name == *name)
            {
                return Err(format!(
                    "the fix of the check {check:?} is named {name:?}, as another job or fix that start_job starts: rename one"
                ));
            }
            let has_a_place = [lane::PACKAGE_PLACE, lane::DIRECTORY_PLACE]
                .iter()
                .any(|place| fix.run.command.iter().any(|word| word.contains(place)));
            if has_a_place {
                return Err(format!(
                    "the fix {name:?} of the check {check:?} has a place for a package in its command, and a fix is run once for the whole change: name the files it takes with on_changed_files"
                ));
            }
        }
        Ok(())
    }

    pub fn job_target<Args>(mut self, target: JobTarget<Args>) -> Factory
    where
        Args: Fn(&std::path::Path, &str) -> Result<Vec<String>, String> + Send + Sync + 'static,
    {
        self.job_targets.push(target.into());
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

    pub fn starts_without_a_draft(mut self) -> Factory {
        self.starts_without_a_draft = true;
        self
    }

    pub fn program(mut self, kind: &str, program: Program) -> Factory {
        self.programs_with_lander.remove(kind);
        self.programs.insert(kind, program);
        self
    }

    pub fn program_with_lander(mut self, kind: &str, program: Program) -> Factory {
        self.programs_with_lander.insert(kind.to_owned());
        self.programs.insert(kind, program);
        self
    }

    fn plans(&self) -> impl Iterator<Item = lane::Plan> {
        self.worker
            .plan()
            .into_iter()
            .chain(self.named_workers.values().filter_map(|w| w.plan()))
    }

    fn worker_for(&self, choice: &lane::WorkerChoice) -> Option<&(dyn Worker + Send + Sync)> {
        match &choice.name {
            None => Some(&**self.worker),
            Some(name) => self
                .named_workers
                .get(name)
                .map(|worker| &**worker as &(dyn Worker + Send + Sync)),
        }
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
        self.worker = Chosen::by_factory(std::sync::Arc::new(worker));
        self
    }

    pub fn keeps_the_choice_of_worker(mut self, how_to_choose_one: &str) -> Factory {
        assert!(
            !how_to_choose_one.trim().is_empty(),
            "say how to choose a worker in this factory: settings set --use-worker is refused with these words"
        );
        self.keeps_the_choice_of_worker = Chosen::by_factory(Some(how_to_choose_one.to_owned()));
        self
    }

    pub fn commits_as_operator(mut self, sign_off: bool) -> Factory {
        self.operator_sign_off = Some(sign_off);
        self
    }

    fn commits(&self) -> lane::Commits {
        let Some(sign_off) = self.operator_sign_off else {
            return lane::Commits::Wf;
        };
        let model = self
            .worker
            .asked_model(&lane::WorkerChoice::default())
            .unwrap_or_else(|| self.worker.provider())
            .to_owned();
        lane::Commits::Operator { model, sign_off }
    }

    pub fn remote(mut self, remote: &str, branch: &str) -> Factory {
        self.remote = Chosen::by_factory(remote.to_owned());
        self.branch = Chosen::by_factory(branch.to_owned());
        self
    }

    pub fn code_also_on(mut self, remote: &str) -> Factory {
        assert!(
            !remote.trim().is_empty(),
            "code_also_on(\"\") names no remote: give the one that holds this project's own code beside the one work lands on, such as origin"
        );
        self.code_also_on.insert(remote.to_owned());
        self
    }

    pub fn pushes_to_fork(mut self, remote: &str) -> Factory {
        self.fork = Some(remote.to_owned());
        self
    }

    pub fn max_attempts(mut self, n: u32) -> Factory {
        self.max_attempts = Chosen::by_factory(n);
        self
    }

    pub fn max_sessions(mut self, n: u32) -> Factory {
        self.max_sessions = Chosen::by_factory(Some(n));
        self
    }

    pub fn max_tokens(mut self, tokens: u64, cached_input: lane::CachedInput) -> Factory {
        self.max_tokens = Chosen::by_factory(Some(lane::MaxTokens {
            tokens,
            cached_input,
        }));
        self
    }

    pub fn max_session_time(mut self, most: SignedDuration) -> Factory {
        self.max_session_time = Chosen::by_factory(Some(most));
        self
    }

    pub fn max_refusals(mut self, n: u32) -> Factory {
        self.max_refusals = Chosen::by_factory(n);
        self
    }

    pub fn checks_run_again(mut self, times: u32) -> Factory {
        self.checks_run_again = Chosen::by_factory(times);
        self
    }

    pub fn queue_cap(mut self, n: u32) -> Factory {
        self.queue_cap = Chosen::by_factory(n);
        self
    }

    pub fn lands_in_stacks_of(mut self, most: u32) -> Factory {
        assert!(
            most >= 1,
            "lands_in_stacks_of(0) would land nothing: give the most changes the lander checks together, such as 8, or 1 to check each alone"
        );
        self.lands_in_stacks_of = Chosen::by_factory(most);
        self
    }

    pub fn questions_take_defaults_after(mut self, shortest: SignedDuration) -> Factory {
        self.questions_take_defaults_after = Chosen::by_factory(Some(shortest));
        self
    }

    pub fn lander(mut self, lander: Lander) -> Factory {
        self.lander = Chosen::by_factory(lander);
        self
    }

    #[deprecated(note = "use Factory::operator_lease")]
    pub fn owner_lease(self, ttl: SignedDuration) -> Factory {
        self.operator_lease(ttl)
    }

    pub fn operator_lease(mut self, ttl: SignedDuration) -> Factory {
        self.owner_lease = Chosen::by_factory(ttl);
        self
    }

    pub fn lease(mut self, ttl: SignedDuration) -> Factory {
        self.lease = Chosen::by_factory(ttl);
        self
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

    fn passed_env(&self) -> BTreeMap<String, String> {
        let mut env = crate::job::job_env(&self.env);
        env.extend(self.planned_env.clone());
        env
    }

    fn default_worker(&self) -> crate::on_a_copy::DefaultWorker {
        crate::on_a_copy::DefaultWorker {
            worker: (*self.worker).clone(),
            env: self.passed_env(),
            gets_tools: *self.session_tools,
            uses_session_gh: self.session_token_command.is_some(),
        }
    }

    fn default_branch(&self) -> crate::hand::DefaultBranch {
        crate::hand::DefaultBranch {
            remote: self.remote.clone(),
            name: self.branch.clone(),
            fork: self.fork.clone(),
            commits: self.commits(),
            resolvers: self.stack_lander_resolvers.clone(),
        }
    }

    fn starts_by(&self) -> crate::hand::StartsBy {
        crate::hand::StartsBy {
            prepare: self.prepare,
            without_a_draft: self.starts_without_a_draft,
        }
    }

    fn repo(&self, root: std::path::PathBuf) -> Repo {
        Repo {
            root,
            remote: self.remote.clone(),
            branch: self.branch.clone(),
            fork: self.fork.clone(),
            commits: self.commits(),
        }
    }

    fn settings(&self, holder: &str, submit: Vec<String>) -> Settings {
        Settings {
            expects: self.expects.clone(),
            lease_ttl: *self.lease,
            max_attempts: *self.max_attempts,
            max_sessions: *self.max_sessions,
            max_tokens: *self.max_tokens,
            max_session_time: *self.max_session_time,
            max_refusals: *self.max_refusals,
            checks_run_again: *self.checks_run_again,
            queue_cap: *self.queue_cap,
            lands_in_stacks_of: self.stack_size(),
            stacks_unkeyed_checks: self.lands_in_stacks_of.by() == ChosenBy::Factory,
            memory_reserve: *self.memory_reserve,
            slot_limits: self.slot_limits.clone(),
            poll: *self.poll,
            machine_file: Some(jobs::machine_file()),
            usage_file: lane::usage_file(),
            pause_below: *self.pause_below,
            probes: self.probe_names(),
            builds_kept_unused: *self.builds_kept_unused,
            job_outputs_kept: jobs::OutputsKept {
                whole_for: *self.job_outputs_whole_for,
                at_most: *self.job_outputs_at_most,
            },
            resolvers: self.stack_lander_resolvers.clone(),
            keeps_worker_choice: self.keeps_the_choice_of_worker.is_some(),
            ..Settings::new(holder, submit, os::ThisBuild::Running, self.gh.clone())
        }
    }

    fn exe() -> anyhow::Result<String> {
        Ok(os::executable()?.to_string_lossy().into_owned())
    }
}

#[cfg(test)]
mod last_run_tests;

#[cfg(test)]
mod words_tests;

#[cfg(test)]
mod owner_act_tests;

#[cfg(test)]
mod at_tests;
#[cfg(test)]
mod down_tests;
#[cfg(test)]
mod dry_run_tests;
#[cfg(test)]
mod merging_tests;
#[cfg(test)]
mod restart_tests;

#[cfg(test)]
mod spelling_tests;

#[cfg(test)]
mod unapproved_tests;

#[cfg(test)]
mod why_tests;

#[cfg(test)]
mod remote_branches_tests;
#[cfg(test)]
mod trees_tests;

#[cfg(test)]
mod done_tests;
#[cfg(test)]
mod undo_tests;

#[cfg(test)]
mod session_settings_tests;

#[cfg(test)]
mod settings_tests;

#[cfg(test)]
mod move_back_tests;
#[cfg(test)]
mod way_back_tests;

#[cfg(test)]
mod new_unit_kind_tests;

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::Factory;

    #[test]
    fn a_factory_that_gives_nobody_time_to_answer_is_refused() {
        let gives = |seconds| {
            Factory::new("f")
                .questions_take_defaults_after(SignedDuration::from_secs(seconds))
                .checked_question_defaults()
        };
        assert!(gives(0).unwrap_err().contains("at least a minute"));
        assert_eq!(gives(60), Ok(()));
        assert_eq!(Factory::new("f").checked_question_defaults(), Ok(()));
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
            format!(
                "{:?}",
                Factory::new("f")
                    .queue_cap(0)
                    .main(store::Revision::of_wf(crate::REVISION_IN_TESTS))
            ),
            format!("{:?}", std::process::ExitCode::FAILURE)
        );
        assert_eq!(Factory::new("f").queue_cap(1).checked_queue_cap(), Ok(()));
        assert_eq!(Factory::new("f").checked_queue_cap(), Ok(()));
    }

    #[test]
    fn a_kind_that_undoes_or_updates_needs_a_program_that_works_from_the_units_body() {
        fn nothing(_: &mut lane::Cx<'_>, _: &tracker::Unit) -> Result<lane::Outcome, lane::Stop> {
            Ok(lane::Outcome::finished(String::new()))
        }
        const ISSUES: lane::IssueQueue = lane::IssueQueue {
            repository: |_| Ok(String::from("o/r")),
            label: "ready",
            kind: "issue",
            prerequisites: None,
            holds: None,
        };
        let factory = || {
            Factory::new("f")
                .program("issue", nothing)
                .program("undo", nothing)
                .issue_lane("issues", ISSUES)
        };
        let checked = |factory: Factory| factory.checked_kinds_worked_from_a_body();
        assert_eq!(checked(factory()), Ok(()));
        assert_eq!(checked(factory().undoes_with("undo")), Ok(()));
        assert_eq!(checked(factory().updates_with("undo")), Ok(()));
        for (kind, fix) in [
            (
                "issue",
                "name a kind whose program works from the unit's body",
            ),
            ("udno", "or name one of issue, undo"),
        ] {
            for (setting, set) in [
                ("undoes_with", factory().undoes_with(kind)),
                ("updates_with", factory().updates_with(kind)),
            ] {
                let refused = checked(set).unwrap_err();
                let named = format!("{setting}({kind:?})");
                assert!(
                    refused.contains(&named) && refused.contains(fix),
                    "{refused}"
                );
            }
        }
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

    pub(super) fn shared_only(_: &tracker::Unit) -> String {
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
    fn a_factory_sets_once_how_often_its_checks_run_again_and_may_say_never() {
        let runs_again = |factory: Factory| factory.settings("lane", Vec::new()).checks_run_again;
        assert_eq!(runs_again(Factory::new("f")), 3);
        assert_eq!(runs_again(Factory::new("f").checks_run_again(5)), 5);
        assert_eq!(runs_again(Factory::new("f").checks_run_again(0)), 0);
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
        let command = Factory::new("f").worker.command("Fix it.", &env).unwrap();
        let model = command
            .windows(2)
            .find(|pair| pair[0] == "--model")
            .map(|pair| pair[1].as_str());
        assert_eq!(model, Some("opus"), "{command:?}");
    }

    #[test]
    fn a_check_by_eye_under_a_taken_name_is_refused() {
        let by_eye = |name: &str| {
            let look = lane::WhatToLookAt {
                do_this: String::from("Open the page."),
                should_see: String::from("The title is centred."),
            };
            lane::CheckByEye::new(name, look, ["pages/**"]).unwrap()
        };
        let one = Factory::new("f").check_by_eye(by_eye("look"));
        assert_eq!(one.refused_checks_by_eye(), Ok(()));
        let as_the_word = Factory::new("f").check_by_eye(by_eye(lane::ALL_NEEDED));
        for (taken, places) in [(one.check_by_eye(by_eye("look")), 2), (as_the_word, 1)] {
            let why = taken.refused_checks_by_eye().err().unwrap_or_default();
            assert!(why.contains(": rename "), "{why}");
            assert_eq!(why.matches("factory.rs:").count(), places, "{why}");
        }
    }

    #[test]
    fn a_reviewer_with_no_prompt_no_time_or_an_unknown_worker_is_refused_with_its_fix() {
        let reviewer = crate::FreshReviewer::new("Look for lamps.");
        let refused = |reviewer: crate::FreshReviewer| {
            let factory = Factory::new("f").offers_reviews(reviewer);
            factory.refused_reviewer().err().unwrap_or_default()
        };
        assert_eq!(refused(reviewer.clone()), "");
        for (wrong, fix) in [
            (
                crate::FreshReviewer::new(" "),
                "say what the reviewer looks for",
            ),
            (
                reviewer.clone().time_limit(jiff::SignedDuration::ZERO),
                "give the reviewer time",
            ),
            (
                reviewer.worker(lane::WorkerChoice::named("keen")),
                "add it with named_worker",
            ),
        ] {
            let why = refused(wrong);
            assert!(why.contains(fix), "{why}");
        }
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
            must_run_tests: lane::MustRunTests::OnATarget,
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
                .fold(Factory::new("f"), Factory::operator_check)
                .refused_owner_checks()
        };
        assert_eq!(refused(vec![plain.clone()]), Ok(()));
        let proves = Factory::new("f").proves_new_tests();
        let why = proves.refused_owner_checks().err().unwrap_or_default();
        assert!(why.contains("add .operator_check(check)"), "{why}");
        let proves = proves.operator_check(plain.clone());
        assert_eq!(proves.refused_owner_checks(), Ok(()));
        let named_as_the_word = lane::RunCheck {
            name: String::from(lane::ALL_NEEDED),
            ..plain.clone()
        };
        let why = refused(vec![named_as_the_word]).err().unwrap_or_default();
        assert!(
            why.contains("\"needed\"") && why.contains("rename the check"),
            "{why}"
        );
        for (checks, fix) in [
            (vec![keyed], "set keyed to None"),
            (vec![red_at_base], "set red_at_base to None"),
            (vec![plain.clone(), plain], "rename one"),
        ] {
            let why = refused(checks).err().unwrap_or_default();
            assert!(why.contains("\"gate\"") && why.contains(fix), "{why}");
        }
    }

    #[test]
    fn a_remedy_that_names_no_job_a_session_can_start_by_its_name_is_refused() {
        let run = |name: &str| lane::RunCheck {
            name: name.to_owned(),
            command: vec![name.to_owned()],
            time_limit: jiff::SignedDuration::from_mins(1),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            keyed: None,
            red_at_base: None,
            must_run_tests: lane::MustRunTests::OnATarget,
        };
        let types = lane::OperatorCheck::from(run("types"))
            .only_when_ready(lane::Readiness::told_by(
                ["ready"],
                lane::Remedy::job("install"),
            ))
            .unwrap();
        let factory = Factory::new("f").operator_check(types);
        let why = factory.refused_owner_checks().unwrap_err();
        assert!(
            why.contains("\"types\"")
                && why.contains("\"install\"")
                && why.contains("operator_job"),
            "{why}"
        );
        let offered = factory.operator_job(lane::Run::from(&run("install")));
        assert_eq!(offered.refused_owner_checks(), Ok(()));
        let with_a_target = offered.job_target(crate::JobTarget {
            job: String::from("install"),
            description: String::from("a folder"),
            args: |_, _| Ok(Vec::new()),
        });
        let why = with_a_target.refused_owner_checks().unwrap_err();
        assert!(why.contains("only with a target"), "{why}");
    }

    #[test]
    fn a_fix_whose_name_is_taken_or_that_waits_for_a_package_is_refused_with_its_remedy() {
        let run = |name: &str, command: &str| lane::Run {
            name: name.to_owned(),
            command: vec![command.to_owned()],
            time_limit: jiff::SignedDuration::from_mins(1),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        };
        let fixed = |check: &str, fix: lane::Run| {
            lane::OperatorCheck::from(lane::RunCheck {
                name: check.to_owned(),
                command: vec![check.to_owned()],
                time_limit: jiff::SignedDuration::from_mins(1),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
                keyed: None,
                red_at_base: None,
                must_run_tests: lane::MustRunTests::OnATarget,
            })
            .fixed_by(fix)
        };
        let factory = || Factory::new("f").operator_check(fixed("style", run("format", "fmt")));
        assert_eq!(factory().refused_owner_checks(), Ok(()));
        for (refused, says) in [
            (factory().operator_job(run("format", "fmt")), "rename one"),
            (
                factory().operator_check(fixed("lints", run("format", "lint"))),
                "rename one",
            ),
            (
                Factory::new("f").operator_check(fixed("style", run("format", "{package}"))),
                "on_changed_files",
            ),
        ] {
            let why = refused.refused_owner_checks().err().unwrap_or_default();
            assert!(why.contains("\"format\"") && why.contains(says), "{why}");
        }
    }

    #[test]
    fn the_variables_of_a_job_are_refused_where_it_is_not_offered_or_what_it_gets_is_unclear() {
        use crate::JobVariables;

        let deploy = || JobVariables::of("deploy").needs(["TOKEN"]);
        let offers = || {
            Factory::new("f").operator_job(lane::Run {
                name: String::from("deploy"),
                command: vec![String::from("deploy-it")],
                time_limit: jiff::SignedDuration::from_mins(1),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
            })
        };
        assert_eq!(
            offers().job_variables(deploy()).refused_job_variables(),
            Ok(())
        );
        for (refused, says) in [
            (Factory::new("f").job_variables(deploy()), "no such job"),
            (
                offers().job_variables(deploy()).job_variables(deploy()),
                "called twice",
            ),
            (
                offers().job_variables(deploy().takes(["TOKEN"])),
                "TOKEN twice",
            ),
            (
                offers().job_variables(JobVariables::of("deploy").takes(["A-B"])),
                "name of a variable alone",
            ),
            (
                offers().env("TOKEN", "x").job_variables(deploy()),
                "unclear which value",
            ),
        ] {
            let why = refused.refused_job_variables().unwrap_err();
            assert!(why.contains("\"deploy\"") && why.contains(says), "{why}");
        }
    }

    #[test]
    fn a_check_named_as_one_on_a_package_is_refused_wherever_it_is_declared() {
        let named = |name: &str| lane::RunCheck {
            name: name.to_owned(),
            command: vec![String::from("test-of"), String::from("{package}")],
            time_limit: jiff::SignedDuration::from_mins(1),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            keyed: None,
            red_at_base: None,
            must_run_tests: lane::MustRunTests::OnATarget,
        };
        let each = |name: &str| {
            lane::OperatorCheck::from(named(name))
                .for_each_package(lane::EachPackage::of_cargo())
                .unwrap()
        };
        let plain = |name: &str| lane::OperatorCheck::from(named(name));
        let refused = |checks: [lane::OperatorCheck; 2]| {
            checks
                .into_iter()
                .fold(Factory::new("f"), Factory::operator_check)
                .refused_owner_checks()
        };
        for taken in [
            [each("test"), plain("test:core")],
            [plain("test:core"), each("test")],
            [each("test"), each("test:core")],
        ] {
            let why = refused(taken).err().unwrap_or_default();
            assert!(
                why.contains("\"test:core\"")
                    && why.contains("test:PACKAGE")
                    && why.contains("rename one"),
                "{why}"
            );
        }
        for free in [
            [each("test"), plain("tests")],
            [plain("test"), plain("test:core")],
        ] {
            assert_eq!(refused(free), Ok(()));
        }

        let by_eye = |name: &str| {
            let look = lane::WhatToLookAt {
                do_this: String::from("Open the page."),
                should_see: String::from("The title is centred."),
            };
            let look = lane::CheckByEye::new(name, look, ["pages/**"]).unwrap();
            Factory::new("f")
                .operator_check(each("test"))
                .check_by_eye(look)
                .refused_checks_by_eye()
        };
        let why = by_eye("test:core").err().unwrap_or_default();
        assert!(
            why.contains("test:PACKAGE") && why.contains("rename one"),
            "{why}"
        );
        assert_eq!(by_eye("look"), Ok(()));
    }
}

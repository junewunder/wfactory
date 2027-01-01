mod unprinted;

use jiff::SignedDuration;
use serde::Serialize;

use crate::commands::table;
use crate::factory::ChosenBy;
use crate::output::Render;

pub use unprinted::{Printable, Unprinted, names_a_secret};

pub const PROGRAMS_CHOOSE: &str = "The program of a kind names more in its code as it works a unit: the checks and jobs it runs or gives a session, another model for one step, and whether the work lands through the lander or a pull request. Those are not listed here.";
const WFS_DEFAULT: &str = "wf's default";
const SAME_AS_WFS_DEFAULT: &str = "the same as wf's default";
const NONE: &str = "none";

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Group {
    #[value(help = "The kinds of unit, and which lanes take them")]
    Kinds,
    #[value(
        help = "The factory's own commands, each with what it is for and where its nested commands are listed"
    )]
    Commands,
    #[value(help = "The checks, each with its command and time limit")]
    Checks,
    #[value(
        help = "The jobs a session may start, each with its command and time limit, and the dev servers"
    )]
    Jobs,
    #[value(help = "The tools sessions get, from the factory and from wf")]
    Tools,
    #[value(help = "The scheduled functions and probes, each with its interval")]
    Functions,
    #[value(help = "The workers and their models")]
    Workers,
    #[value(help = "The limits, each with its value and who chose it")]
    Limits,
    #[value(help = "How work lands")]
    Landing,
    #[value(help = "What the factory needs to run, and what else it sets")]
    Setup,
}

#[derive(Debug, Clone, Copy)]
pub struct Time(SignedDuration);

impl From<SignedDuration> for Time {
    fn from(time: SignedDuration) -> Time {
        Time(time)
    }
}

impl std::fmt::Display for Time {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#}", self.0)
    }
}

impl Serialize for Time {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

#[derive(Debug, Serialize)]
pub struct Description {
    pub factory: Printable,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub kinds: Option<Kinds>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commands: Option<Vec<CommandShown>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks: Option<Vec<CheckShown>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jobs: Option<Vec<JobShown>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dev_servers: Option<Vec<DevServerShown>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Tools>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub functions: Option<Functions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workers: Option<Vec<WorkerShown>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<Vec<LimitShown>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub landing: Option<Landing>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup: Option<Setup>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_listed: Option<&'static str>,
}

#[derive(Debug, Serialize)]
pub struct Kinds {
    pub kinds: Vec<KindShown>,
    pub lanes: Vec<LaneShown>,
}

#[derive(Debug, Serialize)]
pub struct KindShown {
    pub kind: Printable,
    pub has_program: bool,
    pub hands_off_to_lander: bool,
    pub lanes: Vec<Printable>,
    pub lanes_that_may_take_it: Vec<Printable>,
    pub expected_to_take: Option<Time>,
    pub undoes_landed_units: bool,
    pub mends_updates: bool,
}

#[derive(Debug, Serialize)]
pub struct LaneShown {
    pub lane: Printable,
    pub takes: Printable,
    pub chosen_by: ChosenBy,
}

#[derive(Debug, Serialize)]
pub struct CommandShown {
    pub command: Printable,
    pub says: Printable,
    pub nested_commands_listed_by: Option<Printable>,
}

#[derive(Debug, Serialize)]
pub struct CheckShown {
    pub check: Printable,
    pub command: Option<Printable>,
    pub time_limit: Option<Time>,
    pub do_this: Option<Printable>,
    pub should_see: Option<Printable>,
    pub run_by: Printable,
    pub covers: Option<Vec<Printable>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub does_not_cover: Vec<Printable>,
    pub for_each_package: bool,
    pub only_when_ready: Option<ReadinessShown>,
    pub pass_holds_by_its_packages_files: bool,
    pub on_a_copy: bool,
    pub target: Option<Printable>,
    pub new_tests_target: Option<Printable>,
    pub fix: Option<FixShown>,
}

#[derive(Debug, Serialize)]
pub struct FixShown {
    pub job: Printable,
    pub command: Printable,
    pub time_limit: Time,
    pub on_changed_files: bool,
}

#[derive(Debug, Serialize)]
pub struct ReadinessShown {
    #[serde(flatten)]
    pub tells: TellsReadyShown,
    pub job: Option<Printable>,
    pub what_to_do: Option<Printable>,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum TellsReadyShown {
    Command {
        command: Printable,
        time_limit: Time,
    },
    InstalledAsLocked {
        lock: Printable,
        installed: Printable,
    },
}

impl ReadinessShown {
    fn human(&self) -> String {
        let remedy = match (&self.job, &self.what_to_do) {
            (Some(job), _) => format!("the job {job}"),
            (None, Some(words)) => words.to_string(),
            (None, None) => String::new(),
        };
        let when = match &self.tells {
            TellsReadyShown::Command {
                command,
                time_limit,
            } => format!("`{command}` succeeds, limit {time_limit}"),
            TellsReadyShown::InstalledAsLocked { lock, installed } => {
                format!("{installed} says that what {lock} asks for is installed")
            }
        };
        format!("; only when {when}, or else: {remedy}")
    }
}

#[derive(Debug, Serialize)]
pub struct JobShown {
    pub job: Printable,
    pub command: Option<Printable>,
    pub time_limit: Option<Time>,
    pub target: Option<Printable>,
    pub belongs_to_the_checkout: bool,
    pub needs_variables: Vec<Printable>,
    pub takes_variables: Vec<Printable>,
}

#[derive(Debug, Serialize)]
pub struct DevServerShown {
    pub server: Printable,
    pub command: Printable,
    pub memory_max: u64,
    pub ready_when: Option<Printable>,
    pub ready_within: Option<Time>,
    pub ports: Vec<AskedPortShown>,
}

#[derive(Debug, Serialize)]
pub struct AskedPortShown {
    pub env: Printable,
    pub first: u16,
    pub last: u16,
}

#[derive(Debug, Serialize)]
pub struct Tools {
    pub served_to_lanes: bool,
    pub served_to_lanes_chosen_by: ChosenBy,
    pub list: Vec<ToolShown>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub left_out_scripts: Vec<Printable>,
}

#[derive(Debug, Serialize)]
pub struct ToolShown {
    pub tool: Printable,
    pub says: Printable,
    pub chosen_by: ChosenBy,
    pub lanes_sessions: bool,
    pub owners_sessions: bool,
}

#[derive(Debug, Serialize)]
pub struct Functions {
    pub functions: Vec<FunctionShown>,
    pub probes: Vec<FunctionShown>,
    pub runs_a_function_when_a_run_ends: bool,
}

#[derive(Debug, Serialize)]
pub struct FunctionShown {
    pub name: Printable,
    pub every: Time,
    pub chosen_by: ChosenBy,
}

#[derive(Debug, Serialize)]
pub struct WorkerShown {
    pub worker: Option<Printable>,
    pub provider: Printable,
    pub model: Option<Printable>,
    pub effort: Option<Printable>,
    pub permission_mode: Option<Printable>,
    pub permission_mode_chosen_by: Option<ChosenBy>,
    pub sets_without_showing: Vec<&'static str>,
    pub chosen_by: ChosenBy,
}

#[derive(Debug, Serialize)]
pub struct LimitShown {
    pub limit: &'static str,
    pub says: &'static str,
    pub value: Amount,
    pub chosen_by: ChosenBy,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum Amount {
    Count(u32),
    Percent(u32),
    Bytes(u64),
    Time(Time),
    Tokens {
        tokens: u64,
        cached_input_counts: bool,
    },
    Whether(bool),
    NoLimit,
}

#[derive(Debug, Serialize)]
pub struct Landing {
    pub remote: Printable,
    pub branch: Printable,
    pub branch_chosen_by: ChosenBy,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub code_also_on: Vec<Printable>,
    pub pushes_to_fork: Option<Printable>,
    pub operator_sign_off: Option<bool>,
    pub lander_chosen_by: ChosenBy,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merge_method: Option<lane::MergeMethod>,
    pub names_each_units_scope: bool,
    pub scopes: Vec<ScopeShown>,
    pub stack_lander: Option<StackLanderShown>,
    pub stack_lander_quick_check: Option<Printable>,
    pub stack_lander_sorts_by_tests: Option<Printable>,
    pub stack_lander_takes_passes_of: Vec<Printable>,
    pub stack_lander_toolchain: Option<Printable>,
    pub stack_lander_resolvers: Vec<ResolverShown>,
    pub stack_lander_settles_conflicts_with: Option<Printable>,
    pub stack_lander_checks_reused_conflicts_with: Option<Printable>,
}

#[derive(Debug, Serialize)]
pub struct ResolverShown {
    pub resolver: Printable,
    pub settles: Vec<Printable>,
}

#[derive(Debug, Serialize)]
pub struct ScopeShown {
    pub scope: Printable,
    pub may_change: Vec<Printable>,
    pub checks: Vec<Printable>,
}

#[derive(Debug, Serialize)]
pub struct StackLanderShown {
    pub gate: Printable,
    pub commit_status: Printable,
}

#[derive(Debug, Serialize)]
pub struct Setup {
    pub built_from: Option<BuiltFrom>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_as: Option<Printable>,
    pub requires: Vec<Printable>,
    pub needs_github_sign_in: bool,
    pub gh: Printable,
    pub gh_chosen_by: Option<ChosenBy>,
    pub reads_github_words_from: Printable,
    pub reads_github_words_from_chosen_by: Option<ChosenBy>,
    pub counts_labels_from: Printable,
    pub counts_labels_from_chosen_by: Option<ChosenBy>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub respect_assignees: bool,
    pub env: Vec<Printable>,
    pub prepares_work_trees: bool,
    pub deciding_files: Option<Vec<Printable>>,
    pub builds_make_again: Option<Vec<Printable>>,
    pub slots: Vec<SlotShown>,
    pub extensions: Vec<ExtensionShown>,
    pub left_to_ci: Vec<LeftToCiShown>,
    pub test_files: Option<Vec<Printable>>,
    pub ground_rules: Vec<Printable>,
    pub hook_handlers: Vec<Printable>,
    pub guards: Vec<Printable>,
    pub start_lines: Vec<Printable>,
    pub explains_failures: bool,
    pub tells_of_named_issues: bool,
    pub searches_sessions: bool,
    pub tells_of_lines: bool,
    pub fetches_the_branch_every: Option<Time>,
    pub refuses_commits_left_unchecked: bool,
    pub starts_without_a_draft: bool,
    pub news_moved: Vec<NewsMoved>,
    pub sends_messages: bool,
    pub holds_messages: bool,
    pub reads_replies: bool,
}

#[derive(Debug, Serialize)]
pub struct SlotShown {
    pub name: Printable,
    pub at_once: u32,
}

#[derive(Debug, Serialize)]
pub struct ExtensionShown {
    pub name: Printable,
    pub wf_lacks: Printable,
}

#[derive(Debug, Serialize)]
pub struct LeftToCiShown {
    pub step: Printable,
    pub because: Printable,
}

#[derive(Debug, Serialize)]
pub struct BuiltFrom {
    pub manifest: Printable,
    pub binary: Printable,
}

#[derive(Debug, Serialize)]
pub struct NewsMoved {
    pub news: tracker::NewsKind,
    pub to: tracker::Tier,
}

pub struct WfTool {
    pub name: &'static str,
    pub says: &'static str,
    pub lanes_sessions: bool,
    pub owners_sessions: bool,
}

pub struct OwnersSession {
    pub takes_units: bool,
    pub has_checks: bool,
    pub has_whole_checks: bool,
    pub has_checks_by_eye: bool,
    pub has_jobs: bool,
    pub has_dev_servers: bool,
    pub reads_github: bool,
    pub proves_new_tests: bool,
    pub offers_reviews: bool,
    pub hands_over: bool,
}

pub fn wf_tools(owners: &OwnersSession) -> Vec<WfTool> {
    crate::mcp::HARNESS_TOOLS
        .iter()
        .filter(|tool| tool.name != lane::DEV_SERVER_TOOL || owners.has_dev_servers)
        .filter(|tool| tool.name != lane::GITHUB_READ_TOOL || owners.reads_github)
        .map(|tool| WfTool {
            name: tool.name,
            says: tool.says,
            lanes_sessions: tool.lanes_sessions,
            owners_sessions: (tool.owners_sessions)(owners),
        })
        .collect()
}

const ENDS_NO_SENTENCE: [&str; 2] = ["e.g.", "i.e."];

pub fn first_sentence(text: &str) -> String {
    let text = text.trim();
    let line = text.lines().next().unwrap_or_default();
    let ends = line.char_indices().find_map(|(at, c)| {
        let after = &line[at + c.len_utf8()..];
        let next = after.trim_start().chars().next();
        let starts_another =
            after.starts_with(char::is_whitespace) && next.is_some_and(|next| !next.is_lowercase());
        let end = at + c.len_utf8();
        let shortens = ENDS_NO_SENTENCE
            .iter()
            .any(|short| line[..end].ends_with(short));
        (matches!(c, '.' | '?' | '!') && starts_another && !shortens).then_some(end)
    });
    line[..ends.unwrap_or(line.len())].to_owned()
}

fn and_default(chosen_by: ChosenBy) -> String {
    match chosen_by {
        ChosenBy::Wf => format!(" ({WFS_DEFAULT})"),
        ChosenBy::Factory => String::new(),
    }
}

fn and_whose(chosen_by: Option<ChosenBy>) -> String {
    match chosen_by {
        Some(chosen_by) => and_default(chosen_by),
        None => format!(" ({SAME_AS_WFS_DEFAULT})"),
    }
}

fn listed<T: AsRef<str>>(names: &[T]) -> String {
    if names.is_empty() {
        return NONE.to_owned();
    }
    names
        .iter()
        .map(AsRef::as_ref)
        .collect::<Vec<_>>()
        .join(", ")
}

fn group(title: &str, rows: &[Vec<String>]) -> String {
    if rows.is_empty() {
        return format!("{title}: {NONE}\n");
    }
    let lines: String = table(rows)
        .lines()
        .map(|line| format!("  {}\n", line.trim_end()))
        .collect();
    format!("{title}:\n{lines}")
}

fn fact(name: &str, says: impl Into<String>) -> Vec<String> {
    vec![name.to_owned(), says.into()]
}

impl Group {
    pub fn leaves_something_to_programs(self) -> bool {
        matches!(
            self,
            Group::Checks | Group::Jobs | Group::Workers | Group::Landing
        )
    }
}

impl KindShown {
    fn row(&self) -> Vec<String> {
        let mut says = match (&self.lanes[..], &self.lanes_that_may_take_it[..]) {
            ([], []) => String::from("no lane takes it"),
            ([], may) => format!("may be taken by lanes: {}", listed(may)),
            (sure, []) => format!("lanes: {}", listed(sure)),
            (sure, may) => format!("lanes: {}; perhaps also {}", listed(sure), listed(may)),
        };
        if let Some(expected) = &self.expected_to_take {
            says.push_str(&format!("; expected to take {expected}"));
        }
        if self.undoes_landed_units {
            says.push_str("; tracker undo adds units of it");
        }
        if self.mends_updates {
            says.push_str("; update --queue adds units of it");
        }
        if self.hands_off_to_lander {
            says.push_str("; hands work to the lander");
        }
        if !self.has_program {
            says.push_str("; the factory has no program for it");
        }
        fact(&self.kind, says)
    }
}

impl Kinds {
    fn human(&self) -> String {
        let kinds: Vec<_> = self.kinds.iter().map(KindShown::row).collect();
        let lanes: Vec<_> = self
            .lanes
            .iter()
            .map(|lane| {
                fact(
                    &lane.lane,
                    format!("{}{}", lane.takes, and_default(lane.chosen_by)),
                )
            })
            .collect();
        group("Kinds of unit", &kinds) + &group("Kinds of lane", &lanes)
    }
}

fn commands_human(commands: &[CommandShown]) -> String {
    let rows: Vec<_> = commands
        .iter()
        .map(|command| {
            let nested = command
                .nested_commands_listed_by
                .as_ref()
                .map(|help| format!("; `{help}` lists its nested commands"));
            fact(
                &command.command,
                format!("{}{}", command.says, nested.unwrap_or_default()),
            )
        })
        .collect();
    group("Commands of the factory", &rows)
}

fn checks_human(checks: &[CheckShown]) -> String {
    let rows: Vec<_> = checks
        .iter()
        .map(|check| {
            let target = check
                .new_tests_target
                .as_ref()
                .map(|target| format!("; new_tests needs a target: {target}"));
            let may_take = check
                .target
                .as_ref()
                .map(|target| format!("; run_check can take a target: {target}"));
            let fix = check.fix.as_ref().map(|fix| {
                let on = match fix.on_changed_files {
                    true => " on the changed files",
                    false => "",
                };
                format!(
                    "; start_job with {} fixes it: {}{on}, limit {}",
                    fix.job, fix.command, fix.time_limit
                )
            });
            let covers = check
                .covers
                .as_ref()
                .map(|paths| format!("; covers {}", listed(paths)));
            let not_covered = match check.does_not_cover.as_slice() {
                [] => String::new(),
                paths => format!("; does not cover {}", listed(paths)),
            };
            let each = match (
                check.for_each_package,
                check.pass_holds_by_its_packages_files,
            ) {
                (true, true) => {
                    "; for each package a change reaches, and a session's pass holds by the package's files"
                }
                (true, false) => "; for each package a change reaches",
                (false, _) => "",
            };
            let on_a_copy = match check.on_a_copy {
                true => "; on a copy of the files",
                false => "",
            };
            let limit = check
                .time_limit
                .as_ref()
                .map(|limit| format!("limit {limit}"));
            let judged_by = match (&check.command, &check.do_this, &check.should_see) {
                (Some(command), _, _) => command.to_string(),
                (None, Some(do_this), Some(should_see)) => {
                    format!("to do: {do_this} To be seen: {should_see}")
                }
                _ => String::new(),
            };
            vec![
                check.check.to_string(),
                limit.unwrap_or_default(),
                check.run_by.to_string(),
                format!(
                    "{}{each}{on_a_copy}{}{}{not_covered}{}{}{}",
                    judged_by,
                    check
                        .only_when_ready
                        .as_ref()
                        .map(ReadinessShown::human)
                        .unwrap_or_default(),
                    covers.unwrap_or_default(),
                    may_take.unwrap_or_default(),
                    target.unwrap_or_default(),
                    fix.unwrap_or_default()
                ),
            ]
        })
        .collect();
    group("Checks", &rows)
}

fn dev_servers_human(servers: &[DevServerShown]) -> String {
    let rows: Vec<_> = servers
        .iter()
        .map(|server| {
            let readiness = match (&server.ready_when, &server.ready_within) {
                (Some(when), Some(limit)) => format!("ready when {when}, within {limit}"),
                _ => String::from("no way to tell when it is ready"),
            };
            let ports: Vec<String> = server
                .ports
                .iter()
                .map(|asked| format!("{} from {} to {}", asked.env, asked.first, asked.last))
                .collect();
            vec![
                server.server.to_string(),
                format!("at most {}", jobs::bytes_in_words(server.memory_max)),
                ports.join(", "),
                readiness,
                server.command.to_string(),
            ]
        })
        .collect();
    group("Dev servers", &rows)
}

fn jobs_human(jobs: &[JobShown]) -> String {
    let rows: Vec<_> = jobs
        .iter()
        .map(|job| {
            let limit = job
                .time_limit
                .as_ref()
                .map(|limit| format!("limit {limit}"));
            let command = job
                .command
                .as_deref()
                .unwrap_or("started only where a program names it");
            let target = job
                .target
                .as_ref()
                .map(|target| format!("; target: {target}"));
            let runs_on = match job.belongs_to_the_checkout {
                true => "; belongs to the checkout, so it runs on after its session ends",
                false => "",
            };
            let variables = |what: &str, names: &[Printable]| match names {
                [] => String::new(),
                names => {
                    let names: Vec<&str> = names.iter().map(|name| &**name).collect();
                    format!("; {what} {}", names.join(", "))
                }
            };
            let needs = variables("needs the variables", &job.needs_variables);
            let takes = variables("takes, if set,", &job.takes_variables);
            vec![
                job.job.to_string(),
                limit.unwrap_or_default(),
                format!(
                    "{command}{}{runs_on}{needs}{takes}",
                    target.unwrap_or_default()
                ),
            ]
        })
        .collect();
    group("Jobs a session someone opened may start", &rows)
}

impl ToolShown {
    fn given_to(&self) -> &'static str {
        match (self.lanes_sessions, self.owners_sessions) {
            (true, true) => "lanes and sessions someone opened",
            (true, false) => "lanes",
            (false, true) => "sessions someone opened",
            (false, false) => "no session",
        }
    }
}

impl Tools {
    fn human(&self) -> String {
        let of = |by: ChosenBy| -> Vec<_> {
            self.list
                .iter()
                .filter(|tool| tool.chosen_by == by)
                .map(|tool| {
                    vec![
                        tool.tool.to_string(),
                        tool.given_to().to_owned(),
                        tool.says.to_string(),
                    ]
                })
                .collect()
        };
        let served = if self.served_to_lanes {
            "Lanes' sessions get tools"
        } else {
            "Lanes' sessions get no tools, so they end by running submit"
        };
        let left_out: String = self
            .left_out_scripts
            .iter()
            .map(|script| format!("  Left out: {script}\n"))
            .collect();
        format!(
            "{}{left_out}{}  {served}{}.\n",
            group("Tools of the factory", &of(ChosenBy::Factory)),
            group(
                "Tools of wf, each where the session has a use for it",
                &of(ChosenBy::Wf)
            ),
            and_default(self.served_to_lanes_chosen_by)
        )
    }
}

impl Functions {
    fn human(&self) -> String {
        let rows = |functions: &[FunctionShown]| -> Vec<_> {
            functions
                .iter()
                .map(|function| {
                    fact(
                        &function.name,
                        format!(
                            "every {}{}",
                            function.every,
                            and_wfs_own(function.chosen_by)
                        ),
                    )
                })
                .collect()
        };
        let mut text = group("Scheduled functions", &rows(&self.functions));
        if !self.probes.is_empty() {
            text.push_str(&group("Probes", &rows(&self.probes)));
        }
        if self.runs_a_function_when_a_run_ends {
            text.push_str("  A function of the factory runs when a run ends.\n");
        }
        text
    }
}

fn and_wfs_own(chosen_by: ChosenBy) -> &'static str {
    match chosen_by {
        ChosenBy::Wf => " (wf's own)",
        ChosenBy::Factory => "",
    }
}

fn workers_human(workers: &[WorkerShown]) -> String {
    let rows: Vec<_> = workers
        .iter()
        .map(|worker| {
            let whose = and_default(worker.chosen_by);
            let model = match &worker.model {
                Some(model) => format!("model {model}{whose}"),
                None => String::from("names no model"),
            };
            let effort = worker
                .effort
                .as_ref()
                .map(|effort| format!(", effort {effort}"));
            let mode = worker.permission_mode.as_ref().map(|mode| {
                format!(
                    ", permission mode {mode}{}",
                    and_whose(worker.permission_mode_chosen_by)
                )
            });
            let unshown = (!worker.sets_without_showing.is_empty()).then(|| {
                format!(
                    ", also sets {} (not printed)",
                    listed(&worker.sets_without_showing)
                )
            });
            vec![
                worker
                    .worker
                    .as_deref()
                    .unwrap_or("unless a step names one")
                    .to_owned(),
                worker.provider.to_string(),
                [Some(model), effort, mode, unshown]
                    .into_iter()
                    .flatten()
                    .collect(),
            ]
        })
        .collect();
    group("Workers", &rows)
}

impl Amount {
    fn human(&self) -> String {
        match self {
            Amount::Count(count) => count.to_string(),
            Amount::Percent(percent) => format!("{percent}%"),
            Amount::Bytes(bytes) => jobs::bytes_in_words(*bytes),
            Amount::Time(time) => time.to_string(),
            Amount::Tokens {
                tokens,
                cached_input_counts: true,
            } => format!("{tokens}, cached input counted"),
            Amount::Tokens {
                tokens,
                cached_input_counts: false,
            } => format!("{tokens}, cached input left out"),
            Amount::Whether(true) => String::from("yes"),
            Amount::Whether(false) => String::from("no"),
            Amount::NoLimit => String::from("no limit"),
        }
    }
}

fn limits_human(limits: &[LimitShown]) -> String {
    let rows: Vec<_> = limits
        .iter()
        .map(|limit| {
            vec![
                limit.limit.to_owned(),
                limit.value.human(),
                match limit.chosen_by {
                    ChosenBy::Wf => WFS_DEFAULT.to_owned(),
                    ChosenBy::Factory => String::from("the factory's"),
                },
                limit.says.to_owned(),
            ]
        })
        .collect();
    group("Limits", &rows)
}

impl Landing {
    fn human(&self) -> String {
        let lander = match self.lander_chosen_by {
            ChosenBy::Wf => format!("one candidate at a time{}", and_default(ChosenBy::Wf)),
            ChosenBy::Factory => String::from("the factory's own"),
        };
        let mut rows = vec![
            fact(
                "branch",
                format!(
                    "{}/{}{}",
                    self.remote,
                    self.branch,
                    and_default(self.branch_chosen_by)
                ),
            ),
            fact("lander", lander),
        ];
        if !self.code_also_on.is_empty() {
            rows.push(fact(
                "the project's code also on",
                listed(&self.code_also_on),
            ));
        }
        if let Some(sign_off) = self.operator_sign_off {
            let trailer = if sign_off { " and Signed-off-by" } else { "" };
            rows.push(fact(
                "commits",
                format!(
                    "as the operator with Wf-Model{trailer}, signed when git sets commit.gpgsign"
                ),
            ));
        }
        if let Some(method) = self.merge_method {
            rows.push(fact(
                "pull request merge method",
                format!("up checks MergeMethod::{method:?} against the branch rules"),
            ));
        }
        if let Some(fork) = &self.pushes_to_fork {
            rows.push(fact(
                "fork",
                format!(
                    "{fork}, where each unit's branch is pushed; its pull request is opened on {} and left for the project to merge",
                    self.remote
                ),
            ));
        }
        if self.names_each_units_scope {
            rows.push(fact(
                "scopes",
                "a function of the factory names each unit's",
            ));
        }
        rows.extend(self.scopes.iter().map(|scope| {
            fact(
                &format!("scope {}", scope.scope),
                format!(
                    "may change {}; checks: {}",
                    listed(&scope.may_change),
                    listed(&scope.checks)
                ),
            )
        }));
        rows.push(fact(
            "stack lander",
            match &self.stack_lander {
                None => NONE.to_owned(),
                Some(stack) => format!(
                    "lands finished pull requests together: gate {}, commit status {}",
                    stack.gate, stack.commit_status
                ),
            },
        ));
        if let Some(check) = &self.stack_lander_quick_check {
            rows.push(fact(
                "quick check",
                format!("the stack lander's gate starts on a stack only once this passes: {check}"),
            ));
        }
        if let Some(check) = &self.stack_lander_sorts_by_tests {
            rows.push(fact(
                "sorts by tests",
                format!(
                    "a stack whose gate names failed tests is sorted by running only those, and the part that passes goes to the gate at once: {check}"
                ),
            ));
        }
        if let Some(command) = &self.stack_lander_settles_conflicts_with {
            rows.push(fact(
                "settles conflicts",
                format!("beside the stack lander's check, for the next stack: {command}"),
            ));
        }
        if let Some(check) = &self.stack_lander_checks_reused_conflicts_with {
            rows.push(fact(
                "reused conflicts",
                format!(
                    "a conflict solved before is solved the same way again if this passes: {check}"
                ),
            ));
        }
        if !self.stack_lander_takes_passes_of.is_empty() {
            rows.push(fact(
                "earlier passes",
                format!(
                    "the stack lander takes a unit's pass on the same files as its gate's: {}",
                    listed(&self.stack_lander_takes_passes_of)
                ),
            ));
        }
        if let Some(command) = &self.stack_lander_toolchain {
            rows.push(fact(
                "toolchain",
                format!(
                    "the stack lander counts only passes that started since the output of this last changed: {command}"
                ),
            ));
        }
        if !self.stack_lander_resolvers.is_empty() {
            rows.push(fact(
                "resolvers",
                format!(
                    "settle conflicts for the stack lander: {}",
                    listed(
                        &self
                            .stack_lander_resolvers
                            .iter()
                            .map(|it| {
                                let settles: Vec<&str> =
                                    it.settles.iter().map(|one| &**one).collect();
                                format!("{} for {}", it.resolver, settles.join(" "))
                            })
                            .collect::<Vec<_>>()
                    )
                ),
            ));
        }
        group("How work lands", &rows)
    }
}

impl Setup {
    fn human(&self) -> String {
        let mut rows = Vec::new();
        if let Some(built) = &self.built_from {
            rows.push(fact(
                "built from",
                format!("{}, binary {}", built.manifest, built.binary),
            ));
        }
        if let Some(program) = &self.installed_as {
            rows.push(fact("installed as", format!("{program}, on the PATH")));
        }
        rows.push(fact("requires", listed(&self.requires)));
        rows.push(fact(
            "GitHub",
            format!(
                "{}; runs {}{}, reads words from {}{}",
                if self.needs_github_sign_in {
                    "needs a sign-in"
                } else {
                    "needs no sign-in"
                },
                self.gh,
                and_whose(self.gh_chosen_by),
                self.reads_github_words_from,
                and_whose(self.reads_github_words_from_chosen_by)
            ),
        ));
        rows.push(fact(
            "labels count",
            format!(
                "when applied by {}{}",
                self.counts_labels_from,
                and_whose(self.counts_labels_from_chosen_by)
            ),
        ));
        if self.respect_assignees {
            rows.push(fact("assigned issues", "only the assignees may take them"));
        }
        let values = if self.env.is_empty() {
            ""
        } else {
            " (values not printed)"
        };
        rows.push(fact(
            "environment",
            format!("{}{values}", listed(&self.env)),
        ));
        if self.prepares_work_trees {
            rows.push(fact(
                "work trees",
                "a function of the factory prepares each one",
            ));
        }
        if let Some(files) = &self.deciding_files {
            rows.push(fact("files that decide checks", listed(files)));
        }
        if let Some(ignored) = &self.builds_make_again {
            rows.push(fact("ignored files a build makes again", listed(ignored)));
        }
        rows.extend(self.slots.iter().map(|slot| {
            fact(
                "slot",
                format!(
                    "{}: {} at once, where the machine sets no number",
                    slot.name, slot.at_once
                ),
            )
        }));
        rows.extend(self.extensions.iter().map(|extension| {
            fact(
                "extends wf",
                format!("{}, since wf lacks {}", extension.name, extension.wf_lacks),
            )
        }));
        rows.extend(self.left_to_ci.iter().map(|left| {
            fact(
                "steps left to CI",
                format!("{}: {}", &*left.step, &*left.because),
            )
        }));
        if let Some(files) = &self.test_files {
            rows.push(fact("test files", listed(files)));
        }
        rows.extend(
            self.ground_rules
                .iter()
                .map(|rule| fact("ground rules", &**rule)),
        );
        if !self.hook_handlers.is_empty() {
            rows.push(fact(
                "hook handlers",
                format!("{}, heard in this order", listed(&self.hook_handlers)),
            ));
        }
        if !self.guards.is_empty() {
            rows.push(fact("guards", listed(&self.guards)));
        }
        if !self.start_lines.is_empty() {
            rows.push(fact(
                "start lines",
                format!(
                    "{}, the lowest rank left out first",
                    listed(&self.start_lines)
                ),
            ));
        }
        if self.explains_failures {
            rows.push(fact(
                "failed runs",
                "the factory may add what it knows of a failure to the answer about a failed check or job",
            ));
        }
        if self.tells_of_named_issues {
            rows.push(fact(
                "named issues",
                "a session whose prompt names an issue is told where its unit stands",
            ));
        }
        if self.searches_sessions {
            rows.push(fact(
                "past answers",
                "past_answers also finds, for a session a person opened, what was answered and refused in such sessions",
            ));
        }
        if self.tells_of_lines {
            rows.push(fact(
                "lines of files",
                "why FILE:LINE tells which session wrote a line and what the person had asked for",
            ));
        }
        if let Some(every) = &self.fetches_the_branch_every {
            rows.push(fact(
                "default branch",
                format!("fetched in the background every {every} while people's sessions are active, and a session is told when it moved"),
            ));
        }
        if self.refuses_commits_left_unchecked {
            rows.push(fact(
                "commits",
                "refused by git's pre-commit hook, once guards install-git-hooks wrote it, while a check the staged files call for has no pass that counts for them",
            ));
        }
        if self.starts_without_a_draft {
            rows.push(fact(
                "work a session starts",
                "gets a branch and no draft pull request",
            ));
        }
        rows.extend(self.news_moved.iter().map(|moved| {
            let tier = match moved.to {
                tracker::Tier::Wake => "wakes",
                tracker::Tier::Summary => "only in the summary",
            };
            fact("news", format!("{}: {tier}", moved.news))
        }));
        if self.sends_messages {
            rows.push(fact(
                "messages",
                "a run's keeper hands each news that wakes to the factory's own sender",
            ));
        }
        if self.holds_messages {
            rows.push(fact(
                "quiet hours",
                "in the hours the factory reads before each send, messages that can wait are held and then go out as one",
            ));
        }
        if self.reads_replies {
            rows.push(fact(
                "replies",
                "a run's keeper that sends messages also reads the replies to them, and a reply that a question's message offers answers that question",
            ));
        }
        group("Setup", &rows)
    }
}

impl Render for Description {
    fn human(&self) -> String {
        let groups = [
            self.kinds.as_ref().map(Kinds::human),
            self.commands.as_deref().map(commands_human),
            self.checks.as_deref().map(checks_human),
            self.jobs.as_deref().map(jobs_human),
            self.dev_servers.as_deref().map(dev_servers_human),
            self.tools.as_ref().map(Tools::human),
            self.functions.as_ref().map(Functions::human),
            self.workers.as_deref().map(workers_human),
            self.limits.as_deref().map(limits_human),
            self.landing.as_ref().map(Landing::human),
            self.setup.as_ref().map(Setup::human),
            self.not_listed.map(|says| format!("{says}\n")),
        ];
        let groups: Vec<String> = groups.into_iter().flatten().collect();
        groups.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::first_sentence;

    #[test]
    fn a_first_sentence_ends_at_its_stop_and_not_at_a_dot_inside_it() {
        for (text, first) in [
            ("Count lines. Then stop.", "Count lines."),
            ("Read `a.txt` in full", "Read `a.txt` in full"),
            (
                "Read a file, e.g. notes. `b` is next.",
                "Read a file, e.g. notes.",
            ),
            (
                "Reads e.g. a lock file. Use it for versions.",
                "Reads e.g. a lock file.",
            ),
            (
                "Reads e.g. `Cargo.lock`. Use it for versions.",
                "Reads e.g. `Cargo.lock`.",
            ),
            ("  Which one? This one.", "Which one?"),
            ("A line\nand another. More.", "A line"),
            ("", ""),
        ] {
            assert_eq!(first_sentence(text), first);
        }
    }
}

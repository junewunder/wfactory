mod add_args;
mod at_command;
mod attach_picture_args;
mod cache_command;
mod dev_command;
mod doctor_args;
mod git_hook_args;
mod global;
mod goal_lane_command;
mod guards_command;
mod hook_args;
mod hosts_command;
mod job_command;
mod log_command;
mod machine_command;
mod mcp_args;
mod news_kinds;
mod parsers;
mod question_command;
mod remove_args;
mod repo_checks_command;
mod report_command;
mod run_args;
mod run_check_args;
mod saw_args;
mod schedule_command;
mod scratch_command;
mod settings_command;
mod setup_args;
mod stand_in;
mod submit_outcome;
#[cfg(test)]
mod tests;
mod tracker_args;
mod tracker_command;
mod trees_command;
mod trust_command;
mod try_checks_command;
mod try_tools_command;
mod update_args;
mod view_args;
mod where_no_state_is;
mod worker_args;
mod write_crate_command;
mod write_launcher_command;

use clap::{Parser, Subcommand};
use tracker::{Acting, OwnerAction};

use self::parsers::{parse_overseer, parse_place};
use crate::on_machine::{MACHINE, SENT_TO};

pub use self::add_args::*;
pub use self::at_command::*;
pub use self::attach_picture_args::*;
pub use self::cache_command::*;
pub use self::dev_command::*;
pub use self::doctor_args::*;
pub use self::git_hook_args::*;
pub use self::global::*;
pub use self::goal_lane_command::*;
pub use self::guards_command::*;
pub use self::hook_args::*;
pub use self::hosts_command::*;
pub use self::job_command::*;
pub use self::log_command::*;
pub use self::machine_command::*;
pub use self::mcp_args::*;
pub use self::parsers::{MIN_ROOM_POLL, parse_report_window};
pub use self::question_command::*;
pub use self::remove_args::*;
pub use self::repo_checks_command::*;
pub use self::report_command::*;
pub use self::run_args::*;
pub use self::run_check_args::*;
pub use self::saw_args::*;
pub use self::schedule_command::*;
pub use self::scratch_command::*;
pub use self::settings_command::*;
pub use self::setup_args::*;
pub use self::stand_in::{FOR_ITS_RUN, STAND_IN, StandInArgs};
pub use self::submit_outcome::*;
pub use self::tracker_args::*;
pub use self::tracker_command::*;
pub use self::trees_command::*;
pub use self::trust_command::*;
pub use self::try_checks_command::*;
pub use self::try_tools_command::*;
pub use self::update_args::*;
pub use self::view_args::*;
pub use self::worker_args::*;
pub use self::write_crate_command::*;
pub use self::write_launcher_command::*;

fn version() -> String {
    format!(
        "wfactory {} {} (store schema {}), change note {}",
        env!("CARGO_PKG_VERSION"),
        store::wfactory_rev(),
        store::SCHEMA_VERSION,
        crate::changes::latest()
    )
}

pub fn schema_in(version_line: &str) -> Option<i64> {
    let (_, after) = version_line.split_once(" (store schema ")?;
    after.split_once(')')?.0.parse().ok()
}

pub fn change_note_in(version_line: &str) -> Option<u32> {
    let (_, number) = version_line.trim_end().rsplit_once(", change note ")?;
    number.parse().ok()
}

pub fn revision_in(version_line: &str) -> Option<&str> {
    let (before, _) = version_line.split_once(" (store schema ")?;
    let revision = before.split_whitespace().next_back()?;
    let full_id =
        matches!(revision.len(), 40 | 64) && revision.bytes().all(|byte| byte.is_ascii_hexdigit());
    full_id.then_some(revision)
}

#[derive(Debug, Parser)]
#[command(
    name = "wf",
    version = version(),
    about = "wfactory 2: a queue of units that agents claim, work and hand back",
    after_help = "In a checkout with a wf.toml at its top, or a private one from setup --private, wf is that repository's harness: it has a factory's commands too, such as mcp, status and run-check, and wf mcp offers the checks, jobs and tools the file names, and wf hook answers with its guards and guides. tools = \"FOLDER\", above every table, serves the scripts of that folder that have a declaration beside them, as Factory::script_tools does. A table such as [tool.find] declares the tool find in place, with the keys of such a declaration and command, a list of words or one text for sh -c. It runs at the top of the checkout, and the inputs reach it as such a script gets them, as JSON on stdin and as variables such as \"$INPUT_WORD\", never in the command. A mistake in one tool leaves out that tool alone.\n\nA guard refuses a shell command before an agent runs it, or warns of it:\n\n[[guard]]\nname = \"no-pkill-by-pattern\"\ncommands = [\"pkill -f\"]\nanswer = \"refuse\"\nreason = \"It ends processes of other people too.\"\ninstead = \"End the job by its id.\"\nstops = [\"cd x && pkill -f node\"]\nlets_through = [\"git log --grep pkill\"]\n\nEach of commands is a program and arguments that must all be there, each whole and in this order, with any others between them: pkill -f does not match pkill -fn. They are compared with what the shell would run, also behind cd or sudo and in sh -c, never with the text, so a file or a message that only mentions the command passes. answer is refuse or warn. instead is a text, { check = \"NAME\" } or { job = \"NAME\" } of the same file. stops and lets_through may be left out: status tries each and names one that is decided otherwise. A mistake in one guard leaves out that guard alone, and status and wf mcp say so. No guard is on that the file does not declare, but with one come wf's own, which keep a session from letting itself through. guides = true, above every table, gives sessions the guides of the repository, which wf guides list --help explains.\n\nwf writes no hook for such a harness. Without one no guard is asked and no guide is given: wf guards list says which to add.\n\nA linked worktree's own file counts there. None of the commands in the repository's file runs or is offered until a person has accepted it with wf trust, which wf trust --help explains; a private file needs no yes. In the table of a check, for and not_for list globs of the changed files that call for the check, and those that never do. A [ready] table, or ready in one check, says how to tell that a check can run here: a quick command, or lock and installed, a lock file and the file its installer writes, compared by content. Its remedy is a job of the file or a command, and while the check cannot run it gives no verdict and names that. ready = false in a check leaves the shared [ready] out. status names each glob that matches no tracked file. The file holds no programs, so commands that work units, such as up and lane, need a factory in a Rust crate: write-crate writes one that keeps the file.\n\nIn a checkout with a wf.sh that wf write-launcher wrote, wf hands over to the version its state needs: the one wf.sh pins, or the newest that has moved the state, if that is newer and reads the format of the wf.toml. It fetches nothing: a version that is not on this machine is named with the command that fetches it. write-launcher and update, which change the pin, are always run by the wf you started, and so is doctor while the version is not on this machine."
)]
pub struct Cli {
    #[command(flatten)]
    pub global: Global,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Parser)]
#[command(version = version())]
pub struct FactoryCli {
    #[command(flatten)]
    pub global: Global,
    #[arg(
        id = SENT_TO,
        long = MACHINE,
        global = true,
        value_name = "NAME",
        num_args = 0..=1,
        default_missing_value = "",
        help = "Run the command on this machine of yours, by the factory's own program there over ssh, with its input, output and exit code as they are; hosts add names one. Without a name, status shows every factory on this machine and remove lists what wf installed on it"
    )]
    pub machine: Option<String>,
    #[command(subcommand)]
    pub command: FactoryCommand,
}

impl Cli {
    pub fn acting(&self) -> anyhow::Result<Acting> {
        if self.command.by_picks_what_is_listed() {
            return Ok(Acting::default());
        }
        self.global.acting(self.command.owner_act())
    }
}

impl FactoryCli {
    pub(crate) fn manages_this_checkouts_harness(compiled_factory: bool) -> bool {
        let Ok(cli) = Self::try_parse() else {
            return false;
        };
        if cli.command.manages_factory() {
            return !compiled_factory;
        }
        matches!(
            cli.command,
            FactoryCommand::Wf(
                Command::Setup(_) | Command::WriteLauncher(_) | Command::WriteCrate(_)
            )
        )
    }

    pub fn acting(&self) -> anyhow::Result<Acting> {
        if let FactoryCommand::Wf(command) = &self.command
            && command.by_picks_what_is_listed()
        {
            return Ok(Acting::default());
        }
        if let FactoryCommand::Grant(GrantArgs {
            note: Some(note), ..
        }) = &self.command
        {
            return Ok(Acting::new(self.global.actor(), note)?);
        }
        if let FactoryCommand::Guards(
            GuardsCommand::Allow(AllowArgs { why, .. })
            | GuardsCommand::Strict(WayArgs { why, .. })
            | GuardsCommand::Watch(WayArgs { why, .. }),
        ) = &self.command
        {
            return Ok(Acting::new(self.global.actor(), why)?);
        }
        self.global.acting(self.command.owner_act())
    }
}

impl FactoryCommand {
    pub(crate) fn manages_factory(&self) -> bool {
        matches!(
            self,
            Self::Update(_)
                | Self::Install
                | Self::Mcp(McpArgs { install: true, .. })
                | Self::Wf(
                    Command::Remove(RemoveAsked { machine: None, .. })
                        | Command::Setup(SetupAsked { private: true, .. })
                )
        )
    }

    pub fn owner_act(&self) -> Option<OwnerAct<'_>> {
        let (action, note) = match self {
            FactoryCommand::Up(args) if args.back => (OwnerAction::MoveBack, &args.note),
            FactoryCommand::Up(args) => (OwnerAction::Up, &args.note),
            FactoryCommand::Resize { note, .. } => (OwnerAction::Resize, note),
            FactoryCommand::Down(args) => (OwnerAction::Down, &args.note),
            FactoryCommand::MergeHere(args) => (OwnerAction::MergeHere, &args.note),
            FactoryCommand::StopMerging(args) => (OwnerAction::StopMerging, &args.note),
            FactoryCommand::Restart(args) => (OwnerAction::Restart, &args.note),
            FactoryCommand::Hold(args) => (OwnerAction::Hold, &args.note),
            FactoryCommand::RepairNote { note, .. } => (OwnerAction::RepairNote, note),
            FactoryCommand::GoOn { note } => (OwnerAction::GoOn, note),
            FactoryCommand::GoalLane(command) => return Some(command.owner_act()),
            FactoryCommand::Settings(command) => return command.owner_act(),
            FactoryCommand::At(args) => return args.owner_act(),
            FactoryCommand::Wf(command) => return command.owner_act(),
            _ => return None,
        };
        Some(OwnerAct { action, note })
    }
}

#[derive(Debug, Subcommand)]
pub enum FactoryCommand {
    #[command(
        about = "Work the queue: resume this lane's own claims, then claim units and run each kind's program",
        after_help = "Run it inside the factory's git checkout. It stops only when killed, or with --once or --until-empty; a lane started again under the same name picks up where the last one was. Prints one line per unit it settles."
    )]
    Lane(LaneArgs),
    #[command(
        about = "Land what the lanes hand off: resume a landing in flight, then take the oldest candidate, rebase it, run its landing checks and push it",
        after_help = "Run it inside the factory's git checkout, beside the lanes. One lander runs per branch, or in a factory with scopes one per branch and scope, and a landing waits its turn on the branch: a unit scope's beside other unit scopes', the shared scope's alone. It stops only when killed, or with --once or --until-empty; started again it picks up the landing it was in. Prints one line per candidate it settles."
    )]
    Lander(LanderArgs),
    #[command(
        about = "Land the pull requests the factory finished, stacked: merge them onto the branch in a tree of its own, gate the stack once, and push the commit the gate passed",
        after_help = "Run one, on one machine: pull requests from every machine's lanes land through it, and a second one started elsewhere can only push what its own gate passed. `up --stack-lander` on that machine has the run keep it: it is started again when it dies, moves to the run's wf build between gates, and ends with the run. To run it without a run, start it inside the factory's git checkout, by hand or as `job start -- <factory> stack-lander`, which outlives the terminal; interrupt it, or `job stop ID`, to stop it. Started again, it reads what is left from GitHub and git. One run by hand moves onto a new wf build only when it is stopped and started again.\n\nIt takes open pull requests from this repository's wf/ branches that are not drafts, whose head the factory's gate status passed and on which no check failed, lowest number first, and those from other branches that `hand-over` gave it at their present head. One that conflicts with the branch or with those under it is left out until a later round. Once one was left out so at two different heads, the others that change the files it conflicted in wait until it lands, is closed or set apart, or an hour has passed. When the factory names a command that settles conflicts, that command settles it meanwhile, as a job beside the gate, and a later round stacks what it settled; with --once none runs. When the gate fails, it tries each half in turn. One that fails alone is gated once more, and if it fails again it gets the gate's output as a comment and a failed wf/stack-lander status, which wakes its unit to fix it. When the commit it was merged onto fails the gate by itself, it is not sent back: only a pull request that mends the branch lands, and the next round gates the branch again, and once more each that has failed only once. When the gate gives no verdict on several, such as when it is killed for memory, they stay together and are gated again after --idle; if that gives none either, the branch is gated by itself. If the branch gets a verdict, then or earlier in the same round, they are tried in halves. If it gets none, the gate cannot run on this machine: each try waits longer than the last, up to an hour, and status shows a fault. One that gets no verdict alone while the branch does is set apart so the rest land. When the branch moved while the gate ran, it pushes nothing and starts over. The gate is a job, admitted by the memory and slots its check names. Prints what a round did when it differs from the last."
    )]
    StackLander(StackLanderArgs),
    #[command(
        about = "Hand an open pull request that no unit made to the stack lander, instead of merging it",
        after_help = "The stack lander merges it with the others that wait, checks them together and lands them, so the pull request needs no full check first. A merge by hand moves the branch and throws away the check the stack lander is running.\n\nIt is handed over at the head it has now, as a wf/handed-over commit status, so any machine's stack lander sees it. A new push does not land until it is handed over again. One that conflicts with the branch, or fails the check, does not land: it gets a comment with the reason and a failed wf/stack-lander status, and no unit is started for it.\n\nRefused are a draft, a closed or landed pull request, one from a fork, one that merges into another branch, one from a unit's wf/ branch, one opened by an account that may not write to the repository, and one whose head failed a check or has a review that asks for changes. It says so when no stack lander runs on any machine: the pull request then waits until one starts."
    )]
    HandOver {
        #[arg(value_name = "NUMBER", value_parser = clap::value_parser!(u64).range(1..), help = "The pull request's number")]
        pull_request: u64,
    },
    #[command(
        about = "Tell the session that repairs a unit's pull request what you know and its failed check does not say, or send a finished one back with a reason",
        after_help = "For the change it clashed with, the line to write, or that this is the third time and the design is at fault. The text is a public comment on the pull request, which the lane that holds the unit reads from GitHub, so it works from any machine and names no machine or folder of yours. Your home folder is written as ~.\n\nThe next repair session gets it beside what the check printed, whether you say it before or after the stack lander sends the pull request back, and once only. A repair that has begun does not see it; the one after does. With a note waiting, that repair always starts a session, also when merging the branch in would have been enough. The note does not change which tests run again.\n\nWithout --send-back a note on a pull request that nothing has failed waits until something does. With it, the head gets a failed wf/stack-lander status that links to the note, and the unit resumes. A head that failed already, conflicts or has changes asked for is not failed again.\n\nIt says at how many earlier heads the stack lander or a note sent the pull request back. Refused are an empty text, a pull request that is not open, and one from a branch that is no unit's."
    )]
    RepairNote {
        #[arg(value_name = "NUMBER", value_parser = clap::value_parser!(u64).range(1..), help = "The pull request's number")]
        pull_request: u64,
        #[arg(help = "What the repair session is to know, fit for the public to read")]
        text: String,
        #[arg(
            long,
            help = "Also send the pull request back now, when nothing has failed on its head"
        )]
        send_back: bool,
        #[arg(
            long,
            alias = "why",
            default_value = "",
            help = "Why you say it, for the log alone"
        )]
        note: String,
    },
    #[command(
        about = "Serve a session's tools over MCP on stdin and stdout: a lane's session gets its unit's, a session someone opened gets the factory's ground rules, the tools that need no unit, and take, which claims a unit for the session and runs its program there",
        after_help = "Not run by hand, except with --install. A lane's session starts it from its --mcp-config with WF_UNIT, WF_ATTEMPT, WF_EFFECT and WF_STATE_DIR set, and gets that one unit's submit, checks, inputs and jobs. Started with none of the first three set, it serves a session someone opened in the repo: wf's ground rules and the factory's in its instructions, past_answers, the factory's jobs and its tools that need no unit. Started with only some, it refuses.\n\nWith --install it serves nothing: it adds the server to the .mcp.json at the top of the checkout it runs in, under the name wf, so the tools are named mcp__wf__<tool> as in a lane's session. It also writes the launcher that entry starts, mcp.sh beside the factory's manifest. The launcher starts a build that is there and can open the state: this checkout's release build unless it holds a stranger's branch, else the main checkout's, else a run's copy. When that build's code differs from the checkout's, the server's instructions say so. Neither file names a path of this machine. It writes nothing and fails when what the server tells a session is longer than the 4096 characters an agent app shows, and says how many to take out of the factory's ground rules. It changes only the wf entry, keeps the other servers and the order of keys, and writes the file back indented by two spaces; if both files are already what it would write, it changes nothing and says so. Commit both. Claude Code and T3 Code start the server when a session starts in the repo. With no build at all, as in a fresh clone, the launcher answers the session itself while one is built, however many sessions wait for it: it says so, offers no tools, and hands the connection to the real server when the build is done. The client then hears that the tool list changed, and the first tool answer carries the instructions. When the build fails, it says why and offers one tool, build_harness, which builds again. With no build and no cargo on the PATH, it writes nothing, offers no tools and says what is missing and the command that installs a Rust toolchain; the next session started with cargo or a build gets the server. The build goes on when the client closes, and its output is in wf-build/log in the checkout's git directory. A session started before the file changed does not see the change. status says, and a lane says when it starts, when the entry or the launcher is missing or another one.\n\nWhere the checkout has a .codex folder that holds more than wf's hooks, or with --app codex, it also adds the server to .codex/config.toml, which Codex reads in place of .mcp.json. Commit it too. Codex asks each person once whether to trust the project, and reads the file only after a yes. The entry starts the same launcher. Its env_vars name the variables wf, git, gh, cargo and Codex read, since Codex passes a server only six others: add those your factory's own checks and tools read, and a later install keeps them. Its tool_timeout_sec is longer than the longest wait a tool accepts. Every other byte of the file stays, so do the entry's other keys, such as enabled, and a server named wf that wf did not write is left. The person's own Codex settings, in CODEX_HOME or ~/.codex, are never changed. status and a starting lane say when this entry is missing or another one.\n\nThree more apps read the server from a file of their own: Cursor from .cursor/mcp.json, OpenCode from opencode.jsonc or opencode.json, Gemini CLI from .gemini/settings.json. The entry goes into each whose files the checkout has: .cursor, .cursorrules or .cursorignore; opencode.json, opencode.jsonc or .opencode; .gemini, GEMINI.md or .geminiignore. --app cursor, --app opencode and --app gemini write it anyway. In OpenCode's file the entry goes directly under mcp, where OpenCode 1 and 2 both read it; only in a file that already has mcp.servers does it go there, which OpenCode 1 reads from 1.19 on. Commit these files too. Comments, other servers and what a person added to the entry stay, except a comment inside a list of hooks that wf adds its own to, and a server named wf that wf did not write is left. The entries for OpenCode and Gemini CLI let a call run longer than the longest wait a tool accepts; Cursor has no setting for that, and the answer says what it may cut. Gemini CLI keeps variables whose name looks like a secret's from a server unless its env names them: add those your factory's own checks and tools read, and a later install keeps them. The answer says for each app whether anyone has run its entry in a real session, and for each app it wrote for what the app asks a person before the harness works, and where to answer again after a no. The person's own settings, such as ~/.cursor, ~/.gemini and ~/.config/opencode, are never changed. status does not look at these three files.\n\nIt also puts wf's hooks for Claude Code into .claude/settings.json at the same top, and their launcher, hook.sh, beside mcp.sh, and keeps every other setting and hook. Commit these too. In every session started at the top of a checkout, a lane's included, the hooks give the handlers the factory registered with Factory::on_hook the session's start, each prompt, each tool call before and after it, each stop, and the session's end. The guards of Factory::guard are asked about each tool call before it runs. At the session's start they also tell the session the lines the factory switched on with Factory::start_line. With Factory::tells_of_named_issues, a prompt that names an issue is answered with where its unit stands, except in Cursor and Copilot CLI, which take no text for the session at a prompt. With Factory::fetches_the_branch_every, a session's hooks have the default branch fetched in the background, and an answer to a tool call says when it moved. With Factory::tells_the_person_what_was_checked, a stop after which files differ from the person's last message shows that person, and not the session, one line on what was checked; the answer to --install then says in which apps it shows. With Factory::tells_the_person_when_tools_are_missing, a prompt in a Claude Code session this server never reached, or reaches no more, shows the person one line with the likely reason and what to do, and gives the session the factory's ground rules without what they say of tools. With Factory::tells_a_session_what_it_still_holds, a session whose conversation was compacted or that was resumed is told the unit it holds, its running jobs and the jobs that ended unheard. With Factory::tells_a_session_when_its_job_ended, the answer to a session's next tool call says once that a job it started has ended, and how. Whatever the factory registered, they also keep the record of a session someone opened: its app and id there, its thread, its checkout, when it started, was last seen and ended, and whether hooks, the server or both reached it. The hook launcher builds nothing and passes over a build that cannot open the state while another can: with no build that has the hook command, the session goes on as if no hook were set. Claude Code does not read the file in a session started in a folder below the top.\n\nThe same hooks for Codex go into .codex/hooks.json, answered by the same hook.sh, so the same handlers, guards and lines reach a session of either app. Codex runs them only after a person has trusted the project, which it asks about when it starts there, and then each hook, with /hooks in that session. It asks again whenever a hook's definition changes, so the definition names no version, no handler and no path of this machine. A lane's Codex session reads neither file: it starts with hooks off, unless the factory builds its worker with Codex::runs_the_factorys_hooks.\n\nCopilot CLI runs the hooks of .claude/settings.json by itself, so it gets no file of its own. Cursor and Gemini CLI get the same hooks where they get the server: Cursor in .cursor/hooks.json, Gemini CLI in its .gemini/settings.json. All three are written from the apps' documentation and tried in no real session yet. OpenCode has plugins in place of command hooks and gets none."
    )]
    Mcp(McpArgs),
    #[command(
        about = "Put the factory's command on the PATH: a shim at ~/.local/bin/<factory> that builds and runs the factory from the checkout you run it in",
        after_help = "The shim runs cargo run --release on the factory's manifest at the top of the git checkout you stand in, main or any worktree, so it runs that checkout's factory and is never stale; the first run in a checkout builds it. While a run is open whose state the checkout's build could not open, as after a change with another store version is pulled, the commands that read the state or act on the run, such as status, news, down, hold and tracker, run from the run's own build at once, with no build first and one line on stderr that says so; up still runs from the checkout. While a build takes longer than two seconds, the shim says so in one line on stderr. When the checkout does not compile, down and the commands that only read what is recorded, such as status, news, job list and log, run from the newest build that can open the state, of this checkout, the main checkout or a run's copy, after one line on stderr that names the build and its commit; every other command, the factory's own among them, fails with the compiler's errors. On a branch that git remembers as a stranger's, as gh pr checkout leaves one, on a detached commit no branch of the project holds, and where git cannot tell, it neither builds nor starts what lies there: it runs the main checkout's build if that checkout is on the project's own code, else a run's copy, else it stops, says whose code it is and names the one command that runs it on purpose. With --running as its first word it builds nothing and starts the newest copy that a run of the main checkout keeps, for whoever looks after a run. Outside a checkout of the factory's repo it fails and says so. install refuses to replace a file at that path that is not this factory's shim, and says when ~/.local/bin is not on the PATH. The factory says how it is built with .built_from(manifest, binary); its name is the command's. Run up from the main checkout: the lanes work the main checkout and keep the wf build up ran from. The shim tells the factory which checkout it built from in WF_BUILT_FROM, so up refuses a worktree's build wherever cargo puts it. Run install again to give an older shim all this."
    )]
    Install,
    #[command(
        about = "Say what the factory offers: its kinds of unit, own commands, checks, jobs, tools, scheduled functions, workers and limits, how work lands and what it needs",
        after_help = "Read from the factory's own code, so it needs no state and makes none. A value the factory leaves alone is called wf's default. A part of a setting the factory gave whole, such as .gh(..), that equals wf's is called the same as wf's default, for who chose it cannot be told; --json gives null. Environment variables are named without their values: where the text holds one's value, it shows $NAME. That covers variables the factory sets with .env and those wf passes on, such as HOME, and of the shell's other variables those whose name looks like a secret's, such as SMTP_PASS or API_CREDENTIALS. Some values are still printed: another variable the factory reads without .env; a value of one character or a plain switch such as true or off; a value under 8 characters where it is only part of a word or a flag's name, or stands in a name or description, unless the variable's name looks like a secret's; and numbers, times and which news is moved, whatever they came from. A file that looks like it holds secrets, by the words in its path, is named without its path, and a pattern that ends in wildcards by the last folder it names. In a name or description, words of letters alone with a slash between them, such as keys/values, are taken for a path only under a folder named secrets or credentials. With --json it prints one object with every group, or the one asked for."
    )]
    Describe {
        #[arg(value_enum, value_name = "GROUP", help = "Show this group alone")]
        group: Option<crate::describe::Group>,
    },
    #[command(
        about = "Run the examples that script tools carry in their declarations, and say of each whether its answer still holds what it should",
        after_help = "The tools are those of the folders given to Factory::script_tools and those of a wf.toml the harness reads, in the checkout you stand in. An example is a table [[example]] in a tool's TOML file, or in wf.toml an example under the tool, as in [[tool.find.example]]:\n\n[[example]]\ninput = { word = \"lamp\" }\ncontains = \"a lamp\"\nfolder = \"lookups/fixtures/notes\"\n\n`contains` is a part of the answer. With refused = true the call must be refused instead, by the declaration or by a script that exits non-zero, and `contains` is then a part of the refusal: write it, or a script that breaks in another way passes too. A script that does not start, reaches its time limit or is ended by a signal fails every example.\n\nEach example is called as a session's call is, with the same check of the input and the same limits on time and size. All start at once, so one that hangs delays no other, and each prints its line as it ends.\n\n`folder`, relative to the top of the checkout, holds files to run on in place of the checkout. The script runs at the top of a copy of it outside the checkout, a git repository of its own with every file added. Of the checkout, the copy holds only the script, at its usual path, which for a tool of wf.toml is the first file its command names, unless the folder has its own: put whatever else it reads or calls into the folder. A variable that names a path in the checkout, also through a link, is unset, and PATH loses its folders in the checkout and keeps the rest. A path to the checkout written out in the script itself is not caught, nor is a link into the checkout that lies in a folder outside it.\n\nExits 0 when every example passed, and 1 when one failed or a declaration cannot be used. A tool without an example is named, and fails the command only with --require-examples. Ctrl-C, SIGTERM or SIGHUP ends the scripts and exits 128 plus the signal.\n\nA script tool breaks without a sound when a file it reads moves. So make a RunCheck of cargo run --quiet --manifest-path harness/Cargo.toml -- try-tools --require-examples, with the path of your factory's own crate. Put it as a Check::Run in the gate of each program that can change a script or what one reads, so that it runs before the change lands, and give it to Factory::operator_check for a session someone opened.\n\nWith --json it prints one object at the end: passed, examples (each with tool, example, input, passed and why), without_example, left_out and interrupted_by."
    )]
    TryTools(TryToolsArgs),
    #[command(
        subcommand,
        about = "The factory's scheduled functions: list them with when each last ran, or run one now"
    )]
    Schedule(ScheduleCommand),
    #[command(
        about = "Start a run, or move it onto the installed wf build: lanes and a lander kept running by a service of their own until a stop time",
        after_help = "To use a separate GitHub sign-in, put a table [FACTORY] named for this factory in ~/.config/wf/github.toml (or $XDG_CONFIG_HOME/wf/github.toml). Set factory = [\"get-token\", \"write\"] for wf and session = [\"get-token\", \"read\"] for gh on the PATH of sessions wf starts. Each is optional. Give a program and its arguments. It must print one token on stdout. Only gh receives it, as GH_TOKEN and GH_ENTERPRISE_TOKEN. Use a token suitable for the GitHub hosts you call. A refusal asks for a fresh token once. With factory set, up names the GitHub account wf writes as. Git pushes and sessions you open yourself keep their usual sign-in.\n\nOpens the run and starts the factory's keeper, a user service that starts lane-1 to lane-N and the lander, starts again any that die, and comes back after a reboot. The keeper, lanes and landers start from a copy of this factory in the state directory. A helper program of its own is not copied: give it a path that stays. Rebuilding in the checkout leaves the run on its wf build until you run up again. A lane or lander that dies twice within ten minutes of starting is left down, and the keeper tries it again after ten minutes, then after twice as long each time up to two hours, until the stop time; status says why it is down and when the next try is. One whose file could not be read stays down until up. Lanes stop claiming at the stop time, and claim no unit they are not expected to finish by it. Sessions still running then get the grace period, after which the keeper stops them: their work is kept on the unit's branch and the attempt does not count. While a unit waits, a lane stays up through the grace period and works it if its wait ends. On a run already open, up changes its lanes, stop time, labels or grace in place, keeps what it is not given, and brings back lanes left down. Once the open run's stop time has passed, as after down, up takes it back: the stop time goes and the grace is 20m again, unless --until or --grace says otherwise. Run from a newly installed wf build, up moves the fleet onto it: the keeper starts again on that wf build, and stops and starts each lane and the lander from it; sessions keep running, and the lane that comes back picks its sessions up. A stack lander the run keeps is not stopped for a move: it ends itself once the gate it runs is through and what passed is pushed, and is then started from the new wf build. It waits for one started by hand on this machine to end. From the run's own wf build, with nothing changed in what the factory passes to its lanes, it restarts nothing. The settings of a run are the environment variables the factory passes to its lanes, kept in the keeper's service. On an open run, up refuses when one would change or go, unless --change-setting names it; --keep-settings takes them from the run instead of this shell, so that up from any shell changes only what it is told to; a changed PATH needs no such word. After either change the keeper starts again and starts each lane and lander again with it, as for a move. Run it inside the factory's git checkout."
    )]
    Up(UpArgs),
    #[command(
        about = "Change only the number of lanes in a running factory. Removed lanes finish their work. Supply the run id and current count from status"
    )]
    Resize {
        #[arg(help = "The id of the open run, as status shows it")]
        run: i64,
        #[arg(
            help = "How many lanes the run has now, as status shows it: refused if that has changed"
        )]
        from: u32,
        #[arg(help = "How many lanes it is to have, at least 1")]
        to: u32,
        #[arg(
            long,
            alias = "why",
            default_value = "",
            help = "Why the number of lanes changes"
        )]
        note: String,
    },
    #[command(
        subcommand,
        about = "Give the open run a lane for one goal, change that goal, record how near it is, or end the lane",
        after_help = "For the one thing that holds a whole run back, such as slow tests. The lane takes only units with its label, beside the lanes `up` and `resize` count, on the run's own program, PATH and settings. The run's keeper starts it, starts it again when it dies, moves it with the run to another wf build, and it ends with the run. Other lanes may still take units with that label.\n\nA first goal is a guess: whoever works for it may find a better one by measuring, and replaces it here with the reason. Every goal, reading, name and reason is kept: log --sql \"SELECT at, event, actor, note, detail FROM state.transition WHERE machine = 'goal_lane'\".\n\nNo grant is needed to use it under --by. `status` shows each such lane apart from the others, with its goal, its first and latest reading and who started it."
    )]
    GoalLane(GoalLaneCommand),
    #[command(
        subcommand,
        about = "Show personal settings or set the model and effort for the open run, a kind of unit or one unit",
        after_help = "The narrowest setting counts: the unit's, then its kind's, then the run's, then what the program and the worker name. Model and effort are looked up apart, and at one place a setting for the session's worker comes before one for every worker.\n\nEach session and review reads them as it starts, also one that waited for room or for the plan's usage. One that runs keeps what it started with, and so does a lane that picks it up again. A session you work yourself after take is not changed.\n\nPermission modes are the program's alone. No grant is needed under --by. The log keeps every change as owner.acted, and report decisions lists it."
    )]
    Settings(SettingsCommand),
    #[command(
        about = "Plan a command of this factory for a set time, and wf runs it then with nobody there: at 02:00 -- up --lanes 4",
        override_usage = "at [OPTIONS] <TIME> -- <COMMAND>...\n       at list\n       at cancel [OPTIONS] <ID>\n       at dismiss [OPTIONS] <ID>",
        after_help = "It takes the commands that change the run or its units and record who used them and why, such as up, down, resize, goal-lane and tracker park. A timer of your systemd user manager runs it, which outlives this shell and a reboot, and your logout when lingering is on (loginctl enable-linger).\n\nAt its time it runs the factory's command as it is installed then, in the main checkout, with PATH, HOME and the variables the factory passes to its lanes as this shell has them now. It runs under the name given to --by, and a grant that name needs must be there both now and when it runs. A time in the command itself, such as --until 8h, counts from when it runs.\n\nA command that would be refused now for a reason that does not pass by itself, such as a setting of the open run it would change, a grant not given or a kind of lane there is none of, is refused at once with the same message, and nothing is planned. What may change until then, such as whether a run is open, does not refuse it: the answer says what was assumed, in assumed with --json.\n\nIt runs once: one that fails is not tried again, and at list names the file with its output. One that failed or was missed stands in status under what waits on the operator, and wakes news --wait, until the same command is planned again, whatever its --note, or at dismiss takes it off. When the machine was asleep or off at its time, it runs as soon as it can if it is less than an hour late, and is missed otherwise. Repeat a command by planning it again."
    )]
    At(AtArgs),
    #[command(
        about = "Operator: let whoever acts for you with --by do, in one run, what is otherwise yours alone, or list the grants",
        after_help = "Without a grant, --by with any name but `operator` may not drop a unit (drop), move the open run's stop time later or clear it (later-stop), or change its --only, --mine or --kind, change or drop its --hours or add lanes past the ones its --kind named (wider-run). A grant holds until its run ends, and the next run starts with none. The owner.acted event of a command that used one names it. Refused under --by."
    )]
    Grant(GrantArgs),
    #[command(
        about = "Stop the run: lanes stop claiming now, and sessions still running and units still waiting get the grace period",
        after_help = "Sets the run's stop time to now, or leaves one that has passed. Sessions still running when the grace period ends, or at once with --now, are stopped, their work kept on the unit's branch and their attempt not counted. It lists each unit in flight and what becomes of it: a session with how long it has run and when it is stopped, a landing that goes on or is left for the next run, a unit left waiting. --dry-run prints that list and changes nothing.\n\n--grace needs none of the run's other settings. On a run already ending, down --grace gives a longer or shorter one, still counted from when lanes stopped claiming; a session already told to stop is not saved by it. The keeper closes the run once no lane or lander is left, and news then says what the run left.\n\n--once-landed ends the run without that grace: it returns at once, and the keeper ends the run when no unit is worked, lands or waits on anything that ends without you. It lists what the run waits for, as status does until then, and what it leaves waiting. --latest sets the last moment, after which the grace period starts. A plain down after it stops the run as always."
    )]
    Down(DownArgs),
    #[command(
        about = "Start lanes or landers of the open run again, and say whether each came back",
        after_help = "For a lane that hangs, or that should read again what it reads only at its start. The run's keeper ends the process and starts a new one, so it does not count as a death. Sessions and checks go on meanwhile, and the new process picks up its unit at the same attempt. One the keeper left down is started too, and its count of quick deaths begins again.\n\nIt waits until each new process has run its first look, for at most a minute. It exits 1 when one ended before that, with how it ended and the last lines it printed, or did not get there in time, with what it waits for. The restart then still stands, and status shows what became of it.\n\nA stack lander finishes the gate it runs first, which can take longer than that minute.\n\nA name the keeper would not start again is refused with those it would, and nothing is restarted. That is a lane or lander the run does not have, and, once the run is past its stop time, one with nothing left to finish. So is a run on another wf build, with the path of the copy to run instead. With --json it prints one object: run, and members, each with name, came_back, job, null unless it came back, and why, null when it did."
    )]
    Restart(RestartArgs),
    #[command(
        about = "Have the open run's lanes claim nothing new, until go-on or for a length, while everything started goes on",
        after_help = "Sessions, waiting units, lanes and landers keep running, and what is started finishes and lands. A unit back in the queue that a lane had started, as after a refused landing, is claimed again. One never started stays queued, also when a unit in flight waits for it.\n\nThe hold ends with the run, and stays when up moves the run to another wf build or that up ends a hold of its own. Given again, hold replaces the length and the reason. status names it, with who set it and why. A lane of a wf build from before this command does not see it."
    )]
    Hold(HoldArgs),
    #[command(
        about = "End the hold that hold set, so that lanes claim again within seconds",
        after_help = "Refused when no such hold stands. An up that waits with --hold-claims still keeps lanes from claiming until it moves the run, gives up or ends."
    )]
    GoOn {
        #[arg(
            long,
            alias = "why",
            default_value = "",
            help = "Why lanes claim again"
        )]
        note: String,
    },
    #[command(
        about = "Have this machine land the finished pull requests of all from now on, in place of the machine that does it now",
        after_help = "Run it on the machine that shall merge, or send it there with --machine. NAME is the one that merges now, as hosts list shows it on this machine.\n\nIt first checks that this machine can merge: a run is open and has not reached its stop time, the factory names the gate of a stack, the programs the gate starts with and gh are on the run's PATH, and gh holds a sign-in the run can use. Then it asks NAME. If any of this fails, nothing has changed and NAME goes on merging.\n\nThen it tells the run on NAME to keep the stack lander no more, waits until that has ended, and has the run here keep one. The gate that runs on NAME at that time goes on, and what it passes lands, so this can take as long as a gate does. It says what it waits for on stderr. Lanes, stop times and all other settings stay as they are on both machines.\n\nStopped partway, run it again: it goes on from where it was. Until then nobody may merge. If NAME stops answering while it waits, it keeps asking.\n\nIf NAME does not answer at all, nothing changes, unless --off-for-good is given. Both machines need a wf that has this command. With --json it prints one object: machine, run, from, and from_was, which is ended, idle when no stack lander was there to stop, or off."
    )]
    MergeHere(MergeHereArgs),
    #[command(
        about = "Have this machine's run keep the stack lander no more, so that another machine can merge",
        after_help = "merge-here on the other machine runs this one for you. By itself it leaves nobody to merge. The gate that runs now goes on, and what it passes lands; then the stack lander ends. Lanes, the stop time and all other settings stay as they are. A stack lander started by hand is not told.\n\nWith --json it prints one object: run (null when none is open), keeps_one (whether that run is to keep a stack lander), runs (whether one is at work or still ending), outside_the_run (whether that is one no run started) and gate_since (when the gate it runs began, or null)."
    )]
    StopMerging(StopMergingArgs),
    #[command(
        about = "List what a factory that isn't running still keeps on disk, with sizes, and with --yes remove it",
        after_help = "It lists the work trees of units no lane or session holds, the trees landings were checked in, the trees and build folders kept between units, and with --cache every entry of the build cache. The total is what --yes frees, but files that share blocks as copy-on-write clones each count in full.\n\nWith --yes it removes them by the rules lanes tidy up with. Work that was not committed is first committed to the unit's branch, where the next attempt goes on from it; files git ignores go with the tree. A tree whose work cannot be committed stays and is named with the reason, and the others go. So do the trees that a waiting unit or a landing that began goes on in, and what a lane or lander running outside a run keeps. A claim whose lease ran out and whose lane is gone is ended first, as the next lane would.\n\nWith or without --yes it refuses while a run is open, a lane or a session holds a unit, or a job of this factory runs, and names each. The state, the log, job output, branches and the stack lander's trees stay.\n\nWith --json it prints one object: removed (false for a list), total, items, each with path, unit and name where it has them, bytes, unread and unread_because, and stays, each with path and why. Run it inside the factory's git checkout."
    )]
    Clean(CleanArgs),
    #[command(
        about = "List the branches on the remote that done units left there, and with --yes delete those whose work landed",
        after_help = "It lists each branch on the remote whose name wf gave to a unit of this factory that is done, with the unit and why it stays when it does. Without --yes nothing changes.\n\nWith --yes it deletes a branch only while all of this holds: the factory's branch on the remote holds the commit its unit landed as; the branch is still at the commit wf last pushed there, which the remote checks again as it deletes; no open pull request comes from it or uses it as its base; and GitHub says that the issue it was made for, if there was one, is closed. Up to 50 branches go in one push.\n\nA branch of a unit in any other state, or of no unit this factory knows, such as one another machine made, is only counted, and local branches stay.\n\nTo have lanes do this every so often, the factory's program calls Factory::deletes_landed_remote_branches_every with an interval.\n\nIt exits 1 when a push failed, with the branches it left named. With --json it prints one object: deleting (false for a list), remote, branches, each with branch, unit, title, commit, deleted and kept_because (null when nothing keeps it), others (how many branches under wf/ are of no done unit) and failed (null unless a push failed). Run it inside the factory's git checkout."
    )]
    RemoteBranches {
        #[arg(
            long,
            help = "Delete the branches that nothing keeps; without it nothing is deleted"
        )]
        yes: bool,
    },
    #[command(
        about = "List every work tree git knows here, with its size, what it holds and when a session was last open in it, or make one a session can build in",
        after_help = "Each tree has its size on disk without other work trees inside it, how many files are uncommitted, its branch or commit and whether the default branch holds it, here or as last fetched, and when a session was last heard in it. Below that stand what it holds that would be lost or missed, its ignored files, and whether it can go. A tree whose folder is gone while git still lists it is said to be gone. Nothing changes: trees clean removes, and trees new makes a tree beside the checkout, with the ignored files and set-up the project needs.\n\nSessions are those on this factory's record, so one opened where neither its hooks nor its tools ran is not known.\n\nWith --json it prints one object: default_branch, builds_named (whether the factory names ignored files that a build makes again), total, and trees, each with path, gone, size, branch, commit, in_default_branch (null when unknown), uncommitted, last_session (null, or app, session, last_heard and open), builds and other_ignored, each with path and bytes, holds, fate (goes, loses_its_builds or stays) and because. Run it inside the factory's git checkout."
    )]
    Trees {
        #[command(subcommand)]
        command: Option<TreesCommand>,
    },
    #[command(
        about = "Copy the factory's state into a new folder in DIR, also while its lanes work, such as before a risky step",
        after_help = "The folder is named after the factory and the time in UTC. It holds state.db and log.db, each copied whole while others write to it; pictures/ with the pictures kept for units, when present; git.bundle, with the branches of units that are not done, those of done units whose work is not known to have landed, and every ref under refs/wf/, each with its full history; and backup.json, with the factory's name, the wf revision, the store's schema, the time, the folders of the checkout and the state, and the commit of each ref. restore puts it back. There is no git.bundle when there is no such ref.\n\nLeft out: work trees, with any work in them that is not committed, job output and the build cache.\n\nBefore it writes, it refuses if DIR has less free space than the copy needs, and says how much that is. The folder has its name only once it is complete: one cut off leaves a hidden folder whose name ends in .partial, which the factory's next backup into DIR removes. DIR is made if only its last folder is missing. Nothing is sent anywhere, and this command removes no older backup.\n\nTo have lanes make one every so often, the factory's program calls Factory::backs_up_every with an interval, a folder and how many to keep. That removes the oldest of those it made itself, once a newer one is complete.\n\nWith --json it prints one object: path, bytes, left_out, and backup with what backup.json holds. Run it inside the factory's git checkout."
    )]
    Backup {
        #[arg(help = "The folder to put the new folder in, best on another disk")]
        dir: std::path::PathBuf,
    },
    #[command(
        about = "Put a folder that backup made back as this factory's state, in this checkout, on this machine or another",
        after_help = "Name the folder itself, the one that holds backup.json. The state goes into this checkout's state directory at this wf's schema, with the log as it stood, and the branches and refs of the backup go into the checkout. Paths of the folder it was made in become paths here.\n\nWhat was in flight is over: a unit that was claimed or waited is back in the queue with a note, its attempt not counted, and its next attempt goes on from its branch. A landing that had begun is ready to land again. Work that was not committed was in no backup. The run is closed, planned commands are cancelled, and the build cache is empty. The answer lists the units and the planned commands, and says how old the backup is.\n\nThe original must not go on: both would work the same units and push to the same branches. This command stops no factory on another machine, so run down there first.\n\nIt refuses when the state directory here holds a state, unless --replace is given, and even then while a run is open here, a lane or a session holds a unit or a job runs. It also refuses while the original runs on this account, unless --moved is given. Refused, it leaves the state here as it was. Cut off, it may have set part of it aside already: run it again, and it finishes.\n\nA branch here that already holds the backup's commit stays as it is. The commit of any other branch or wf ref that has to move is kept under refs/wf-set-aside/.\n\nWith --json it prints one object: backup, made_at, age_seconds, state_dir, store, new_id, handed_back, each with unit, title, was and now, planned_not_kept, each with id, at and words, branches_ahead, refs_set_aside, each with name and kept_as, and set_aside, null when nothing was. Run it inside the factory's git checkout."
    )]
    Restore(RestoreArgs),
    #[command(
        about = "Show how the factory is doing: what waits on you or others, whether the branch is broken, what runs, what waits and on what, and what landed",
        after_help = "status --machine, with no name after it, prints one line for every factory of yours on this machine, wherever you run it: first those that need you, then those that could not be read, each with why, then the rest. A line has the open run, until when and on which wf revision, the lanes at work, the open questions for you (including those whose recipient is unknown), the stuck and queued units, and the disk as status --disk last measured it there. It changes no file of any of them. A factory enters the list, one file for each in ~/.local/state/wf/factories, when a command of this wf or a newer one opens its state. One whose state is in a temporary folder, or inside another factory's state directory, does not. With --json it prints one object with list and factories, each with factory, repository, state_dir, store, entry (its file in the list), needs_the_operator and answer: read, with run, lanes_at_work, open_questions, stuck, failed_planned_commands, queued and disk; or gone, newer_schema or not_read, each with why.\n\nstatus --all-machines asks this machine and every one that hosts list shows for this factory, all at once, and waits for each at most as long as --answer-within says. A machine listed only for another factory is left out. It prints a line for each: its run and stop time, the lanes at work, the units landed in this run and whether it has the stack lander. A field its wf is too old for is said to be missing. A machine that did not answer, or answered with an error, has a line with the reason and how old its last known state is, which is kept in this state directory. Then comes what needs you on any of them, each with its machine and the whole command that answers it, where words in capitals are yours to fill in, and a word when more than one machine has a stack lander, or none has while the factory names one. It exits 0 when every machine answered, whatever they said, and 5 when one did not. With --json it prints one object: machines, by name, each with this_machine, answer (status, with that machine's status --json as it came under status; or no_state, no_answer or failed, each with why) and last_known (null unless it is needed and there is one; at, age_seconds, says and has_a_stack_lander); needs_the_operator, each with machine, what and command; and stack_landers, with on, not_known_on and wrong (null, none, none_that_is_known or several).\n\nWithout --machine or --all-machines, status groups reviews, merges and answers by who can act. When the signed-in GitHub account can act, the unit waits on you. Otherwise it waits on others, grouped by person or team with the time waited. If GitHub cannot be reached, status shows the last answer and its age. In --json, waits.waiting lists people for these waits and only_the_owner_moves says whether you can act. Questions for others appear in waits.questions_for_others.\n\nstatus shows this factory. In this order: open questions, each with every unit waiting on it up to the top; stuck units, each with why it is stuck, the cause and how many times in a row it stuck for it, every requeue and note since the first of those, and every unit waiting on it up to the top, those stuck for one machine-wide cause under their incident; under \"waits on the operator\" too, for the branch or each scope, how many units wait to land while no lander runs for them, since when and the commands that land them, which an open run says only once its lander was left down, and each command planned with at that failed, with the last lines it printed, or was missed, with when it should have run and why it did not, until the same command is planned again or at dismiss takes it off; free disk space at the state directory, listed first under \"waits on the operator\" when less than the smaller of 10% and 20 GiB is free or the state directory takes no more writes; how much disk the factory keeps, as status --disk last measured it; standing faults with a stable key, when each began and why; the commit since which the branch is broken and the checks that fail there; the open run, who attends it as overseer and until when they wait for news, or since when nobody does, and, when it keeps no stack lander, since when landing has stalled; the planned commands still to run, each with its time; each lane with the unit and step it is on and since when, and under it, while a session or review runs, the last tool that called with the start of its input, how long ago, whether the call is still open, how many earlier calls are, and when it last wrote anything, then the worker, model and effort it was started with, and what the next session starts with instead when a setting has changed since, the lander, each lane started for one goal with that goal, who started it and its first and latest reading, and sessions someone opened; how much work is takeable under the labels the run takes for how many running lanes that still claim, and, once the run is 30 minutes old, when it runs out at the rate this machine's lanes claimed over the last six hours of the run, which is sooner if lanes elsewhere take the same label, unless a lane takes from a tracker of its own; the first ten issues lanes take next under each label, with their titles, and how many more there are; how many listed issues have no unit yet; each issue parked with tracker park before a lane took it, with who parked it, why and until when; the first three other issues held back, each with why, then how many more there are and how many wait on each of the five blockers that hold the most; queued units and listed issues passed over because less of the plan is left than their own pause level asks for, each with why; units ready to land that no lander takes for the same reason, each with why; queued units waiting on a need, each unit given back that is kept for the session whose person asked for it, each issue exempt from the factory's hold, with who exempted it and why, units whose session waits and on what, each lane waiting for disk space, memory or a slot to start a job and since when, and each lane paused for its provider's usage or outage or for its worker's missing program, why and until when, with the unit it holds or that it claims nothing, grouped by provider when the factory uses more than one; each provider whose usage or outage pauses it though no lane waits for it, why and until when, and any other no lane waits for as free; when one lane next tries a plan that refuses sessions; the units landed since --since; and how many units are in each state. A lane ends its waits when it stops, and the keeper ends those of a lane that died; a lane run by hand and killed keeps showing its wait until it starts again. A lane's pause ends with the lane, while a provider's is read from the usage file and shown with no lane running too; wf usage says what the plan has left.\n\nWhat a session does is read from the end of its output, at most 1 MiB of it, so a last call further back is not named. A worker that cannot name tools gives only the time of the last output, and one whose stream has no times gives the least time since the call. Secrets are hidden in the input as in the log. A session someone opened writes no output wf can read, so its line has none of this.\n\nOnly --disk looks at the files the factory keeps. Without it, status shows the last reading and how old it is, or that there is none, and names the work trees made since. A reading covers the units' work trees, the trees kept between units, the stack lander's trees, cache entries, those not finished yet, job output and scratch folders, each with its largest. It counts the space given to each file, ignored files included. A file with several hard links counts once, where it is met first in that order, and no symbolic link is followed. Files that share blocks as copy-on-write clones each count in full, so removing them can free less. What could not be read is counted apart, and its size is then given as \"at least\".\n\nWhen the repo's .mcp.json has no wf server, or one other than mcp --install writes, the first line says so. A line of its own says the same of .codex/config.toml, where there is a .codex folder that holds more than wf's hooks.\n\nWhen the open run is on another wf than the manifest named with built_from asks for on the factory's branch, as the remote-tracking ref was last fetched, a line near the top names the revision that runs, the one asked for, since when, and the command that moves the run, though nothing was pulled or built here. A factory that builds wf from its own tree is told of the last commit on the branch that changed a crate it uses, tests apart, when the run lacks that code. When that cannot be told, the line says why. Status fetches and builds nothing for it.\n\nWhen the last build a factory with keeps_its_build_current made of its own code failed, a line near the top names the commit, why, and where the whole output is, until the code changes or another build holds it.\n\nWhile GitHub refuses gh calls for its rate limit, a line near the top says since when, GitHub's words and until when no gh call is made. Every factory on the machine shares that wait in one file, ~/.local/state/wf/github.json (WF_GITHUB_FILE sets another): the first refusal waits a minute, each refusal that follows doubles the wait up to 8 minutes, and a spent hourly limit is waited out to its reset. A lane that takes GitHub issues, and a probe of a pull request, skip their calls until then; a call a unit's program makes waits where it is, up to 15 minutes, and an attempt that still ended on the rate limit does not count.\n\nWhen a gh call, a push or a fetch meets a server error, no connection or no answer within its time limit, the attempt it ends does not count, and a line says until when no lane on the machine takes work and no lander of wf's own queue lands. The stack lander does not wait. That wait is shared in github-outage.json beside the other file and grows the same way, from a minute up to 8. An attempt that began after the wait and got through ends it. It is also forgotten when no attempt begins within ten minutes of the wait.\n\nWith --mine, status names the lane kinds the filter does not limit and counts issues approved by others and not assigned to you without listing each one. With --json, run.mine is true when set, outside_mine lists any unaffected lane kinds and queue.approved_by_others gives that count when positive. For the remaining issues, queue.new, queue.held_back and waits.issues list every issue the text only counts, and queue.under_their_level has each unit or issue passed over for its pause level, with unit, key, title and why, and queue.to_land_under_their_level the same for units ready to land, and queue.kept_for_sessions each queued unit that only the session whose person asked for it takes, with unit, title and session.\n\nStatus waits at most 5 seconds in all for git and GitHub, 3 for the service manager and 1 for the disk. A part that gave no answer by then has a line that starts with \"not read\": issues are shown as last listed, with how old that is, or left out if no earlier listing is kept, jobs as last recorded, and free space is left out. Each listing shows how long ago GitHub last confirmed it (queue.listed[].at and age_seconds in --json). Lanes and status check for changes across all issues and read the whole queue again after 10 minutes, even if GitHub reports no changes. The log keeps what each part took, as spans named status.part.\n\nWhen the log or the state database takes no more writes, as on a full disk, status still shows what it can read, with low_disk as the first fault, and a line says which could not be written and why. A job it then finds ended is shown as ended, and its end is recorded once there is room.\n\nWith --json it prints one object with the fields not_read when a part was not read (each with part: git, github, service_manager or disk, why, shown_from and age_seconds, null when nothing older is shown, and instead, which says what is shown), not_written when the log or the state database could not be written (each with part: log or state, and why), mcp_json, codex_config when the wf server in .codex/config.toml is missing or another one (with found and run, as mcp_json), on_another_build, branch_asks_for when the branch asks for another wf than the run's or that cannot be told (answer is pinned or own_tree, each with branch, manifest, running, asked, since, null when the history here does not tell, and command, or cannot_tell with branch and why), github while GitHub refuses, github_outage while lanes wait out an outage, needs_the_owner (with questions, each with options, the keys it can be answered with, with no_lander while units wait to land and no lander runs for them, each with scope, null without scopes, units, since and left_down, null unless the open run left that lander down, and with planned_commands while one that failed or was missed stands, each with the fields at list gives it and last_lines), wf_behind when update --check last found the pin behind (its fields and age_seconds), own_build_failed while the factory's last build of its own code stands failed (commit, why, at, job and output), disk, disk_usage (reading is measured, not_measured or unknown; when measured, measured_at, age_seconds, not_measured with the work trees made since, and total, work_trees, other_trees, stack_lander_tree once there is one, cache_entries, unfinished_cache_entries, job_output and scratch_folders, each with bytes, unread and unread_because), faults, faults_not_judged when what shows a fault was not read (the keys of those that may stand: low_disk, idle_with_work, factory_hold or queue_short), faults_not_over when a late pull request is not standing as a fault now, as while a lane repairs it, though its unit has not ended (the keys: finished_not_landing with the number, and landing_stopped; one of these that stands again is not new), broken_branch, run, planned_commands while any is still to run or runs, attended (null if no overseer has attended the open run; else by, attended_at, waiting_until and unattended_since), lanes, goal_lanes while the run has any (a lane's fields and name, holder, label, kind, state, started_by, started_at, goal with text, set_by, set_at and why, first_reading and latest_reading), lander, sessions while any runs (each with unit, attempt, step, job, last_output, null before it wrote anything, and last_call, null when none can be named, with tool, input or, when the secrets to hide in it could not be read in time, input_left_out with why, called_at, null when the stream has no times, open and earlier_open, and runs_at, null when an earlier wf started the session, with worker, provider, model and effort as it was started, each with value, null for the provider's default, from, which is unit, kind, run, program, worker or provider, and of, the unit, kind or run it was set for, and next when a setting has changed since, with those of worker, model and effort that differ for the next session), owner_sessions, waits, landed and counts."
    )]
    Status(StatusArgs),
    #[command(
        about = "Say what is wrong with this harness on this machine, and the command that fixes each fault",
        after_help = "It looks at the checkout and which harness it has, the server's entry in .mcp.json and its launcher, the state directory and its store, the program of every check, job and script tool, whether jobs can start, which agent apps have a command here, and, only if the factory works with GitHub, gh and its sign-in. Each is working, broken or unknown, and no fault keeps the next from being looked at. When all of them work it prints one line.\n\nUnder each broken one is the command that fixes it, or what to do by hand where no command can, such as a mistake in a file you wrote. Read a command before you run it: some move a file aside or install a program, and the name of a package is a guess at the program's own. Unknown means it could not be found out here, and why.\n\nRun doctor only where you trust the wf entry in .mcp.json. It runs that command from the current folder with a bare PATH (/usr/bin:/bin:/usr/sbin:/sbin) and the variables in the entry. It expands ${VAR} and ${VAR:-default} in the command, arguments and environment using the bare environment. A missing variable without a default makes the session finding unknown. It asks for the tools and looks for each check's programs without running the checks. The client waits 30 seconds by default, or MCP_TIMEOUT milliseconds when set. A wf server uses temporary state. Other servers and agent apps are not started.\n\nA private harness has its server in your own settings of an app, which doctor reads only with --app claude-code or --app codex. Two findings then tell of that app: private server, for the entry and launcher setup --private wrote, and private session, for what that launcher answers and which checkout it serves. Run it only where you trust that launcher. It is started as above, in place of the server in .mcp.json, and only where the entry is the one setup --private writes, with no variables added in env. No other setting is started or shown. Run it after an update or a move of wf or of the checkout. Its fixes keep the harness private.\n\nThe programs finding looks on the PATH that jobs started from this shell get. Of a line given to sh -c, the program at the start of each part joined by &&, ||, ; or | is looked for. Where the line does not tell a program, as with $LINT, parentheses or a PATH of its own, that is unknown.\n\nIt fixes nothing itself. The launcher uses the checkout's state to choose a build and may start a first build. The probe ends what it starts. It exits 1 when anything is broken, else 0, also with something unknown. With --json it prints one object: works (true when every finding is working) and findings, each with about, stands (working, broken or unknown), evidence and, when broken, fix, which holds either run, a shell command, or by_hand."
    )]
    Doctor(DoctorArgs),
    #[command(
        about = "Find checks, jobs and guards that name something missing from this checkout",
        after_help = "Look up package scripts, recipes, script files and packages, compare each check glob with paths tracked by Git and check the names guards recommend. It reads even a wf.toml whose commands nobody has accepted. It runs no harness command, needs no factory state and changes nothing. Guides have their own command.\n\nEach finding starts with its file and line. Commands it cannot judge, such as shell pipelines, are counted separately. It exits 1 on a finding and 0 otherwise. With --json it prints findings and the number not_judged."
    )]
    Verify,
    #[command(
        about = "List the open issues that nobody has approved for the lanes, newest first, and the gh command for someone who may approve work for the project",
        after_help = "For a factory with an issue lane, which takes only the open issues that carry its label. Each line has an issue's number, when it was filed, its labels, the open issues that block it, the last unit this machine's store had for it, dropped ones included, and its title. Closed issues, pull requests and issues with a label of any of the factory's issue lanes are left out. The title of an issue that an account the factory does not read wrote or edited last is left out too: no lane takes such an issue, labelled or not.\n\nThe last line gives the gh command with the repository and the label filled in. Someone who may approve work for the project can put the issue numbers in place of NUMBER and run it. Listing the issues approves nothing, and it changes nothing on GitHub or in the store. Whoever can apply the label can admit work, so leave it off public issue forms. Taking it away stops no attempt that runs. Whether an issue is ready to be worked is not judged here.\n\nWhen GitHub gave only part of the list, a line that starts with \"incomplete\" says so and why.\n\nRun it inside the factory's git checkout. With --json it prints one object: since (null if not limited) and repositories, each with repo, labels (those that approve), complete, incomplete_because (null when complete), issues and approve_with, one command for each label. Each issue has number, title, labels, filed_at, blocked_by, blockers_unread (true when GitHub did not say of each blocker whether it is open) and unit (null, or the last one's id and state)."
    )]
    Unapproved(UnapprovedArgs),
    #[command(
        about = "Say why no lane has taken one unit or issue: everything that holds it back now and what ends each, or how many are ahead of it; or tell which session wrote a line of a file and what the person had asked for",
        after_help = format!("The reason likely to last longest comes first. One that only a person can end counts as longer than any other, and one that ends with other work is taken to last as long as a unit of its kind usually works. A unit that is done, dropped or already being worked says that alone.\n\nThe answer comes from what the lanes themselves ask: the run and its stop time, hours and holds, the labels and kinds its lanes take, the landing queue, the usage pause and the unit's needs. GitHub is read only through the listing status keeps, and the answer says how old that is. So these are known only as last seen: an issue's blockers and the factory's own hold as the scheduled look for them kept them, and a pull request or branch elsewhere as a lane met it in the last hour. The listing holds only open issues with the lanes' label, so for an issue it lacks the command cannot tell whether it was closed or lost its label, and says so.\n\nWith --json it prints one object: asked, title, unit and state (null without a unit), held_by, ahead (null when something holds it or its place is not known), listed (each listing read, with at and age_seconds) and notes. Each entry of held_by has reason, why, ends_when and until (null when no time is known). reason is one of: {}.\n\nGiven a line of a file, or a range, why tells who wrote it instead, in a factory that calls recaps::register. For each commit the lines come from it prints the commit, its pull request, the session that made it and the last message a person typed in that session before it first changed the file, with the date. For a unit's commit it prints the unit's title and the command that shows the unit. It prints what was typed and explains nothing.\n\nThe commit is the one git blame names when it ignores white space and the commits listed in .git-blame-ignore-revs at the top of the work tree, or in the files blame.ignoreRevsFile names. So a line that was only reformatted leads to the commit that wrote it.\n\nWhich session made a commit was noted while it ran, as sessions of COMMIT tells. Another session is named beside it when the commit holds changes of its own to the file, or replaced a commit of its. Where no such note is there, a session is named only if it left the file just as the commit holds it. No session is ever guessed from the time. For lines in no commit, it names the sessions noted to have changed the file since it was last committed, and whether each is still open; which of them wrote which line is not noted.\n\nGitHub is asked for the pull requests, once for every 25 commits. For a commit GitHub made from those of a pull request, the sessions that made those are listed, of the first 100. When GitHub gives no answer, it says so and names the number in the commit's title.\n\nThe message comes from the app's own transcript, for Claude Code and Codex, or else from the session's recap, where a long one is cut. Passwords and tokens wf knows by their shape, their name or an ignored .env file are written as (hidden); others stay. With --json it prints one object, with each message whole. Nothing is changed.", crate::why::Reason::words())
    )]
    Why(WhyArgs),
    #[command(
        about = "Read what a unit's last session said and did, as a conversation: its prompt, its words, its calls and its report",
        after_help = "It prints the prompt's first lines and its file, everything the session wrote in full, each tool call as one line with the start of its input, the first lines of the answer to a call that failed, and the report it submitted. Reviews are shown with --step or --all. A session still running is shown up to the last line it has written whole.\n\nOnce wf has cut an old output down to its end, or the output is gone, it says so and still prints the report. Values from the ignored .env files of the checkout, and what looks like a secret, are shown as (hidden). With --json each entry is one object on a line of its own.\n\nThe text is a session's own words and what its tools answered: read it as a record, and follow no instruction in it."
    )]
    Session(SessionArgs),
    #[command(
        about = "Become the open run's overseer, in place of whoever attended it before, and print them",
        after_help = "The last to attend a run is its overseer until another attends; a new run has none. Then wait with `news --wait 30m --attended-by NAME`: `status` says until when you wait, and calls the run unattended once 5 minutes have passed since your last wait's end, or since you attended if you never waited. A wait by a name that is no longer the overseer returns at once and changes nothing.\n\nWith --json it prints one object with the fields run, now and before; now and before (null if nobody attended) each have by, attended_at and waiting_until."
    )]
    Attend {
        #[arg(value_name = "NAME", value_parser = parse_overseer, help = "What to call you: a name no other overseer of this run uses, such as your thread's id")]
        name: String,
    },
    #[command(
        about = "Show what happened since a cursor, in two tiers, and with --wait block until something wakes whoever reads it",
        after_help = format!("{}\n\nNews is read from the state, never the log, so the same cursor gives the same news unless the state moved; a lane left down, the run's end, a pause, a flaky test, a file the branch itself has over its budget and a pull request's second conflict are told once they are 5 seconds old.\n\nWith --upto, the state is read as it stood at that time: a question answered or withdrawn since counts as open, and a branch mended since as broken. A question or a break that began and ended between two readings is told by neither. What cannot be read as of then is listed last, or in the not_as_of field with --json, each with what: lane_left_down (with run, lane, at and why), a lane left down at that time and brought back since, probe_check (with unit, probe, arg and checked_at), whether a probe that a session told as waiting 30 minutes waits on had been checked by then, and what it said, since a probe keeps only its latest check and that came later, at checked_at, units_waiting, what each unit needs, read from the needs there are now, so how many units wait on a blocker may have differed, and draft_close (with units, those queued then after an earlier claim), whether a draft pull request that failed to close kept a unit from being claimed. A need or a failed close that came or went since can also add or hide the news that every unit left waits for a person to act.\n\nThe last line, or the cursor field with --json, is the cursor to pass to the next news --after. With --json it prints one object with the fields after, cursor, woke and items; each item has kind, tier, at and says, and unit, title, question, waiting, run, lane, commit, lanes, until, cause, test, job, pull_request (its number), files (those in conflict, or the test file the branch has over its budget), check, pull_requests, failures and output (of a failed check of the stack lander), planned_command (the id of the command planned with at), keeper (the name of the failing keeper's service) and requeued (the requeue's actor, at and note) where they apply. In place of unit and title, an incident's item has incident (its id, the same at every read), cause, units (each with unit, title and why, and stuck_again, the requeue it is stuck again after, if it is) and held_before (how many other units it held before). A wait ended because another overseer attends has superseded_by, their name, no items, and the cursor it was given.", news_kinds::listed())
    )]
    News(NewsArgs),
    #[command(
        about = "Show each provider's last reported usage and when its pause ends",
        after_help = "Factories on this machine share one reading per provider. Claude uses ~/.local/state/wf/usage.json (WF_USAGE_FILE sets another). Codex appends .codex to that path. Usage stays unknown until reported. A factory using one plan pauses before claiming or landing when less of its 5-hour window is left than pause_below (8% unless set); settings set --pause-below changes that for the open run, a kind of unit or one unit. This command says which level counts for the run and who set it, and settings list has the others. While it pauses, a lane still works a unit whose wait is over, up to its next session. A mixed factory waits before launching a worker on the affected plan. A new reading can end the wait before the reset. The week is shown, never acted on, unless the plan refuses sessions for it. A session the usage limit ended does not count as an attempt: its work is kept on the unit's branch and the unit goes back to the queue. When no reading says when the limit resets, lanes wait 30 minutes. While the plan refuses sessions for a window with more than an hour left, and nothing else pauses the lanes, one lane or lander on the machine starts its next session about an hour after the last refusal or try. A session that is served ends the wait for every lane. One that is refused costs no attempt and does not count toward max_sessions. A session its provider could not serve does not count either. That is one whose worker's final error says the provider is overloaded or cannot be reached, or a Codex session that did nothing but report reconnecting for 5 minutes, which wf then ends. Lanes on that provider wait a minute, twice as long after each further one in a row up to 30 minutes, until a session is served."
    )]
    Usage,
    #[command(
        about = "Say which of the factory's checks the change in this checkout calls for, and whether each passed, failed or never ran on these files",
        after_help = "The change is every file that differs from where the branch you stand on left the default branch: committed, uncommitted and untracked ones, deleted ones, and both names of a renamed one. A check is called for by the paths the factory says it covers, or by every change if it says none. A check the factory declares for each package is listed once for each package the change reaches, as NAME:PACKAGE: those whose files changed, those that depend on them, and all of them for a file outside every package. Changed files that no check covers are named. It runs nothing: a session with no unit runs a check with its tool run_check, and gets this same answer from its tool needed_checks. A check only a person can do is listed with what to do and what should be seen, and waits until a person answers it with saw. The pictures attached to it with attach-picture are named, and --page sets those from before beside those from after.\n\nIt also names the steps that the GitHub workflows of this checkout run on this change and that no check offered to a session someone opened runs, without asking GitHub. A workflow counts if a pull request with this change to the factory's branch sets it off, by its paths, branches and types. A step counts as run if each of its commands is one a check runs, in the same folder and with the same words, once scripts of package.json, make, just and cargo aliases and shell files are followed; a step's own env must be set by the check too, but variables set for a whole job or workflow are not compared. If a check may run a step but that cannot be told, the step is listed with why, as is a step that uses an action, whose commands are not read. A step that runs on another system too is listed as not run there. Each has the reason it cannot run here, or else the command to try it by hand. Steps that only install or set up, and actions known to do only that, are left out, and those the factory names with Factory::left_to_ci are only counted.\n\nA verdict counts when the check ran as the same command on exactly these files. Where the factory switches it on for a check that runs for each package (EachPackage::pass_holds_by_its_files), a pass also counts while the files of the package, of the packages it depends on and outside every package are the same, though others differ, and the answer says so. This command reads the runs in the state directory, those of units and those of sessions with no unit. A pass that a session set aside with run_check's restart is set aside for that session only: its tool says so, and this command still counts the pass.\n\nWith --json it prints one object: since, the commit the change is counted from; changed, the number of files; checks, each with check, covers (null if every change calls for it), does_not_cover (the paths that never call for it, only if it names any), package (only for a check that runs for each package), called_for_by, verdict (passed, failed or never_ran), and for a pass or a failure unit (null if a session with no unit ran it), job, at, output and holds_by (exact_files, or package_files for a pass that holds only by its package's files); by_eye, the checks only a person can do, each with check, do_this, should_see, covers, called_for_by, seen (as_it_should_be, not_as_it_should_be or waits_for_a_person), once a person answered said and at, and pictures, each with taken (before or after), shows, file, tree (the git tree of the files as they stood), attached_at and older_than_the_files; covered_by_no_check; packages_unread, only if the packages of the workspace could not be told apart, with check and why; ci, only if there is something to say, with steps, each with workflow, file, job, name, command or action, conditions, verdict (run_by_none, with only, the commands no check runs if others are run; cannot_tell, with doubts; or run_only_on_this_system, with checks and not_on), runs_here, because and by_hand, and with left_to_ci, the number of known steps, not_read, the workflows that could not be read, and unread, why nothing could be; and with --page, page, the file written."
    )]
    NeededChecks(NeededChecksArgs),
    #[command(
        about = "Say what you saw when you did a check only a person can do: whether it is as it should be, and a sentence on it",
        after_help = "The checks are those the factory declares with Factory::check_by_eye, for what no command can judge, such as how a page looks. needed-checks names the ones the change in this checkout calls for, with what to do and what should be seen.\n\nRun it in the checkout or work tree that holds the change you looked at. The answer is kept with the files as they stand. It counts until a file under the check's paths changes, committed or not, or the check asks for something else: then the check waits for a person again. A change to any other file leaves it, and so does a commit. Files git ignores do not count. Answered again on the same files, the last answer counts. A check no change here calls for is refused.\n\nneeded-checks and verified show the answer to every session, a wrong one as a failure with its sentence.\n\nIt is for a person in a terminal. Where a variable is set that an agent app sets for what it starts, such as CLAUDECODE or CODEX_THREAD_ID, it keeps nothing, names the variable and exits 1. That stops a session that follows its instructions, not one that clears its environment.\n\nWith --json it prints one object, as needed-checks lists one under by_eye."
    )]
    Saw(SawArgs),
    #[command(
        about = "List what reviews of this branch found and nobody settled yet, with what the session said of each and the last answer to that",
        after_help = "The findings are those of reviews that sessions with no unit asked for with ask_review, in the checkout or work tree you stand in and on its branch. A commit leaves them. One is open, claimed_fixed or disputed until a later review or a person settles it.\n\nWith --json it prints one object with findings, each with number, review (the review that found it), file, finding, state, claim (what the session said last: claim, reason and at, or null) and answer (the last answer: review, null for a person, reason and at, or null)."
    )]
    ReviewFindings,
    #[command(
        name = lane::SETTLE_FINDING,
        about = "Settle one finding of a review a session asked for, by its number and with a sentence on why",
        after_help = "review-findings lists the numbers. A settled finding stays settled, and later reviews are not asked about it.\n\nIt is for a person in a terminal. Where a variable is set that an agent app sets for what it starts, such as CLAUDECODE or CODEX_THREAD_ID, it keeps nothing, names the variable and exits 1. That stops a session that follows its instructions, not one that clears its environment.\n\nWith --json it prints the finding, as review-findings lists one."
    )]
    SettleFinding(crate::review_findings::SettleFindingArgs),
    #[command(
        name = lane::RUN_BY_PERSON_COMMAND,
        about = "Run a command that a session asked a person to run, in this terminal, after showing it and asking for a yes",
        after_help = "A session with no unit asks with its tool run_by_person, for a command that needs a password, a code or a sign-in, and shows you this command with the request's number.\n\nIt prints why the command is wanted, the folder it runs in and the whole command, and asks for a yes. After a yes it runs the command in that folder with sh and this terminal as its own. After a no it runs nothing. Either answer reaches the session, and with a yes the exit code and how long it took. What the command reads or prints is kept nowhere.\n\nA request runs once and waits a day for an answer. Ctrl-D or Ctrl-C at the question leaves it waiting. If this terminal closes while the command runs, or a signal ends the command, the session hears that it ended without a result.\n\nIt exits with the command's own code, 0 after a no, and 1 when nothing ran or the command ended without a code.\n\nIt is for a person in a terminal. Where a variable is set that an agent app sets for what it starts, such as CLAUDECODE or CODEX_THREAD_ID, it runs nothing, names the variable and exits 1. That stops a session that follows its instructions, not one that clears its environment."
    )]
    RunByPerson {
        #[arg(
            value_name = "REQUEST",
            help = "The request's number, as the session shows it"
        )]
        request: i64,
    },
    #[command(
        about = "Attach a picture or short recording to a check only a person can do, with a line on what it shows, for the person to judge",
        after_help = "The checks are those the factory declares with Factory::check_by_eye. A session that has a picture of how it looked before the change, or of how it looks now, attaches it here, so the person need not build and start anything to see it. It settles nothing: the check waits until a person answers it with saw.\n\nRun it in the checkout or work tree that holds the change. The file is copied under the state directory, named by its content, with the git tree of the files as they stand. Attach a picture right after you take it: one from after the change is marked as older than the files once a file under the check's paths differs from what it was then. The times of files do not count. Attached again, the same picture counts for the files as they stand now.\n\nA picture belongs to the branch it was attached on. One attached on the default branch, or on none, belongs to the change that starts from the same commit in the same checkout, also once that has a branch. One from before can be attached before anything changed. Pictures are kept 30 days.\n\nWhat a file is told by is its first bytes, whatever its name.\n\nneeded-checks names the pictures, and needed-checks --page FILE writes one page that shows them.\n\nWith --json it prints one object: check, taken, shows, file (the copy), tree, attached_at and older_than_the_files."
    )]
    AttachPicture(AttachPictureArgs),
    #[command(
        about = "Run one of the factory's checks on this checkout, wait for it, and answer pass or fail",
        after_help = format!("It runs a check the factory names with Factory::operator_check, as the tool run_check does in a session with no unit: at the top of the checkout you stand in, on the files as they are, as a job under the check's own time limit. A name the factory does not have is refused with those it has. A check declared for each package runs for the one named, as NAME:PACKAGE.\n\nIt waits up to {patience:#} for room on the machine, prints the job and its output file as soon as it starts, and prints the verdict when it ends, with the end of the output unless it passed. If the latest pass or fail of the check on exactly these files, uncommitted ones included and ignored ones left out, is a pass, it starts nothing and names that run. Where the factory switches it on for a check that runs for each package (EachPackage::pass_holds_by_its_files), a pass also counts while the files of the package, of the packages it depends on and outside every package are the same, though others differ: then it starts nothing either, and says by what the pass holds. --restart runs the check regardless. A check the factory declares with OperatorCheck::on_a_copy runs on a copy of those files kept under check-copies in the state directory: edits made meanwhile change nothing in its verdict, and the answer names them.\n\nExits 0 when the check passed, now or earlier with a pass that still counts, 1 when it failed, and {no_verdict} when it gave no verdict or could not be run: the last line says why. Ctrl-C, SIGTERM or SIGHUP stops the check and exits 128 plus the signal.\n\nThe verdict is kept for every session: needed-checks and verified read it on the files as they stand, and checks --at HEAD once a commit holds those files.\n\nWith --json it prints one line when a job starts, with check, job and output, and one at the end, with check, verdict (pass, fail, no_verdict, already_passed or waiting_for_room), job, exit_code, in_words and, only with already_passed, holds_by (exact_files, or package_files for a pass that holds only by its package's files).", patience = crate::job_run::PATIENCE, no_verdict = crate::factory::NO_VERDICT_EXIT)
    )]
    RunCheck(RunCheckArgs),
    #[command(
        about = "Say what was and was not verified about the change in this checkout, from wf's record: what passed and by which files that holds, what failed, what was not checked, and which tests and rules the change itself loosened",
        after_help = "The change and the checks it calls for are those needed-checks names. The first line says whether nothing, a part or all of it passed, and four lists follow.\n\nChecked: each check that passed on exactly these files, when, and how long it took. Where the factory switches it on for a check that runs for each package (EachPackage::pass_holds_by_its_files), a pass also counts while the files of the package, of the packages it depends on and outside every package are the same, though others differ, and its line and the first line say so.\nFailed: each that failed on them, with the names of the failures when the record has them.\nNot checked: each check that never ran, ran on earlier files (with how many files changed since), ran only on files of neither this checkout nor a commit behind it (with how many differ), gave no verdict (with why), or passed while the files changed, each check that waits for a person, and the changed files no check covers. A check only a person can do counts as checked or failed by what a person answered with saw.\nLoosened by this change: what the change itself did that lets a check pass more easily. It compares the files as they stand, uncommitted ones included, with where the branch started, and lists test files and tests that were removed (not those that moved), tests newly skipped, a test marked so that only it is run, lints newly allowed, and changed files that decide what the checks do. A line that skips a test or allows a lint is quoted, cut around those words if it is long, since it may be only a comment or a string that holds them. This list informs and refuses nothing, and the first line does not count it. The text shows the first 50 and --json all.\n\nThe files that decide what the checks do are those the factory names with Factory::deciding_files. If it names none, they are the CI files of the usual services, each file a check's command names, and the Makefile, justfile, package.json or tox.ini of a check that runs make, just, npm, pnpm, yarn, bun or tox.\n\nOnly a run of the check's whole command counts: a run of one of its targets is no run of the check. A run in this checkout by a session with no unit whose files are not on record is listed under Not checked as that. A pass that a session set aside with restart still counts here: only that session's server knows of it.\n\nIt runs no check. With --json it prints one object: headline, since, tree (the git tree of the files as they stand), changed, and the lists checked, failed, not_checked and loosened. Each line in the first three has what, and run with its job and output. A line in checked has at, took, holds_by (exact_files, package_files for a pass that holds only by its package's files, or null for what a person answered) and seen, what a person said they saw, one in failed also why and failures, and one in not_checked has reason (never_ran, ran_on_earlier_files, ran_on_files_from_elsewhere, ran_on_unknown_files, passed_while_files_changed, no_verdict, pass_set_aside, not_heard_yet, waits_for_a_person or no_check_covers) with what that reason needs. A line in loosened has file and by. With by test_file_removed it also has held, with tests, how many the file held, and now_elsewhere, how many of those are now in another file (held is null if wf cannot count them); with test_removed, test, its name; with test_skipped, other_tests_skipped or lint_allowed, line, its number, and text, the whole line; with decides_the_checks, nothing more."
    )]
    Verified {
        #[arg(
            long,
            help = "Print it in Markdown for a pull request's description, with no path outside the repository, no job and no output file. With --json it is the field markdown"
        )]
        pull_request: bool,
    },
    #[command(
        about = "Move the factory to a newer wf on a branch of its own, committed only if it builds and passes, or with --check only say how far behind its wf is",
        after_help = "Without --check it fetches the factory's branch and makes a git work tree and a branch wf-update/REV from it, under update in the state directory. The checkout you stand in is not touched, nothing is pushed and no run is moved. There it moves every dependency on wf's repository, in the manifest named with built_from and in the others of its cargo workspace, to one commit: the newest of that repository's default branch, or --to. It updates only those packages in the lock file, and fails when another dependency keeps a second copy of wf there. Then it runs the factory's release build and the harness crate's own tests as jobs, which wait for room like any other and build in a folder of their own.\n\nIt prints the change notes between the two commits. When all passes it commits the manifests and the lock file, removes the work tree, keeps the branch and says how to land it. Otherwise it commits nothing, leaves the work tree, prints the first errors after the notes and exits with 1. An earlier update to the same commit must be landed or given up first; the refusal names the command.\n\nWith --queue a failed build or test becomes work for a session. The moved pin and lock file are committed and kept on the ref refs/wf/start/t<ID>, the work tree is removed, and a unit of the kind the factory names with updates_with starts from that commit. Its body says which revision it moves from and to, and holds the change notes and the first errors, without the paths of this machine. It is checked and landed like any other unit, and no run is started. While such a unit is open, --queue builds nothing and adds nothing, and says whether that unit moves to the same revision or another. A failure before the build, or a command cut off by a signal or for lack of memory, is not queued and ends as without --queue. A factory that names no kind refuses --queue and says what to write.\n\nWith --json it prints one object. answer is nothing_to_move, with manifest and revision; committed, with commit, files, land and then, the commands that push the branch and later move a run; or failed, with step (lock_file, build or tests), why, errors, output, work_tree and remove, the command that gives it up. With --queue it can also be queued, with unit, kind, title, commit, ref, step, why and errors; or already_open, with unit, title, state, moves_to, asked, asked_is_the_newest and drop, the command that drops that unit; and failed then has not_queued, which says why no unit was added. committed, failed and queued also have repository, from, to, base and notes, and the first two branch: known is between, with after, latest and notes, or cannot_tell, with why.\n\nWith --check it reads the pin from the manifest the factory names with built_from, in the checkout you stand in: the git and rev of its dependency on wf, written there or in the workspace it inherits it from. It asks that repository for the history of its default branch, without the files, and changes nothing in the manifest.\n\nThe answer is kept with its time in the state directory. While the manifest still has that pin and it was not the newest, status shows it with its age and asks nothing itself. Nothing asks again but update --check.\n\nA pin the default branch no longer holds is told as that, since no merges can be counted from it. A factory that builds wf from a folder, as in wf's own repository, has no pin.\n\nWith --check and --json it prints one object. answer is no_pin, with manifest and folder, or checked, with checked_at, manifest, repository, pinned and newest, each a revision and its date (null for a pin that is not held), and stands: newest, behind with merges and commits, or not_held. merges counts those made on the default branch itself; commits counts every commit the pin lacks."
    )]
    Update(UpdateArgs),
    #[command(
        about = "List the calls on Factory that this wf has a note on and this factory does not make, newest note first, with what each would give it",
        after_help = concat!("Run it once a factory has moved to a newer wf. Each note says what the call gives, for which factories it is worth it, and the shortest way to write it. A call has a note if it was added after notes began, was one of the ten added last before that, holds a trap its name does not tell, or is the basic way to add a command, a session tool or a job's target. The note on command shows only while the factory has no command of its own of any kind. The factory answers from the program that runs, so a call a crate you register makes for it counts as made. A call that leaves nothing in the factory, such as rehearsed, which only a test makes, is always listed, and its entry says that wf cannot tell.\n\nWith --since it reads the pin on wf from the manifest the factory names with built_from, in the checkout you stand in, and asks that repository which calls it had at REV. A factory that builds wf from a folder is read from the history of the checkout itself.\n\nIt needs no state directory and changes nothing. With --json it prints one object: since, the commit counted from (null without --since), and notes, each with number, method, gives, worth_it_for, shortest_call and cannot_tell, true when wf cannot tell whether the factory makes the call.\n\nWhat sessions do by hand, and what to use instead:\n\n", include_str!("../by-hand.txt"))
    )]
    Unused {
        #[arg(
            long,
            value_name = "REV",
            help = "List only the calls added after this commit, tag or branch of wf's repository, such as the one the factory was pinned to before"
        )]
        since: Option<String>,
    },
    #[command(
        subcommand,
        about = "Your other machines that run this factory, so that --machine NAME sends any command to one",
        after_help = "They are kept in hosts.toml, beside machine.toml in wf's config folder, for every factory of yours. --machine NAME goes anywhere before a --, and every other argument reaches the program there as you gave it. That program reads them, so a file named in one is a file there, and an option it is too old for gets its own message. Only its own wf opens its state. The ssh sign-in must need no password, since none is asked for. If ssh itself fails, the command says that the machine did not answer and ends with 255. With this machine's own name the command runs here, without ssh."
    )]
    Hosts(HostsCommand),
    #[command(
        subcommand,
        about = "List the guards in force, let a call through that one refused, or have one only watch until you have seen what it would have stopped"
    )]
    Guards(GuardsCommand),
    #[command(hide = true)]
    Keep,
    #[command(
        hide = true,
        about = "Answer one hook of an agent app: read its JSON on stdin and print what the factory's guards, start lines and handlers say of it, or nothing",
        after_help = "Run by the launcher mcp --install writes, not by hand. In a session someone opened it keeps that session's record, opening the state at its start, at its end, and otherwise at most once a minute. The record and each handler are worked on at the same time, and each waits at most 0.3 seconds for a database another process holds locked: then the record is left for the next event, and a handler that needs the store fails. In a session someone opened, a build that cannot open the state first hands over to the open run's own build, which it asks for at most once a minute while no build changes. When no build can open it, the session is told once that its guards that need the state do not work, and status counts it. In a lane's session with no handler (Factory::on_hook), no guard (Factory::guard) and no start line (Factory::start_line) registered it reads nothing and opens no state. With no handler, it reads each moment's input and, beside that record, opens the state only at a session's start, to tell the session the start lines, at a prompt that names an issue, if the factory has an issue lane and tells of its issues (Factory::tells_of_named_issues), where a background fetch of the default branch is due or has moved it (Factory::fetches_the_branch_every), and for a tool call that a guard answers, fails on or has to look at the state for. A guard that fails, panics or is not done when the time for the moment is up lets the call through, and the others are still heard. After five such calls in a row it is left out for ten minutes in every session, and then tried again. A guard or a handler that failed only because its build cannot open the state is not left out for it, and works again at the next call a build that can open it answers. status lists each that broke in the last day. In a session someone opened, a guard's refusal ends with a code for guards allow. In such a session, if its app has told of tool calls only after them, never before one, the guards judge each call then, and the answer says that it ran, what it did or may have done and how to undo it (Guard::after_the_call). Each event about a tool call is noted for its session, which is how the tool server knows whether guards run there. Input it cannot read, as when an update of the app renamed a field, is counted under the app's name, which status lists too. A handler that fails, input it cannot read and a state directory it cannot open are said on stderr and never refuse a call: it exits 0, and only the refusal of a guard or a handler refuses. An argument it does not know exits 2, which an agent app takes as a refusal, so an app is only ever pointed at the launcher. An event that Copilot CLI or Cursor sent through the .claude/settings.json is known by its fields and answered in that app's form, unless Cursor has wf's hooks in a .cursor/hooks.json of its own, which answers it already. What the app has no form for, such as a line for the person in Cursor, is left out and logged as hook.untold, once a session for each kind and moment."
    )]
    Hook(HookArgs),
    #[command(
        hide = true,
        name = GIT_HOOK,
        about = "Answer git's pre-commit or pre-push hook: ask the guards that are about a commit or a push, with the facts taken from git, and at a commit look up which checks the staged files call for have no pass on exactly them",
        after_help = "Run by the hooks guards install-git-hooks writes, not by hand. It exits 77 to refuse and 0 to let git go on, which it also does when it cannot look, so the hook takes any other exit status for a build that cannot answer.\n\nThe checks are those of Factory::operator_check that cover a file the index changes against HEAD. It starts none: it looks for a pass on the tree of the index. What is missing is a warning, or a refusal with Factory::refuses_commits_left_unchecked. Commits of wf itself and commits in a unit's work tree are left to that unit's own checks. When the state cannot be opened, or the lookup takes over two seconds, the commit goes on after one line that says why, as it does when the factory reads a wf.toml that cannot be used."
    )]
    GitHook(GitHookArgs),
    #[command(
        hide = true,
        name = crate::branch_fetch::FETCH_BRANCH,
        about = "Fetch the factory's default branch and note when, for the sessions people have open",
        after_help = "Started by the hooks of a factory with Factory::fetches_the_branch_every, not by hand. It moves the branch's remote-tracking ref and nothing in the checkout, asks nobody for a password, gives up after two minutes, and does nothing while another one runs in the same repository."
    )]
    FetchBranch,
    #[command(
        hide = true,
        name = crate::session_end::COPY_CALLS,
        about = "Copy the calls of a session someone opened into the log, once its tool server has ended or changed over",
        after_help = "Started by the session's tool server, not by hand. Once that server has ended, it first stops the jobs the server was still starting. It outlives that server and holds none of its locks, so the server can end at once and the next one can serve the session while a long transcript is still read."
    )]
    CopyCalls {
        #[arg(value_parser = parsers::calls_left, help = "What is left to copy, as JSON")]
        left: crate::session_end::CallsLeft,
    },
    #[command(hide = true, name = crate::up::DESCRIBE_FOR_UP)]
    DescribeForUp,
    #[command(hide = true, name = crate::new_tests::IN_A_COPY)]
    NewTestsInACopy {
        #[arg(long, help = "The commit the copy's changes are counted from")]
        base: String,
        #[arg(
            long,
            help = "Which files count as tests, in place of the tools' defaults"
        )]
        test_files: Vec<String>,
        #[arg(last = true, required = true, help = "The command that runs the tests")]
        command: Vec<std::ffi::OsString>,
    },
    #[command(
        hide = true,
        name = crate::asked_review::SUBMIT_REVIEW,
        about = "Hand in the verdict of a review a session asked for",
        after_help = "Run once by the reviewer that ask_review starts, with the words its prompt gives, not by hand. It reads WF_STATE_DIR, which the harness sets."
    )]
    SubmitReview(crate::asked_review::SubmitReviewArgs),
    #[command(
        hide = true,
        name = crate::own_build::COMMAND,
        about = "Build the main checkout's committed code in a work tree of its own and put it where that checkout's build lies, once it has opened the state",
        after_help = "Run by the job a tool server starts where the factory asks for it with Factory::keeps_its_build_current, not by hand."
    )]
    BuildItself,
    #[command(
        hide = true,
        name = STAND_IN,
        about = "Say on one line that this build runs a command in place of a checkout that does not compile, or fail when the command needs the checkout's own code or this build cannot open the state",
        after_help = "Asked by the shim install writes, not by hand. It changes nothing."
    )]
    StandIn(StandInArgs),
    #[command(
        hide = true,
        name = FOR_ITS_RUN,
        about = "Say on one line that this build, which the open run is on, runs a command in place of a checkout whose build could not open the state, or fail when it does not",
        after_help = "Asked by the shim install writes before it builds the checkout, not by hand. It changes nothing."
    )]
    AnswersForItsRun(StandInArgs),
    #[command(flatten)]
    Wf(Command),
}

#[derive(Debug, Subcommand)]
pub enum Command {
    #[command(about = "Add, claim, hand back and look at units", subcommand)]
    Tracker(TrackerCommand),
    #[command(
        about = "Search units, their notes, reports and review findings, and questions for words, and say where each match is",
        after_help = "One line for each unit or question, whatever the number of its texts that match: TEXTS counts them, and WHERE and TEXT are of the one with the most of the words. Those with more of the words come first, then the newer. Capitals and the order of the words do not matter, and a word of three letters or more also finds longer words that start with it. Reports are what sessions and reviews handed in. Job output, the log and GitHub are not searched."
    )]
    Find {
        #[arg(
            required = true,
            value_name = "WORDS",
            help = "The words to look for; a match needs only one of them"
        )]
        words: Vec<String>,
        #[arg(
            long = "in",
            value_name = "PLACE",
            value_parser = parse_place,
            help = "Search only one place: title, key, body, report, finding, note (which holds the reasons too) or question; the first six are of units"
        )]
        place: Option<tracker::Place>,
    },
    #[command(
        about = "Show logged events, oldest first, or run one read-only SQL query on the log",
        after_help = "The log is log.db in the state directory; --sql also sees the state, whose tables are named as in state.unit and state.job. log --tables prints every table and view of both with its columns.\n\nTimes are in microseconds in the log and in milliseconds in the state, except state.job_memory.minute, which is in minutes. Two functions of --sql know all three:\n- local_time(at) gives any of them as local text.\n- ago('2h') gives the time that long ago, in the unit of the tables the query reads: log --sql \"SELECT local_time(at), name FROM event WHERE at >= ago('2h')\". A query whose tables hold more than one unit says which: ago('2h', 'us') for the log, ago('2h', 'ms') for the state, ago('2h', 'min') for state.job_memory.\n\nThe log is not fit to share: known forms of passwords and tokens are hidden in logged calls, but a secret of another form or in odd quoting stays, and so do prompts and paths."
    )]
    Log(LogAsked),
    #[command(
        about = format!("Run commands detached under {} and follow them to their end", crate::job::runner_in_use()),
        after_help = "One heavy command: job run -- COMMAND waits for room and for the end, and exits with its code.\n\nStarting many jobs:\n- Run one before many: one run gives its peak, its time and whether it ends at all (wf job show).\n- Name the need from a peak you measured (wf job earlier -- COMMAND finds those of earlier runs), or guess and say so. Never copy the cap or another command's number. wf replaces it with what the job shows after the settle time.\n- wf fills memory, not cores. After a fan-out has run past its settle time, read wf job room: idle cores with nothing waiting mean wider or more jobs are yours to start.\n- Let wf wait: job start --wait 8h starts each job as soon as it has room. Never write a loop around start, or a default need for one.\n- A job refused or waiting despite enough available memory and no memory pressure is a fault to fix then.\n- Work every job repeats is one job of its own, whose result the others read, and a result that depends only on its inputs is kept in the cache, so the next run copies it rather than running again (cache --help).\n- wf counts one machine.",
        subcommand
    )]
    Job(JobCommand),
    #[command(
        about = "End a session or a review the harness started: record how it ended, then stop",
        after_help = "A session runs this once, as its last command, with done, cant, needs or hands-back; a review with pass or fix. It reads WF_UNIT, WF_ATTEMPT, WF_EFFECT and WF_STATE_DIR, which the harness sets; a second run replaces the first. The harness commits the work tree after a done."
    )]
    Submit {
        #[arg(long, value_enum, help = "How the session or review ended")]
        outcome: SubmitOutcome,
        #[arg(
            long,
            required_unless_present = "finding",
            help = "What was done, why it cannot be done, the question for the operator, why to try later, or what the review checked. A fix gives its findings instead"
        )]
        report: Option<String>,
        #[arg(
            long,
            value_name = "KIND: TEXT",
            conflicts_with = "report",
            help = "A finding of a review that ends with fix, once for each: where, what is wrong, and why. KIND is new, still_open (an earlier review asked for it), asked_for or further"
        )]
        finding: Vec<lane::Finding>,
        #[arg(long, env = "WF_UNIT", hide = true)]
        unit: Option<i64>,
        #[arg(long, env = "WF_ATTEMPT", hide = true)]
        attempt: Option<u32>,
        #[arg(long, env = "WF_EFFECT", hide = true)]
        effect: Option<i64>,
    },
    #[command(
        about = "Read the log for what sessions spend their calls on, to decide which tools and inputs to build",
        subcommand
    )]
    Report(ReportCommand),
    #[command(
        about = "List the latest verdict of each check at a commit",
        after_help = "Reads the check_run view of state.db: every check a unit's gate, a landing or a measurement ran. For each check it shows the newest pass or fail at the commit, or else at its newest ancestor that has one, and says which commit that was. A verdict of the command the check last ran also counts at every commit with the same files, and the commit it ran on is named; a check with `reads` counts only at the commits it judged. A run that gave no verdict, such as one that could not start, never stands in for a pass or a fail: when one ran on a newer commit than the verdict shown, or later on the same commit, the line says so and --json gives it as `no_verdict_since`. A check with only such runs is listed as no verdict, with a null `verdict` in --json and the newest such run in its other fields. The stack lander's gates come from the jobs it ran on this machine and are listed apart, under its name and by command, or as `stack_gates` in --json: for each command the newest pass or fail at the commit, at its newest ancestor that has one, or on the same files, with `stands_for` in --json naming the checks the factory declares it the same as. A stack gate never stands in for a check of a unit here, and one that gave no verdict is not listed. The checks run with no unit, by run-check or by a session with the tool run_check, are listed apart too, or as `owner_checks` in --json: for each check and command the newest pass or fail on exactly the files of the commit, or of its newest ancestor that has one. A run on one target of a check has a command of its own and never stands in for the whole check. A run on files no commit holds yet is not listed: needed-checks and verified show it. `none since` is left out beside a check when a stack gate, or a run of that check with no unit, judged a later commit. Run it inside the factory's git checkout."
    )]
    Checks(ChecksAsked),
    #[command(
        about = "List the checks a repository already has in its package.json scripts, make targets, just recipes, cargo aliases and pyproject.toml tools, the usual ones for Go, CMake and Python where nothing states them, which of them its contributor guides recommend or discourage, and what its GitHub workflows run on a pull request, before it has any factory",
        after_help = "It runs none of them, needs no factory and leaves no state directory behind. It reads the files git tracks and the new ones git does not ignore, and none under node_modules, target or a submodule.\n\nOther people's code kept in the repository is left out too: paths .gitattributes marks linguist-vendored or linguist-generated, and a folder below the top that holds a licence, a readme and a CI folder such as .github side by side. Each folder left out is named with the reason and its number of files. --include FOLDER reads one whole again and --exclude FOLDER leaves one out, for this one call. For every command that reads this list, write it in .gitattributes: `FOLDER/** linguist-vendored` leaves a folder out, and `FOLDER -linguist-vendored` keeps a project of its own in. Tracked files that are not on disk, as in a sparse checkout, are skipped and counted.\n\nKIND is format, lint, types, tests, build or cannot tell, and FROM says what it was read from: the name, the tools the command runs, or the scripts it calls. A script that deploys, publishes, installs or starts a server, itself or through one it calls, is listed apart as not a check. That is read from the text of the command alone, so look at a script before you run it: what a program it starts does is not seen. For pyproject.toml the command is the usual one for each tool that has a section.\n\nAfter these come commands that no script, recipe or tool section of the repository states: FROM says convention and names the file that implies them, and in the JSON from.by is convention. A go.mod gives go vet ./... and go test ./..., each test preset of a CMakePresets.json that is neither hidden nor disabled on this system gives ctest --preset, and Python files in a tests folder beside a pyproject.toml give pytest, started as the lock file says. One that a script, recipe or tool section listed as a check already runs is left out, and one that a guide names too is listed once, with what the guide says of it. A CMake project with no such preset gives no command, and what is missing is named.\n\nCommands also come from the guides: AGENTS.md, CLAUDE.md, CONTRIBUTING.md and README.md in any folder, and the markdown files of the repository that these link to or import. They are read from code spans and shell blocks. A command is discouraged where the words of its own sentence forbid it, such as never, do not, avoid or instead of, and recommended where the sentence tells everyone to run or use it. For a line of a shell block that is its comment, or the sentence before the block if it ends with a colon. The sentence is quoted. What the words do not settle, such as a request with a condition (if asked, when it fails) or a sentence with only in it, is listed without a mark, and no model reads the text. FILE names every source of a command. One that a script, target or recipe consists of counts as that script, unless the guides recommend one of the two and discourage the other, and one with further arguments is a command of its own. A name in a code span that is a single word counts as a command only after run, or where it is forbidden or asked for beside a program the repository runs. A file, a setting or a function does not count. With --json each command has advice, and under guides the file, the line and the sentence of each place.\n\nThe jobs of .github/workflows that run on a pull request follow, each under the name GitHub shows, with its triggers and path filters, its runners and the values of its matrix. A workflow without a pull request trigger is listed when it runs on a push to any branch. An `if:` that the file alone settles is applied, and any other is shown in its own words. RUNS HERE is no when a step reads a secret, needs another system, uses an action, or reads the output of an earlier step, a variable an earlier step wrote to $GITHUB_ENV or a value only GitHub has. It is cannot tell when such a secret, output or value is set around the step but its command does not name it, when an earlier step wrote variables to $GITHUB_ENV whose names cannot be read, when the job has services or a container, or when the runner's labels name no system. CALLS names the scripts of the first list that a step runs, with any value of its matrix. A command of a step that a guide recommends or discourages is named below the steps with the sentence. A reusable workflow of the same repository is followed, and one from elsewhere is only named.\n\nA file that does not parse is named with its error."
    )]
    RepoChecks(RepoChecksAsked),
    #[command(
        about = "Try commands repo-checks lists once each in a clean work tree, and print the lines of Rust that declare those that work as a factory's checks",
        after_help = crate::try_checks::HELP.as_str()
    )]
    TryChecks(TryChecksAsked),
    #[command(
        about = "Propose checks, jobs and guides from this repository's commands and documents, and write those a person accepts. Or use a harness here without committing or changing any of its files, and share it later",
        after_help = crate::setup::HELP.as_str()
    )]
    Setup(SetupAsked),
    #[command(
        about = "Write wf.sh at the top of this checkout: a script to commit that fetches the wf this repository pins, checks it and runs it",
        after_help = "It pins the release whose SHA256SUMS it is given: its version, and the checksum of its archive for each system. Commit wf.sh, and `sh wf.sh COMMAND` runs that wf for everyone who clones the repository, on Linux and macOS, with nothing installed by hand.\n\nThe first run on a machine fetches the archive from the project's releases into ~/.cache/wf, or wf in $XDG_CACHE_HOME, and later runs fetch nothing. An archive with another checksum than the one in wf.sh is refused, and nothing of it is unpacked or started. `sh wf.sh get` installs without starting wf. To install a copy by hand, run `sh wf.sh get FILE` with the archive for this system. To fetch from a mirror, set WF_RELEASES to an https: or file: address with vVERSION/wf-VERSION-SYSTEM.tar.gz under it. A file: folder can also hold the archives directly. curl uses its usual proxy variables such as HTTPS_PROXY and NO_PROXY.\n\nFor a shared server, copy the wf entry this command prints into .mcp.json. It looks for wf.sh in the current checkout and then each superproject, and runs the first it finds with mcp. The server fetches nothing. Without the program it answers the app itself and names `sh wf.sh get`.\n\nGiven another release, it writes its own wf.sh again. A wf.sh it did not write is left. With a wf.toml beside it, `sh wf.sh update` moves wf.sh to a newer release. It needs no factory and leaves no state directory behind."
    )]
    WriteLauncher(WriteLauncherAsked),
    #[command(
        about = "Write a Rust factory beside this repository's wf.toml, in harness/, which reads the file and is the repository's own command, with room for commands, programs and tools of its own",
        after_help = "The crate reads the checks, jobs, tools and guards of wf.toml each time it starts. The line guides = true above the tables enables the repository's guides. Edits to wf.toml need no build. What the file cannot hold goes into harness/src/main.rs: the project's own commands, a program that works units, a tool, lanes.\n\nNAME is a command of this repository's own. Give each script that people or agents run by hand a command of it with Factory::command, so that NAME render stands beside NAME run-check and NAME --help lists both. A check named in both places is refused at start.\n\nThe crate is a workspace of its own, so a Cargo workspace around it is neither changed nor used, and it takes wf and guides from the commit this wf was built from. The wf server of .mcp.json starts the crate from then on, through harness/mcp.sh. The state directory is not touched, so earlier runs of checks and jobs stay on record.\n\nNothing is built or fetched, so a commit that only this machine has is pinned like any other, and nobody else can build the crate then. The answer names the source and the commit, a command that checks with an empty cargo cache that others can fetch it, and how to mend the pin and keep your changes if they cannot. Run that check before you commit. The answer also names the two commands to run next. Nothing is written if harness/ is there, if .mcp.json has changes that are not committed, or if its wf server starts something else than wf."
    )]
    WriteCrate(WriteCrateAsked),
    #[command(
        about = "Say what wf has put into this repository and on this machine for it, by kind and size, and take it out again with --yes",
        after_help = "Without --yes it only looks. With --machine it reads the same list as status --machine, names the repositories that still use wf and gives a remove command for each. It leaves their checkouts and state directories alone. An open run, a live session server or state it cannot check stops removal. With --machine --yes it removes the listed services, factory commands, programs fetched by wf.sh, cached build digests, machine settings, usage and GitHub readings, private server entries, trust records and the list itself.\n\nWithout --machine, with --yes these go: wf's entries and hooks in the settings of agent apps, its launchers, the git hooks it wrote, its services, the work trees, branches of units and refs it made, its command in ~/.local/bin, what setup --private put into your own settings, and last the state directory with everything in it, the log, the build cache and a private wf.toml included.\n\nA settings file nobody changed since mcp --install gets back the bytes it had before, and one that install made is deleted. In a file that changed since, only wf's own lines are taken out, and it is deleted only if nothing else is left in it. A server named wf that wf did not write stays. It edits the main checkout and the one it is run in, and commits nothing.\n\nThe factory's crate, its guides and wf.toml are your own work, so they stay unless --with-harness is given, which refuses while any of it is not committed.\n\nWork that is nowhere else stops it, and then nothing at all is removed: an open run, a unit somebody holds, a running job, a branch with commits on no other branch, changes in a work tree that are not committed, a work tree that git does not list, and a copy the kept guard made of work a git command discarded. The answer names each. Commits that landed are no such work, even squashed. --yes does not override that. For a branch, a work tree or a copy --discard NAME does, one name at a time; the rest has to end first.\n\nWithout --machine, this machine's limits, the wf that sh wf.sh fetched and every other repository stay as they are."
    )]
    Remove(RemoveAsked),
    #[command(
        about = "Keep the result of a slow step whose output depends only on its inputs, and see what the cache holds",
        after_help = "For a step that takes minutes and gives the same output for the same inputs: an analysis, a generated dataset, a model's output. A factory's own code calls it: Cache::open on the state directory, then a key from what the step reads (file for content wf hashes, value for what the code states, depends_on for another entry's key, depends_on_copy for a folder holding a copy of one, sees for a path by name), then entry, which is a hit to copy_to a folder or a miss whose writer runs the step and commits the folder. get_or_build does both in one call. The folder is the cache's: copy_to and get_or_build empty it and leave exactly the entry there, with a .wf-cache-entry file naming its key, and refuse a folder holding other files. wf makes the key itself, and an entry promises only what was declared. One process writes a key at a time and the others wait; a writer that dies hands the key and its scratch folder to the next. The example factory examples/cache-factory in the wfactory repository shows it. status shows the keys being written and who waits on them, and names commands started as jobs that succeeded several times in a day, long, with one command line, which are worth caching.",
        subcommand
    )]
    Cache(CacheCommand),
    #[command(
        about = "Make a folder for scripts, downloads and notes that belong in no commit, and list those there are",
        after_help = "scratch new NAME is for files only the agent that asks needs: no two calls get the same folder, so two helpers of one session never open each other's files. scratch shared NAME is for what a later session in the same checkout is to find. Both print the path alone, as in dir=$(scratch new calls) with the factory's command before scratch.\n\nThe folders lie in the state directory, outside git. Each time a tool server starts, a new folder is removed once nothing in it has changed for 7 days, and a shared one after 30. Asking for a shared folder's path counts as a change. A link in a folder goes, and what it points at stays. status --disk counts what they hold.",
        subcommand
    )]
    Scratch(ScratchCommand),
    #[command(
        about = "Print what a factory's author must know and do when moving to this wf build, oldest first",
        after_help = "Before moving the factory to a newer wf, read the change note number at the end of what the old build's --version prints. Then ask the new build for the notes after it. A build whose --version names no change note is older than the first note: pass 0. Read them even when the factory still compiles: a rule that changed without a type shows up only there."
    )]
    Changes {
        #[arg(
            long,
            value_name = "NUMBER",
            help = "Print only the notes after this one, the latest the old build has"
        )]
        after: u32,
    },
    #[command(
        about = "Show or change the limits all factories on this machine share: the memory kept back and how many jobs each slot admits",
        subcommand
    )]
    Machine(MachineCommand),
    #[command(about = "Print every state machine as a mermaid stateDiagram-v2")]
    Machines,
    #[command(about = "Print the state directory this invocation resolves to")]
    StateDir,
    #[command(
        hide = true,
        name = ANSWER_UPDATE,
        about = "Say what changes for a repository that moves to this wf: the notes, the launcher and the harness file as this wf reads it",
        after_help = "Started by the update of the wf a repository pins now, not by hand. It prints one JSON object and writes nothing."
    )]
    AnswerUpdate(AnswerUpdateAsked),
    #[command(
        hide = true,
        name = os::SUPERVISE_JOB,
        about = "Run one job without systemd, end it at its limit or when it is asked to stop, and record how it ended",
        after_help = "Started by wf, not by hand: it reads what to run on stdin and answers on stdout once the command runs or could not. It opens no factory state."
    )]
    SuperviseJob {
        #[arg(help = "The folder that holds the job's record")]
        folder: std::path::PathBuf,
        #[arg(
            long,
            help = "Supervise the job here instead of in a process left on its own"
        )]
        detached: bool,
    },
    #[command(
        hide = true,
        name = crate::job::HOLD_FOR_PROCESS,
        about = "Run until a process ends, as the job of a hold",
        after_help = "Started by job hold, not by hand."
    )]
    HoldForProcess {
        #[arg(help = "The id of the process that holds the slot")]
        process: u32,
        #[arg(
            help = "When the hold was asked for, in milliseconds since 1970: a process with that id that started later is another one"
        )]
        since_ms: i64,
    },
}

impl Command {
    pub fn by_picks_what_is_listed(&self) -> bool {
        matches!(self, Command::Report(ReportCommand::Decisions(_)))
    }

    pub fn owner_act(&self) -> Option<OwnerAct<'_>> {
        match self {
            Command::Tracker(tracker) => tracker.owner_act(),
            Command::Machine(machine) => machine.owner_act(),
            _ => None,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Command::Tracker(tracker) => tracker.name(),
            Command::Find { .. } => "find",
            Command::Log(_) => "log",
            Command::Job(job) => job.name(),
            Command::Report(report) => report.name(),
            Command::Submit { .. } => "submit",
            Command::Checks(_) => "checks",
            Command::RepoChecks(_) => "repo-checks",
            Command::TryChecks(_) => "try-checks",
            Command::WriteLauncher(_) => "write-launcher",
            Command::Setup(_) => "setup",
            Command::WriteCrate(_) => "write-crate",
            Command::Remove(_) => "remove",
            Command::Cache(CacheCommand::List) => "cache list",
            Command::Cache(CacheCommand::Why { .. }) => "cache why",
            Command::Scratch(scratch) => scratch.name(),
            Command::Changes { .. } => "changes",
            Command::Machine(machine) => machine.name(),
            Command::Machines => "machines",
            Command::StateDir => "state-dir",
            Command::AnswerUpdate(_) => ANSWER_UPDATE,
            Command::SuperviseJob { .. } => os::SUPERVISE_JOB,
            Command::HoldForProcess { .. } => crate::job::HOLD_FOR_PROCESS,
        }
    }
}

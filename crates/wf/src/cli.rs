use std::path::PathBuf;
use std::str::FromStr;

use clap::{Args, Parser, Subcommand};
use jiff::SignedDuration;
use machines::job;
use machines::unit::State;
use strum::IntoEnumIterator;
use tracker::{Acting, LabelChange, OWNER_ACTOR, On, OwnerAction, QuestionOption, QuestionRef};

use crate::logging::Verbosity;

fn version() -> String {
    format!(
        "wfactory {} (store schema {})",
        store::WFACTORY_REV,
        store::SCHEMA_VERSION
    )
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
    about = "wfactory 2: a queue of units that agents claim, work and hand back"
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
            let by = self.global.by.as_deref().unwrap_or(OWNER_ACTOR);
            return Ok(Acting::new(by, note)?);
        }
        self.global.acting(self.command.owner_act())
    }
}

impl FactoryCommand {
    pub fn owner_act(&self) -> Option<OwnerAct<'_>> {
        let (action, note) = match self {
            FactoryCommand::Up(args) if args.back => (OwnerAction::MoveBack, &args.note),
            FactoryCommand::Up(args) => (OwnerAction::Up, &args.note),
            FactoryCommand::Resize { note, .. } => (OwnerAction::Resize, note),
            FactoryCommand::Down(args) => (OwnerAction::Down, &args.note),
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
        after_help = "Run one, on one machine: pull requests from every machine's lanes land through it, and a second one started elsewhere can only push what its own gate passed. `up --stack-lander` on that machine has the run keep it: it is started again when it dies, moves to the run's wf build between gates, and ends with the run. To run it without a run, start it inside the factory's git checkout, by hand or as `job start -- <factory> stack-lander`, which outlives the terminal; interrupt it, or `job stop ID`, to stop it. Started again, it reads what is left from GitHub and git. One run by hand moves onto a new wf build only when it is stopped and started again.\n\nIt takes open pull requests from this repository's wf/ branches that are not drafts, whose head the factory's gate status passed and on which no check failed, lowest number first. One that conflicts with the branch or with those under it is left out until a later round. When the gate fails, it tries each half in turn. One that fails alone is gated once more, and if it fails again it gets the gate's output as a comment and a failed wf/stack-lander status, which wakes its unit to fix it. When the commit it was merged onto fails the gate by itself, it is not sent back: only a pull request that mends the branch lands, and the next round gates the branch again, and once more each that has failed only once. One that gets no verdict alone, such as one killed for memory, is set apart so the rest land. When the branch moved while the gate ran, it pushes nothing and starts over. The gate is a job, admitted by the memory and slots its check names. Prints what a round did when it differs from the last."
    )]
    StackLander(StackLanderArgs),
    #[command(
        about = "Serve a session's tools over MCP on stdin and stdout: a lane's session gets its unit's, a session the owner started gets the factory's ground rules, the tools that need no unit, and take, which claims a unit for the session and runs its program there",
        after_help = "Not run by hand, except with --install. A lane's session starts it from its --mcp-config with WF_UNIT, WF_ATTEMPT, WF_EFFECT and WF_STATE_DIR set, and gets that one unit's submit, checks, inputs and jobs. Started with none of the first three set, it serves a session the owner started in the repo: wf's ground rules and the factory's in its instructions, past_answers, the factory's jobs and its tools that need no unit. Started with only some, it refuses.\n\nWith --install it serves nothing: it adds the server to the .mcp.json at the top of the checkout it runs in, under the name wf, so the tools are named mcp__wf__<tool> as in a lane's session. It also writes the launcher that entry starts, mcp.sh beside the factory's manifest. The launcher starts a build that is there and can open the state: this checkout's release build, else the main checkout's, else a run's copy. When that build's code differs from the checkout's, the server's instructions say so. Neither file names a path of this machine. It changes only the wf entry, keeps the other servers and the order of keys, and writes the file back indented by two spaces; if both files are already what it would write, it changes nothing and says so. Commit both. Claude Code and T3 Code start the server when a session starts in the repo. With no build at all, as in a fresh clone, the launcher builds one, which may outlast the client's wait for the server: the build goes on, and the next session finds it. A session started before the file changed does not see the change. status says, and a lane says when it starts, when the entry or the launcher is missing or another one."
    )]
    Mcp(McpArgs),
    #[command(
        about = "Put the factory's command on the PATH: a shim at ~/.local/bin/<factory> that builds and runs the factory from the checkout you run it in",
        after_help = "The shim runs cargo run --release on the factory's manifest at the top of the git checkout you stand in, main or any worktree, so it runs that checkout's factory and is never stale; the first run in a checkout builds it. Outside a checkout of the factory's repo it fails and says so. install refuses to replace a file at that path that is not this factory's shim, and says when ~/.local/bin is not on the PATH. The factory says how it is built with .built_from(manifest, binary); its name is the command's. Run up from the main checkout: the lanes work the main checkout and keep the wf build up ran from. The shim tells the factory which checkout it built from in WF_BUILT_FROM, so up refuses a worktree's build wherever cargo puts it. Run install again to give an older shim this."
    )]
    Install,
    #[command(
        subcommand,
        about = "The factory's scheduled functions: list them with when each last ran, or run one now"
    )]
    Schedule(ScheduleCommand),
    #[command(
        about = "Start a run, or move it onto the installed wf build: lanes and a lander kept running by a service of their own until a stop time",
        after_help = "Opens the run and starts the factory's keeper, a user service that starts lane-1 to lane-N and the lander, starts again any that die, and comes back after a reboot. The keeper, lanes and landers start from a copy of this factory in the state directory. Rebuilding in the checkout leaves the run on its wf build until you run up again. A lane or lander that dies twice within ten minutes of starting is left down, and the keeper tries it again after ten minutes, then after twice as long each time up to two hours, until the stop time; status says why it is down and when the next try is. One whose file could not be read stays down until up. Lanes stop claiming at the stop time, and claim no unit they are not expected to finish by it. Sessions still running then get the grace period, after which the keeper stops them: their work is kept on the unit's branch and the attempt does not count. While a unit waits, a lane stays up through the grace period and works it if its wait ends. On a run already open, up changes its lanes, stop time, labels or grace in place, keeps what it is not given, and brings back lanes left down. Once the open run's stop time has passed, as after down, up takes it back: the stop time goes and the grace is 20m again, unless --until or --grace says otherwise. Run from a newly installed wf build, up moves the fleet onto it: the keeper starts again on that wf build, and stops and starts each lane and the lander from it; sessions keep running, and the lane that comes back picks its sessions up. A stack lander the run keeps is not stopped for a move: it ends itself once the gate it runs is through and what passed is pushed, and is then started from the new wf build. It waits for one started by hand on this machine to end. From the run's own wf build it restarts nothing. The settings of a run are the environment variables the factory passes to its lanes, kept in the keeper's service. On an open run, up refuses when one would change or go, unless --change-setting names it; the keeper then starts again, and each lane takes the change once it next starts. Run it inside the factory's git checkout."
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
        #[arg(long, default_value = "", help = "Why the number of lanes changes")]
        note: String,
    },
    #[command(
        about = "Owner: let whoever acts for you with --by do, in one run, what is otherwise yours alone, or list the grants",
        after_help = "Without a grant, --by with any name but owner may not drop a unit (drop), move the open run's stop time later or clear it (later-stop), or change its --only or --kind or add lanes past the ones its --kind named (wider-run). A grant holds until its run ends, and the next run starts with none. The owner.acted event of a command that used one names it. Refused under --by."
    )]
    Grant(GrantArgs),
    #[command(
        about = "Stop the run: lanes stop claiming now, and sessions still running and units still waiting get the grace period",
        after_help = "Sets the run's stop time to now. With --now, sessions still running are stopped at once, their work kept on the unit's branch and their attempt not counted. The keeper closes the run once no lane or lander is left, and news then says what the run left."
    )]
    Down(DownArgs),
    #[command(
        about = "Show how the factory is doing: what waits on the owner, whether the branch is broken, what runs, what waits and on what, and what landed",
        after_help = "In this order: open questions, each with every unit waiting on it up to the top; stuck units, each with why it is stuck, the cause and how many times in a row it stuck for it, every requeue and note since the first of those, and every unit waiting on it up to the top, those stuck for one machine-wide cause under their incident; free disk space at the state directory, listed under \"waits on the owner\" when less than the smaller of 10% and 20 GiB is free; how much disk the factory keeps, as status --disk last measured it; standing faults with a stable key, when each began and why; the commit since which the branch is broken and the checks that fail there; the open run, who attends it as overseer and until when they wait for news, or since when nobody does, and, when it keeps no stack lander, since when landing has stalled; each lane with the unit and step it is on and since when, the lander and the owner's sessions; how much work is takeable under the labels the run takes for how many running lanes that still claim, and when it runs out at the rate lanes claimed over the last six hours of the run, unless a lane takes from a tracker of its own; queued units waiting on a need, units whose session waits and on what, each lane waiting for disk space, memory or a slot to start a job and since when, and each lane paused for its provider's usage or outage or for its worker's missing program, why and until when, with the unit it holds or that it claims nothing, grouped by provider when the factory uses more than one, with a provider no lane waits for shown as free; the units landed since --since; and how many units are in each state. A lane ends its waits when it stops, and the keeper ends those of a lane that died; a lane run by hand and killed keeps showing its wait until it starts again. A pause is the lanes', so with no lane running nothing is paused; wf usage says what the plan has left.\n\nOnly --disk looks at the files the factory keeps. Without it, status shows the last reading and how old it is, or that there is none, and names the work trees made since. A reading covers the units' work trees, the trees kept between units, the stack lander's tree, cache entries, those not finished yet, and job output, each with its largest. It counts the space given to each file, ignored files included. A file with several hard links counts once, where it is met first in that order, and no symbolic link is followed. Files that share blocks as copy-on-write clones each count in full, so removing them can free less. What could not be read is counted apart, and its size is then given as \"at least\".\n\nWhen the repo's .mcp.json has no wf server, or one other than mcp --install writes, the first line says so.\n\nWhile GitHub refuses gh calls for its rate limit, a line near the top says since when, GitHub's words and until when no gh call is made. Every factory on the machine shares that wait in one file, ~/.local/state/wf/github.json (WF_GITHUB_FILE sets another): the first refusal waits a minute, each refusal that follows doubles the wait up to 8 minutes, and a spent hourly limit is waited out to its reset. A lane that takes GitHub issues, and a probe of a pull request, skip their calls until then; a call a unit's program makes waits where it is, up to 15 minutes, and an attempt that still ended on the rate limit does not count.\n\nWhen a gh call, a push or a fetch meets a server error, no connection or no answer within its time limit, the attempt it ends does not count, and a line says until when no lane on the machine takes work and no lander of wf's own queue lands. The stack lander does not wait. That wait is shared in github-outage.json beside the other file and grows the same way, from a minute up to 8. An attempt that began after the wait and got through ends it. It is also forgotten when no attempt begins within ten minutes of the wait.\n\nWith --json it prints one object with the fields mcp_json, on_another_build, github while GitHub refuses, github_outage while lanes wait out an outage, needs_the_owner, disk, disk_usage (reading is measured, not_measured or unknown; when measured, measured_at, age_seconds, not_measured with the work trees made since, and total, work_trees, other_trees, stack_lander_tree once there is one, cache_entries, unfinished_cache_entries and job_output, each with bytes, unread and unread_because), faults, broken_branch, run, attended (null if no overseer has attended the open run; else by, attended_at, waiting_until and unattended_since), lanes, lander, owner_sessions, waits, landed and counts."
    )]
    Status(StatusArgs),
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
        after_help = "Wake: a question asked (told once, with how many units wait on it), a unit stuck (units stuck for one machine-wide cause, each within 30 minutes of the one before, are one incident, and share an item that names those stuck since the last read), a unit stuck again for the cause it had before its latest requeue (in place of a unit stuck; in an incident, its unit is marked instead), the branch broken, a lane left down, the run ended (with each unit it left waiting and on what, and how many it left ready to land, stuck and queued), landing stalled (told once, by a run without a stack lander of its own, when finished pull requests have waited 45 minutes for one with none landed, and again only if it stalls again after one landed or none waited), every unit left waiting on the owner, and a finished pull request that conflicts with its base branch for the second time (told once per pull request, with the files in conflict both times, or those of either time if none were in both). Summary: units landed (by the lander or through their pull request), finished, refused or handed back, the branch mended, a session the usage limit ended, a session that has waited 30 minutes, lanes paused for their provider's usage or outage (lanes that paused since the last read until the same time for the same reason share one item) or because their worker's program is missing (told once for as long as it stays missing, in place of the units it handed back; when no lane has paused for it, the first unit handed back tells it), a requeue that worked (told once, at the unit's first hand-off, finish or landing after it, unless it got stuck first), and a test that passed only when run again alone in a passing gate (from a factory that keeps them, each test at most once a day). A factory can move a kind to the other tier. News is read from the state, never the log, so the same cursor gives the same news unless the state moved; a lane left down, the run's end, a pause, a flaky test and a pull request's second conflict are told once they are 5 seconds old.\n\nWith --upto, the state is read as it stood at that time: a question answered or withdrawn since counts as open, and a branch mended since as broken. A question or a break that began and ended between two readings is told by neither. What cannot be read as of then is listed last, or in the not_as_of field with --json, each with what: lane_left_down (with run, lane, at and why), a lane left down at that time and brought back since, probe_check (with unit, probe, arg and checked_at), whether a probe that a session told as waiting 30 minutes waits on had been checked by then, and what it said, since a probe keeps only its latest check and that came later, at checked_at, units_waiting, what each unit needs, read from the needs there are now, so how many units wait on a blocker may have differed, and draft_close (with units, those queued then after an earlier claim), whether a draft pull request that failed to close kept a unit from being claimed. A need or a failed close that came or went since can also add or hide the news that every unit left waits on the owner.\n\nThe last line, or the cursor field with --json, is the cursor to pass to the next news --after. With --json it prints one object with the fields after, cursor, woke and items; each item has kind, tier, at and says, and unit, title, question, waiting, run, lane, commit, lanes, until, cause, test, job, pull_request (its number), files (those in conflict) and requeued (the requeue's actor, at and note) where they apply. In place of unit and title, an incident's item has incident (its id, the same at every read), cause, units (each with unit, title and why, and stuck_again, the requeue it is stuck again after, if it is) and held_before (how many other units it held before). A wait ended because another overseer attends has superseded_by, their name, no items, and the cursor it was given."
    )]
    News(NewsArgs),
    #[command(
        about = "Show each provider's last reported usage and when its pause ends",
        after_help = "Factories on this machine share one reading per provider. Claude uses ~/.local/state/wf/usage.json (WF_USAGE_FILE sets another). Codex appends .codex to that path. Usage stays unknown until reported. A factory using one plan pauses before claiming or landing when less of its 5-hour window is left than pause_below (8% unless set). While it pauses, a lane still works a unit whose wait is over, up to its next session. A mixed factory waits before launching a worker on the affected plan. A new reading can end the wait before the reset. The week is shown, never acted on, unless the plan refuses sessions for it. A session the usage limit ended does not count as an attempt: its work is kept on the unit's branch and the unit goes back to the queue. When no reading says when the limit resets, lanes wait 30 minutes. A session its provider could not serve does not count either. That is one whose worker's final error says the provider is overloaded or cannot be reached, or a Codex session that did nothing but report reconnecting for 5 minutes, which wf then ends. Lanes on that provider wait a minute, twice as long after each further one in a row up to 30 minutes, until a session is served."
    )]
    Usage,
    #[command(hide = true)]
    Keep,
    #[command(flatten)]
    Wf(Command),
}

#[derive(Debug, Subcommand)]
pub enum ScheduleCommand {
    #[command(
        about = "List the factory's scheduled functions: each one's interval, when it last started and ended, and its last error",
        after_help = "A lane runs every due function, once each, before it looks for a unit, so what they find counts in its choice, and one between the polls of a wait. A function never run is due at once; after that, once its interval has passed since it last started and since it last ended. A run still going when its interval passes is stopped."
    )]
    List,
    #[command(
        about = "Run one scheduled function now, in this process, whether or not it is due",
        after_help = "Refused while a lane runs it, until that run ends or its interval passes. The run is recorded as a lane's is, so `schedule list` shows it."
    )]
    Run {
        #[arg(help = "The function's name, as `schedule list` shows it")]
        name: String,
        #[arg(long, hide = true)]
        taken: Option<u32>,
        #[arg(long, hide = true, requires = "taken")]
        lane: Option<u32>,
    },
}

#[derive(Debug, Args)]
pub struct UpArgs {
    #[arg(
        long,
        conflicts_with = "kind",
        help = "How many lanes to run; needed to start a run unless --kind is given, and changes an open one; a lane --kind never named takes the factory's first kind of lane"
    )]
    pub lanes: Option<u32>,
    #[arg(
        long,
        value_name = "KIND=N",
        value_parser = parse_kind_count,
        help = "Run N lanes of this kind of lane, such as issues=1; repeat for more kinds; together they say how many lanes run and which kind each is"
    )]
    pub kind: Vec<(String, u32)>,
    #[arg(long, value_parser = crate::up::parse_until, help = "When lanes stop claiming: a time of day such as 07:30, a date and time such as 2026-12-10T07:30, a length such as 8h, or none for no stop time; a new run has none, an open run keeps its own unless it has passed")]
    pub until: Option<crate::up::Until>,
    #[arg(
        long,
        value_name = "LABEL",
        value_parser = parse_only_label,
        help = "Lanes take only units carrying this label; repeat to take units carrying any of them; all takes units whatever their labels"
    )]
    pub only: Vec<String>,
    #[arg(long, value_parser = crate::up::parse_grace, help = "How long sessions still running at the stop time get to finish before they are stopped, such as 20m or 0s; 20m for a new run, and an open run keeps its own unless its stop time has passed")]
    pub grace: Option<SignedDuration>,
    #[arg(
        long,
        help = "Change nothing: list the settings that would change, then each unit in flight, landings included, and what this wf build does with it once the lanes and landers move onto it, whether it carries on, keeps its session, or is handed back to start over"
    )]
    pub dry_run: bool,
    #[arg(
        long,
        conflicts_with = "dry_run",
        help = "Go on even when this wf build or a changed setting hands units in flight back to start over or makes them diverge and go stuck, losing their sessions' work; without it, up stops and lists them"
    )]
    pub hand_back: bool,
    #[arg(
        long,
        value_name = "LENGTH",
        value_parser = crate::up::parse_when_quiet,
        conflicts_with_all = ["dry_run", "hand_back"],
        help = "Wait up to this long, such as 2h, until this wf build and any changed setting hand no unit in flight back and make none diverge, then move the lanes onto it; when the time or --until runs out first, up moves nothing and lists the units still in the way. A run that stops claiming during the wait, at its stop time or by down, stays stopped, and up moves nothing. A unit that waits for your answer is waited for too"
    )]
    pub when_quiet: Option<SignedDuration>,
    #[arg(
        long,
        value_name = "NAME",
        help = "Let this environment variable, which the factory passes to its lanes, change or go in the open run; repeat for more. Without it, up refuses when one would, and names it. PATH and HOME need none"
    )]
    pub change_setting: Vec<String>,
    #[arg(
        long,
        value_name = "true|false",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "true",
        help = "Keep the factory's stack lander with this run, which lands the finished pull requests of every machine: give it to one machine's run only, as a second would gate the same work again and land nothing ungated. A new run keeps none unless told; an open run keeps its answer, and =false hands the job to another machine once the gate running now is through"
    )]
    pub stack_lander: Option<bool>,
    #[arg(
        long,
        conflicts_with_all = ["lanes", "kind", "until", "only", "grace", "hand_back", "when_quiet", "change_setting", "stack_lander"],
        help = "Move the open run back to the wf build it was on before its last move, and to the store as it stood then, which status names. It stops the lanes, landers and every session started since, brings the kept store up to date from the branches, pull requests, issues and the store it replaces, and starts the lanes on the kept wf build. A unit that landed since is done, and one with work on its branch or a pull request goes on from there or is left stuck for you with the reason. The run keeps the lanes, stop time and settings it has now. The store it replaces is set aside in set-aside in the state directory. Cut off partway, run it again to finish. With --dry-run it changes nothing and lists each unit that changed since and what becomes of it"
    )]
    pub back: bool,
    #[arg(long, default_value = "", help = "Why the run starts or changes")]
    pub note: String,
}

#[derive(Debug, Args)]
pub struct StatusArgs {
    #[arg(long, value_parser = crate::status::parse_since, help = "Show what landed since this time: a date and time such as 2026-12-10T07:30, or a length such as 8h for that long ago; the open run's start, or the last run's, unless given")]
    pub since: Option<crate::status::Since>,
    #[arg(
        long,
        help = "Measure now how much disk the factory keeps, and keep the reading for later calls of status to show with its age; this looks at every file it keeps, so it takes longer the more there are"
    )]
    pub disk: bool,
}

#[derive(Debug, Args)]
pub struct NewsArgs {
    #[arg(long, value_parser = parse_cursor, help = "The cursor the last news printed; news since the open run's start, or since the beginning with no run open, unless given")]
    pub after: Option<tracker::Cursor>,
    #[arg(long, value_parser = crate::status::parse_wait, help = "Block up to this long, such as 30m, until something in the wake tier happens; return at once if something already has")]
    pub wait: Option<SignedDuration>,
    #[arg(long, value_name = "TIME", value_parser = crate::status::parse_upto, conflicts_with = "wait", help = "Show the news a reader would have been given at this time: a date and time such as 2026-12-10T07:30, or a length such as 8h for that long ago; without --after, since the start of the run open then")]
    pub upto: Option<crate::status::Since>,
    #[arg(long, value_name = "NAME", requires = "wait", value_parser = parse_overseer, help = "Wait as the run's overseer, the name given to `attend`, so status says until when you wait; returns at once, with superseded_by and no items, when another name attends")]
    pub attended_by: Option<String>,
}

fn parse_overseer(text: &str) -> Result<String, String> {
    if text.trim().is_empty() || text.chars().any(char::is_control) {
        return Err(format!(
            "{text:?} is not an overseer's name: give one line that is not blank, such as thread-7"
        ));
    }
    Ok(text.trim().to_owned())
}

fn parse_cursor(text: &str) -> Result<tracker::Cursor, String> {
    text.parse()
        .map_err(|error: tracker::Error| error.to_string())
}

#[derive(Debug, Args)]
pub struct GrantArgs {
    #[arg(
        required_unless_present = "list",
        requires = "action",
        help = "The id of the open run, as status shows it"
    )]
    pub run: Option<i64>,
    #[arg(
        value_parser = parse_grantable,
        requires = "note",
        help = "What to allow: drop, later-stop or wider-run"
    )]
    pub action: Option<tracker::Grantable>,
    #[arg(long, value_name = "WHY", help = "Why you allow it")]
    pub note: Option<String>,
    #[arg(
        long,
        conflicts_with_all = ["run", "action", "note"],
        help = "List every grant, with its run, when it was given and why"
    )]
    pub list: bool,
}

fn parse_grantable(text: &str) -> Result<tracker::Grantable, String> {
    text.parse().map_err(|_| {
        let actions: Vec<String> = tracker::Grantable::iter()
            .map(|action| action.to_string())
            .collect();
        format!(
            "{text:?} is not an action to grant: use one of {}",
            actions.join(", ")
        )
    })
}

#[derive(Debug, Args)]
pub struct DownArgs {
    #[arg(
        long,
        help = "Skip the grace period: stop sessions still running at once"
    )]
    pub now: bool,
    #[arg(long, default_value = "", help = "Why the run stops")]
    pub note: String,
}

#[derive(Debug, Args)]
pub struct McpArgs {
    #[arg(
        long,
        help = "Add or update the wf server in the .mcp.json at the top of this checkout, instead of serving"
    )]
    pub install: bool,
    #[arg(long, env = "WF_UNIT", hide = true)]
    pub unit: Option<i64>,
    #[arg(long, env = "WF_ATTEMPT", hide = true)]
    pub attempt: Option<u32>,
    #[arg(long, env = "WF_EFFECT", hide = true)]
    pub effect: Option<i64>,
}

#[derive(Debug, Args)]
pub struct LaneArgs {
    #[arg(
        long,
        help = "The lane's name: the holder of its claims; only one lane by a name runs at a time"
    )]
    pub name: String,
    #[arg(
        long,
        conflicts_with = "until_empty",
        help = "Work one unit, then stop"
    )]
    pub once: bool,
    #[arg(long, help = "Work until nothing is queued, then stop")]
    pub until_empty: bool,
    #[arg(long, value_parser = parse_duration, help = "How long to wait before looking again when nothing is queued, such as 5s or 1m [default: 5s, unless the factory sets another]. Lanes share a GitHub issue listing for one minute per gh program, repo and search. Set WF_FRESH_ISSUES to ask afresh each time. A take by key always asks afresh")]
    pub idle: Option<SignedDuration>,
    #[arg(
        long,
        value_name = "LABEL",
        value_parser = parse_label,
        help = "Claim and resume only units carrying this label; repeat to take units carrying any of them"
    )]
    pub only: Vec<String>,
    #[arg(
        long,
        value_name = "LABEL",
        value_parser = parse_label,
        help = "Never claim or resume a unit carrying this label; repeat for more"
    )]
    pub not: Vec<String>,
    #[arg(
        long,
        help = "Which of the factory's kinds of lane this is, which says what it takes next; the factory's first unless set, and a run's own kind for each lane comes first"
    )]
    pub kind: Option<String>,
    #[arg(long, hide = true)]
    pub run: Option<i64>,
}

impl LaneArgs {
    pub fn labels(&self) -> tracker::LabelFilter {
        tracker::LabelFilter {
            only: self.only.clone(),
            not: self.not.clone(),
        }
    }
}

#[derive(Debug, Args)]
pub struct LanderArgs {
    #[arg(
        long,
        conflicts_with = "until_empty",
        help = "Land one candidate, then stop"
    )]
    pub once: bool,
    #[arg(
        long,
        help = "Work until no unit is queued, being worked or waiting to land, then stop"
    )]
    pub until_empty: bool,
    #[arg(long, value_parser = parse_duration, help = "How long to wait before looking again when nothing waits to land, such as 5s or 1m [default: 5s, unless the factory sets another]")]
    pub idle: Option<SignedDuration>,
    #[arg(
        long,
        help = "The scope this lander lands, in a factory with scopes, which needs one lander per scope; a factory without scopes refuses it"
    )]
    pub scope: Option<String>,
}

#[derive(Debug, Args)]
pub struct StackLanderArgs {
    #[arg(
        long,
        help = "Make one round over the pull requests finished now, then stop"
    )]
    pub once: bool,
    #[arg(long, default_value = "1m", value_parser = parse_duration, help = "How long to wait before looking again after a round that landed nothing, such as 30s or 5m")]
    pub idle: SignedDuration,
    #[arg(long, default_value_t = lane::DEFAULT_MOST_STACKED, value_parser = parse_most, help = "How many pull requests one stack holds at most; a bad one among N costs about 2 log2 N more gate runs")]
    pub most: usize,
    #[arg(long, hide = true)]
    pub run: Option<i64>,
}

fn parse_most(text: &str) -> Result<usize, String> {
    text.parse()
        .ok()
        .filter(|most| *most > 0)
        .ok_or_else(|| format!("{text:?} is not a number of pull requests above 0"))
}

#[derive(Debug, Args)]
pub struct Global {
    #[arg(
        long,
        global = true,
        env = "WF_STATE_DIR",
        help = "Directory holding the state and the log; defaults to .wf at the top of the main git checkout, the same from any of its worktrees, else ./.wf"
    )]
    pub state_dir: Option<PathBuf>,
    #[arg(long, global = true, help = "Print one JSON value instead of text")]
    pub json: bool,
    #[arg(
        short,
        long,
        global = true,
        action = clap::ArgAction::Count,
        conflicts_with = "quiet",
        help = "Log more to stderr: -v for debug, -vv for trace"
    )]
    pub verbose: u8,
    #[arg(
        short,
        long,
        global = true,
        help = "Log only warnings and errors to stderr"
    )]
    pub quiet: bool,
    #[arg(
        long,
        global = true,
        value_name = "NAME",
        help = "Who runs an owner's command, owner when left out: the log names them, and anyone but owner must say why with --note"
    )]
    pub by: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnerAct<'a> {
    pub action: OwnerAction,
    pub note: &'a str,
}

impl Global {
    pub fn acting(&self, act: Option<OwnerAct<'_>>) -> anyhow::Result<Acting> {
        let by = self.by.as_deref().unwrap_or(OWNER_ACTOR);
        match act {
            Some(act) => Ok(Acting::new(by, act.note)?),
            None if by == OWNER_ACTOR => Ok(Acting::default()),
            None => anyhow::bail!(
                "this command does not record who runs it, so it takes no --by {by}: run it without --by, which is for {}",
                OwnerAction::iter()
                    .map(|action| action.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }

    pub fn verbosity(&self) -> Verbosity {
        Verbosity {
            verbose: self.verbose,
            quiet: self.quiet,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum Command {
    #[command(about = "Add, claim, hand back and look at units", subcommand)]
    Tracker(TrackerCommand),
    #[command(
        about = "Show logged events, oldest first, or run one read-only SQL query on the log",
        after_help = "The log is log.db in the state directory, with tables span and event and views transition and command; --sql also sees the state as state.unit, state.job, state.transition and state.meta."
    )]
    Log {
        #[arg(
            long,
            help = "Only events with this name, such as transition or cmd.end"
        )]
        name: Option<String>,
        #[arg(
            long,
            help = "Only events about this unit id: its transitions, and events carrying it or logged inside a span that carries it"
        )]
        unit: Option<i64>,
        #[arg(long, help = "Only events about this job id")]
        job: Option<i64>,
        #[arg(long, value_parser = parse_duration, help = "Only events this recent, such as 90s, 30m or 2h")]
        since: Option<SignedDuration>,
        #[arg(
            long,
            help = "Only events at this level or more severe: trace, debug, info, warn or error"
        )]
        level: Option<tracing::Level>,
        #[arg(
            long,
            default_value_t = 50,
            help = "Show at most this many of the newest matching events"
        )]
        limit: u32,
        #[arg(long, conflicts_with_all = ["name", "unit", "job", "since", "level"], help = "Run this one query instead, read-only, and print its rows")]
        sql: Option<String>,
    },
    #[command(
        about = "Run commands detached under systemd and follow them to their end",
        after_help = "Starting many jobs:\n- Run one before many: one run gives its peak, its time and whether it ends at all (wf job show).\n- Name the need from a peak you measured, or guess and say so. Never copy the cap or another command's number. wf replaces it with what the job shows after the settle time.\n- wf fills memory, not cores. After a fan-out has run past its settle time, read wf job room: idle cores with nothing waiting mean wider or more jobs are yours to start.\n- Let wf wait: job start --wait 8h starts each job as soon as it has room. Never write a loop around start, or a default need for one.\n- A job refused or waiting while memory is available is a fault to fix then, not a status to report.\n- Work every job repeats is one job of its own, whose result the others read, and a result that depends only on its inputs is kept in the cache, so the next run copies it rather than running again (cache --help).\n- wf counts one machine.",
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
            help = "What was done, why it cannot be done, the question for the owner, why to try later, what the review checked, or its findings"
        )]
        report: String,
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
        after_help = "Reads the check_run view of state.db: every check a gate, a landing or a measurement ran. For each check it shows the newest pass or fail at the commit, or else at its newest ancestor that has one, and says which commit that was. A verdict of the command the check last ran also counts at every commit with the same files, and the commit it ran on is named; a check with `reads` counts only at the commits it judged. A run that gave no verdict, such as one that could not start, never stands in for a pass or a fail: when one ran on a newer commit than the verdict shown, or later on the same commit, the line says so and --json gives it as `no_verdict_since`. A check with only such runs is listed as no verdict, with a null `verdict` in --json and the newest such run in its other fields. Run it inside the factory's git checkout."
    )]
    Checks {
        #[arg(
            long,
            help = "The commit to look at: a branch, tag or commit id; defaults to the branch a factory lands on, such as origin/main, as last fetched (lanes fetch it); plain wf defaults to the upstream of the checked-out branch, else HEAD"
        )]
        at: Option<String>,
    },
    #[command(
        about = "Keep the result of a slow step whose output depends only on its inputs, and see what the cache holds",
        after_help = "For a step that takes minutes and gives the same output for the same inputs: an analysis, a generated dataset, a model's output. A factory's own code calls it: Cache::open on the state directory, then a key from what the step reads (file for content wf hashes, value for what the code states, depends_on for another entry's key, depends_on_copy for a folder holding a copy of one, sees for a path by name), then entry, which is a hit to copy_to a folder or a miss whose writer runs the step and commits the folder. get_or_build does both in one call. The folder is the cache's: copy_to and get_or_build empty it and leave exactly the entry there, with a .wf-cache-entry file naming its key, and refuse a folder holding other files. wf makes the key itself, and an entry promises only what was declared. One process writes a key at a time and the others wait; a writer that dies hands the key and its scratch folder to the next. The example factory examples/cache-factory in the wfactory repository shows it. status shows the keys being written and who waits on them, and names commands started as jobs that succeeded several times in a day, long, with one command line, which are worth caching.",
        subcommand
    )]
    Cache(CacheCommand),
    #[command(about = "Print every state machine as a mermaid stateDiagram-v2")]
    Machines,
    #[command(about = "Print the state directory this invocation resolves to")]
    StateDir,
}

impl Command {
    pub fn by_picks_what_is_listed(&self) -> bool {
        matches!(self, Command::Report(ReportCommand::Decisions(_)))
    }

    pub fn owner_act(&self) -> Option<OwnerAct<'_>> {
        match self {
            Command::Tracker(tracker) => tracker.owner_act(),
            _ => None,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Command::Tracker(tracker) => tracker.name(),
            Command::Log { .. } => "log",
            Command::Job(job) => job.name(),
            Command::Report(report) => report.name(),
            Command::Submit { .. } => "submit",
            Command::Checks { .. } => "checks",
            Command::Cache(CacheCommand::List) => "cache list",
            Command::Cache(CacheCommand::Why { .. }) => "cache why",
            Command::Machines => "machines",
            Command::StateDir => "state-dir",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum CacheCommand {
    #[command(
        about = "List every entry with its name, its state, when it was last used, and how much of its key wf hashed itself"
    )]
    List,
    #[command(
        about = "Compare the newest key of a name with the last entry of that name, and name each input that changed"
    )]
    Why {
        #[arg(help = "The name the key was made with, as wf cache list shows it")]
        name: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum SubmitOutcome {
    #[value(help = "The work is done")]
    Done,
    #[value(help = "It cannot be done")]
    Cant,
    #[value(help = "The owner must decide something first")]
    Needs,
    #[value(help = "Try it again later")]
    HandsBack,
    #[value(help = "A review: the work is right as it is")]
    Pass,
    #[value(help = "A review: the work needs the findings fixed before it lands")]
    Fix,
}

impl SubmitOutcome {
    pub fn submitted(self) -> lane::Submitted {
        match self {
            SubmitOutcome::Done => lane::Submitted::Done,
            SubmitOutcome::Cant => lane::Submitted::Cant,
            SubmitOutcome::Needs => lane::Submitted::Needs,
            SubmitOutcome::HandsBack => lane::Submitted::HandsBack,
            SubmitOutcome::Pass => lane::Submitted::Pass,
            SubmitOutcome::Fix => lane::Submitted::Fix,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum TrackerCommand {
    #[command(
        about = "Queue a new unit at the back of the line, or with --file a whole plan of units that need one another",
        after_help = "A plan is JSON Lines: one JSON object a line, one line a unit, such as {\"name\":\"api\",\"title\":\"Write the API\"} and {\"title\":\"Call it\",\"needs\":[\"api\",4]}. Only title is required. The fields body, kind, needs, payload, key, labels (a list) and priority mean what the arguments here do, and start is --from. name is the entry's own within the file: needs takes such names, in any order, next to everything --needs takes. The whole plan is checked and written in one transaction, so no lane sees part of it, and one bad line refuses all of it. An entry whose key is on a unit that is still open adds nothing and stands for that unit, which keeps the needs it has. So the same file can be added again, but its entries without a key are then added twice. The answer gives each entry's unit id, and with --json ids maps each name to its id."
    )]
    Add {
        #[arg(required_unless_present = "file", help = "A short title for the unit")]
        title: Option<String>,
        #[arg(
            long,
            value_name = "PLAN",
            conflicts_with_all = ["title", "body", "kind", "needs", "from", "payload", "key", "labels", "priority"],
            help = "Add every unit in this JSON Lines file and the needs between them, or none of them if a line is refused"
        )]
        file: Option<PathBuf>,
        #[arg(
            long,
            requires = "file",
            conflicts_with = "title",
            help = "Check the plan and print it in the order it could be worked, and add nothing"
        )]
        dry_run: bool,
        #[arg(long, default_value = "", help = "What the unit asks for, in full")]
        body: String,
        #[arg(
            long,
            default_value = tracker::DEFAULT_KIND,
            help = "Which program works the unit, such as unit or review"
        )]
        kind: String,
        #[arg(
            long = "needs",
            value_name = "UNIT|q:QUESTION|probe:NAME:ARG|after:TIME",
            help = "A unit id that must be done, a question (q:<name> or q:<id>) that must be answered or withdrawn, a probe the factory registers (probe:<name>:<argument>) that must say met, or a time (after:2026-12-10T02:00:00Z) that must pass, before this unit can be claimed; repeat for more"
        )]
        needs: Vec<On>,
        #[arg(
            long,
            value_name = "REV",
            help = "Start the unit's first work tree at this commit of the factory's checkout, such as a branch an older harness left, instead of the remote branch's tip"
        )]
        from: Option<String>,
        #[arg(
            long,
            value_name = "JSON",
            value_parser = parse_json,
            help = "Data the unit's program reads, as one JSON value such as '{\"function\":\"clamp\"}'; fixed once added"
        )]
        payload: Option<serde_json::Value>,
        #[arg(
            long,
            help = "What the unit is about in the project's words, such as mage/fireball: added only when no unit with this key is still open, otherwise that unit is shown"
        )]
        key: Option<String>,
        #[arg(
            long = "label",
            value_name = "LABEL",
            value_parser = parse_label,
            help = "A label for lanes to choose by with --only and --not; repeat for more"
        )]
        labels: Vec<String>,
        #[arg(
            long,
            default_value_t = 0,
            allow_negative_numbers = true,
            help = "Claimed before every unit of lower priority, oldest first among equals"
        )]
        priority: i64,
    },
    #[command(
        about = "Add labels to a unit and remove them, such as +gpu -small",
        after_help = "Lanes started with --only or --not choose units by their labels. Removing a label the unit does not carry does nothing. To remove a label that reads as one of this command's own flags, such as -v or -h, put -- before the changes: tracker label 3 -- -v"
    )]
    Label {
        #[arg(help = "The unit's id")]
        id: i64,
        #[arg(
            required = true,
            allow_hyphen_values = true,
            value_name = "+LABEL|-LABEL",
            help = "+name adds a label, -name removes one"
        )]
        changes: Vec<LabelChange>,
    },
    #[command(
        about = "Set a unit's priority on this machine: claiming takes the highest first, then the oldest, or the lowest number among the issues a GitHub issue lane lists",
        after_help = "Every unit starts at 0, and a listed GitHub issue with no unit yet counts as 0. A negative priority waits behind the rest. A priority moves no unit past an unmet need, a hold or a claim on another machine. Each machine keeps its own store, so set the priority on every machine whose lanes should follow it."
    )]
    Prioritize {
        #[arg(help = "The unit's id")]
        id: i64,
        #[arg(allow_negative_numbers = true, help = "The new priority")]
        priority: i64,
        #[arg(long, default_value = "", help = "Why it moves in the queue")]
        note: String,
    },
    #[command(
        about = "Hold a unit back until another unit is done, a question is resolved, a probe says met or a time passes",
        after_help = "A queued unit is claimed only once every unit it needs is done, every question it needs is answered or withdrawn, every probe it needs has said met and every time it needs has passed. A need that would close a loop is refused, and so is a probe the factory registers under no such name. The factory's built-in scheduled function probes asks each probe an unmet need names, no more often than the probe's interval; a probe that met stays met, and one that could not tell shows its error in tracker show. A need on a dropped unit is never met: remove it with unneed."
    )]
    Need {
        #[arg(help = "The unit's id")]
        id: i64,
        #[arg(
            value_name = "UNIT|q:QUESTION|probe:NAME:ARG|after:TIME",
            help = "The unit id it needs done, q:<name> or q:<id> it needs resolved, probe:<name>:<argument> it needs met, or after:<time> it needs passed"
        )]
        on: On,
    },
    #[command(about = "Take back a need added with --needs or need")]
    Unneed {
        #[arg(help = "The unit's id")]
        id: i64,
        #[arg(
            value_name = "UNIT|q:QUESTION|probe:NAME:ARG|after:TIME",
            help = "The unit id, q:<name> or q:<id>, probe:<name>:<argument> or after:<time> it no longer needs"
        )]
        on: On,
    },
    #[command(
        about = "Owner: add, list and show questions, which hold back the units that need them until answered or withdrawn",
        subcommand
    )]
    Question(QuestionCommand),
    #[command(
        about = "Owner: answer a question, once and for good; prints the units this makes claimable",
        after_help = "A question with options is answered with one of their keys; one without options with none. The answer reaches every unit that needs the question, in cx.answers()."
    )]
    Answer {
        #[arg(
            value_name = "QUESTION",
            help = "The question: its name or id, with or without q:"
        )]
        question: QuestionRef,
        #[arg(help = "The key of the option chosen, when the question offers options")]
        key: Option<String>,
        #[arg(long, help = "Why this answer")]
        note: String,
    },
    #[command(
        about = "Owner: withdraw a question that no longer needs an answer; the units that need it go ahead, told it was withdrawn"
    )]
    Withdraw {
        #[arg(
            value_name = "QUESTION",
            help = "The question: its name or id, with or without q:"
        )]
        question: QuestionRef,
        #[arg(long, help = "Why it is withdrawn")]
        note: String,
    },
    #[command(
        about = "List units in queue order: highest priority first, then oldest, or by issue number among the units of a factory's GitHub issue lanes"
    )]
    List {
        #[arg(long, value_parser = parse_state, help = "Only units in this state, such as queued or stuck")]
        state: Option<State>,
        #[arg(
            long = "label",
            value_name = "LABEL",
            value_parser = parse_label,
            help = "Only units carrying this label; repeat to list units carrying any of them"
        )]
        labels: Vec<String>,
    },
    #[command(about = "Show one unit and every transition it went through")]
    Show {
        #[arg(help = "The unit's id")]
        id: i64,
    },
    #[command(
        about = "Claim the oldest queued unit, after returning any claim whose lease ran out and whose lane is gone"
    )]
    Claim {
        #[arg(
            long,
            help = "Who is claiming: the name later commands log as the actor"
        )]
        holder: String,
        #[arg(long, default_value = "30m", value_parser = parse_duration, help = "How long the claim holds without a renew, such as 90s, 30m or 2h")]
        ttl: SignedDuration,
    },
    #[command(about = "Extend the lease of a unit you hold")]
    Renew {
        #[arg(help = "The unit's id")]
        id: i64,
        #[arg(long, help = "The attempt number your claim returned")]
        attempt: u32,
        #[arg(long, default_value = "30m", value_parser = parse_duration, help = "The new lease, counted from now, such as 90s, 30m or 2h")]
        ttl: SignedDuration,
    },
    #[command(about = "Mark a unit you hold as done")]
    Finish {
        #[arg(help = "The unit's id")]
        id: i64,
        #[arg(long, help = "The attempt number your claim returned")]
        attempt: u32,
        #[arg(long, default_value = "", help = "What was done")]
        note: String,
    },
    #[command(
        about = "Hand a unit you hold back to the queue; on its last attempt it goes to stuck instead"
    )]
    Release {
        #[arg(help = "The unit's id")]
        id: i64,
        #[arg(long, help = "The attempt number your claim returned")]
        attempt: u32,
        #[arg(long, help = "Why the unit goes back")]
        reason: String,
    },
    #[command(about = "Hand a unit you hold to the owner as stuck")]
    Escalate {
        #[arg(help = "The unit's id")]
        id: i64,
        #[arg(long, help = "The attempt number your claim returned")]
        attempt: u32,
        #[arg(long, help = "What the owner needs to decide")]
        reason: String,
    },
    #[command(about = "Owner: put a stuck unit back in the queue")]
    Requeue {
        #[arg(help = "The unit's id")]
        id: i64,
        #[arg(
            long,
            default_value = "",
            help = "Why it goes back and what to do differently: Cx::previous_attempt gives it to the next attempt's program"
        )]
        note: String,
    },
    #[command(
        about = "Owner: record what was tried on a queued, waiting, stuck or parked unit without moving it",
        after_help = "While the unit is stuck, status lists its notes and requeues since it first stuck for the same cause with no hand-off, finish or landing between. News tells nothing for a note. Cx::previous_attempt gives it to the next attempt's program with the notes of requeue, park, unpark and recall, as what the owner said."
    )]
    Note {
        #[arg(help = "The unit's id")]
        id: i64,
        #[arg(
            value_parser = clap::builder::NonEmptyStringValueParser::new(),
            help = "What was tried, such as \"restarted the proxy\""
        )]
        text: String,
        #[arg(long, default_value = "", help = "Why you recorded what was tried")]
        note: String,
    },
    #[command(
        about = "Owner: set a queued, stuck or waiting-to-land unit aside until it is unparked; its candidate is kept for the next attempt"
    )]
    Park {
        #[arg(help = "The unit's id")]
        id: i64,
        #[arg(
            long,
            default_value = "",
            help = "Why it waits: Cx::previous_attempt gives it to the next attempt's program"
        )]
        note: String,
    },
    #[command(
        about = "Owner: stop the landing of a unit the lander is landing; it ends parked with its candidate kept, or done if the push already landed",
        after_help = "A unit still waiting to land is parked or dropped instead."
    )]
    Recall {
        #[arg(help = "The unit's id")]
        id: i64,
        #[arg(
            long,
            default_value = "",
            help = "Why it is recalled: Cx::previous_attempt gives it to the next attempt's program"
        )]
        note: String,
    },
    #[command(about = "Owner: put a parked unit back in the queue")]
    Unpark {
        #[arg(help = "The unit's id")]
        id: i64,
        #[arg(
            long,
            default_value = "",
            help = "Why it goes back and what to do differently: Cx::previous_attempt gives it to the next attempt's program"
        )]
        note: String,
    },
    #[command(about = "Owner: drop a queued, stuck, parked or waiting-to-land unit for good")]
    Drop {
        #[arg(help = "The unit's id")]
        id: i64,
        #[arg(long, default_value = "", help = "Why it is dropped")]
        note: String,
    },
}

impl TrackerCommand {
    pub fn owner_act(&self) -> Option<OwnerAct<'_>> {
        let (action, note) = match self {
            TrackerCommand::Requeue { note, .. } => (OwnerAction::Requeue, note),
            TrackerCommand::Note { note, .. } => (OwnerAction::Note, note),
            TrackerCommand::Park { note, .. } => (OwnerAction::Park, note),
            TrackerCommand::Unpark { note, .. } => (OwnerAction::Unpark, note),
            TrackerCommand::Recall { note, .. } => (OwnerAction::Recall, note),
            TrackerCommand::Drop { note, .. } => (OwnerAction::Drop, note),
            TrackerCommand::Prioritize { note, .. } => (OwnerAction::Prioritize, note),
            TrackerCommand::Answer { note, .. } => (OwnerAction::Answer, note),
            TrackerCommand::Withdraw { note, .. } => (OwnerAction::Withdraw, note),
            _ => return None,
        };
        Some(OwnerAct { action, note })
    }

    pub fn name(&self) -> &'static str {
        match self {
            TrackerCommand::Add { .. } => "tracker add",
            TrackerCommand::List { .. } => "tracker list",
            TrackerCommand::Show { .. } => "tracker show",
            TrackerCommand::Claim { .. } => "tracker claim",
            TrackerCommand::Renew { .. } => "tracker renew",
            TrackerCommand::Finish { .. } => "tracker finish",
            TrackerCommand::Release { .. } => "tracker release",
            TrackerCommand::Escalate { .. } => "tracker escalate",
            TrackerCommand::Requeue { .. } => "tracker requeue",
            TrackerCommand::Note { .. } => "tracker note",
            TrackerCommand::Park { .. } => "tracker park",
            TrackerCommand::Recall { .. } => "tracker recall",
            TrackerCommand::Unpark { .. } => "tracker unpark",
            TrackerCommand::Drop { .. } => "tracker drop",
            TrackerCommand::Need { .. } => "tracker need",
            TrackerCommand::Label { .. } => "tracker label",
            TrackerCommand::Prioritize { .. } => "tracker prioritize",
            TrackerCommand::Unneed { .. } => "tracker unneed",
            TrackerCommand::Question(question) => question.name(),
            TrackerCommand::Answer { .. } => "tracker answer",
            TrackerCommand::Withdraw { .. } => "tracker withdraw",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum QuestionCommand {
    #[command(
        about = "Add a question, open until answered or withdrawn; units name it as q:<name> or q:<id> in --needs",
        after_help = "A question with no options is answered with a note alone, as a sign-off. With options, the answer picks one of their keys, and each option says what choosing it changes."
    )]
    Add {
        #[arg(help = "What the owner is asked, such as \"Keep the old API?\"")]
        title: String,
        #[arg(
            long,
            help = "A name units can use instead of its id: lowercase letters, digits and dashes with a letter, such as api-review"
        )]
        name: Option<String>,
        #[arg(
            long,
            default_value = "",
            help = "What the owner needs to know to answer"
        )]
        detail: String,
        #[arg(
            long = "option",
            value_name = "KEY=LABEL::CHANGES",
            help = "One choice: its key, its label and what choosing it changes, such as keep=\"Keep it\"::\"callers stay as they are\"; two or more, or none"
        )]
        options: Vec<QuestionOption>,
        #[arg(
            long,
            value_name = "KEY",
            help = "The option to take if the owner has no view"
        )]
        default: Option<String>,
        #[arg(
            long = "blocks",
            value_name = "UNIT",
            help = "A unit that needs this question resolved before it is claimed; repeat for more"
        )]
        blocks: Vec<i64>,
    },
    #[command(
        about = "List questions, open ones first, each with how many unfinished units wait on it"
    )]
    List,
    #[command(about = "Show one question: its options, its answer and the units that need it")]
    Show {
        #[arg(
            value_name = "QUESTION",
            help = "The question: its name or id, with or without q:"
        )]
        question: QuestionRef,
    },
}

impl QuestionCommand {
    pub fn name(&self) -> &'static str {
        match self {
            QuestionCommand::Add { .. } => "tracker question add",
            QuestionCommand::List => "tracker question list",
            QuestionCommand::Show { .. } => "tracker question show",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum ReportCommand {
    #[command(
        about = "Per kind of unit: tool calls per session, calls by tool, calls before the first edit, and recurring checks, jobs, commands, inline scripts and files",
        after_help = "Reads the session.tool and review.tool events in log.db and each unit's kind from state.db. A session counts once it logged a tool call. A review step's reviewer counts as a session of its own, listed apart as the reviews of its unit's kind, with no line on edits, since a reviewer only reads. An owner's session that took a unit has the calls it made since then copied when it submits, a T3 Code thread's from T3 Code's store and a plain Claude Code session's from its transcript, so it counts as a lane's session does. The other calls of an owner's session are copied when its server ends, whether or not it took a unit, and read from the owner_session.tool events. They are listed under the kind owner-session, one session for each T3 Code thread or Claude Code session, with reads relative to its checkout. The session's own submit, the command its prompt told it to end with or a call to the submit tool (mcp__wf__submit), counts in the totals by tool but not as a recurring command or a call before the first edit. An edit is a call to Edit, Write, MultiEdit or NotebookEdit, or a Bash call that writes a file in the work tree: a redirect with > or >> to a path other than /dev/null, tee, sed -i, perl -i, cp, mv or rm into it, git apply, patch, or an inline script that opens a file for writing (best effort). A command's shape is its program, its first plain word and its flags, with paths, numbers, quoted strings and other arguments as placeholders; commands joined by && or ; are counted apart, a pipeline as one. An inline script is code given to python, node, ruby, perl or php with -c or -e, or on stdin from a heredoc; it is grouped by its code with whitespace, comments and literals left out. Reads are the Read tool and cat, head, tail and sed -n on a file, relative to the session's work tree. Check and job requests count run_check and start_job calls by name, including calls to keep waiting or restart. They count requests, even if refused. A list shows only what was called more than once, most sessions first, then most calls: one session looping can call a thing many times, many sessions calling it is what a tool would save.\n\nWith --transcripts or --checkout the same report comes from Claude Code's transcript files, and log.db and state.db are not read. Each file is one session, in no unit, so two files never count as one session. They are listed under the kind transcript. A subagent's file, one whose every tool call is on a line marked isSidechain, is a session of its own and is listed apart under the kind subagent. Reads are relative to the directory on the call's own line (cwd), which can change within a session. A line that is not JSON, such as the last one of a session still running, is skipped, and a file with no tool call is not counted.\n\n--checkout finds the folders in Claude Code's projects directory: projects in CLAUDE_CONFIG_DIR, or in ~/.claude when that is unset. It looks for the folder of the top of the main checkout and of every worktree git worktree list names, whichever of them DIR is in. Git does not record the main checkout of a repository whose git directory is apart from it, as after git init --separate-git-dir: from a linked worktree the report may then say it was not found, and DIR has to be the main checkout. A session started in a directory below a top has a folder of its own, and so has a worktree since removed from git's list: name those with --transcripts. Worktrees in the state directory are left out, since a lane's sessions are already in the log."
    )]
    Tools(ToolsAsked),
    #[command(
        about = "List what others than the owner decided for the owner in a run, oldest first: when, who, the action, on what, and why",
        after_help = "Reads the owner.acted events in log.db, which every owner's command logs, and the runs in state.db. A run's list goes on until the next run starts, so what was decided after it ended is in it. What was decided before the first run is in no list. Titles are as they stood when the decision was made. --json gives each event whole, with what stood at the time: a unit's state and latest note, or a run's lanes and stop time before and after. For an owner's commands in every run, see log --name owner.acted."
    )]
    Decisions(DecisionsAsked),
}

#[derive(Debug, clap::Args)]
pub struct DecisionsAsked {
    #[arg(
        long,
        value_name = "N",
        help = "The run to list, by its id; the open run, or the last one when none is open, unless given"
    )]
    pub run: Option<i64>,
    #[arg(
        long,
        value_name = "NAME",
        help = "Only what this one decided, such as overseer-2, or owner for the owner's own"
    )]
    pub by: Option<String>,
    #[arg(long, help = "Include what the owner decided")]
    pub all: bool,
}

#[derive(Debug, clap::Args)]
pub struct ToolsAsked {
    #[arg(
        long,
        help = "Only units of this kind, such as unit or review; with --transcripts or --checkout, transcript or subagent"
    )]
    pub kind: Option<String>,
    #[arg(long, value_parser = parse_report_window, help = "Only tool calls made this recently, such as 2h or 7d (each day is 24 hours); with --transcripts or --checkout, by the timestamp on the call's line, and a call without one is left out")]
    pub since: Option<SignedDuration>,
    #[arg(
        long,
        default_value_t = 10,
        help = "Show at most this many entries in each list of recurring requests, commands, inline scripts and reads per kind"
    )]
    pub top: usize,
    #[arg(
        long,
        value_name = "DIR",
        help = "Read Claude Code's .jsonl transcripts in this folder and every folder below it in place of the log, such as one project's folder under ~/.claude/projects; needs no factory and leaves no state directory behind. Give it again for each further folder; a file in two of them is read once"
    )]
    pub transcripts: Vec<PathBuf>,
    #[arg(
        long,
        value_name = "DIR",
        help = "Read Claude Code's transcripts of the git checkout at this directory and of each of its worktrees in place of the log, and say which folders were read and which worktrees had none; --transcripts adds more folders"
    )]
    pub checkout: Option<PathBuf>,
}

impl ToolsAsked {
    pub fn of_transcripts(&self) -> bool {
        self.checkout.is_some() || !self.transcripts.is_empty()
    }
}

impl ReportCommand {
    pub fn name(&self) -> &'static str {
        match self {
            ReportCommand::Tools(_) => "report tools",
            ReportCommand::Decisions(_) => "report decisions",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum JobCommand {
    #[command(
        about = "Start a command as a detached job and print its id and name",
        after_help = format!("Its stdout and stderr go to jobs/<id>.out in the state directory. From this shell the job gets {passed}, each if it is set and --env does not set it. It gets {unit} the same way, so a job started inside a unit is still known to be in it. No other variable of this shell is passed, and the job also sees the systemd user manager's own environment.\n\nRefused for room it exits 1 with the numbers and starts nothing. With --wait it waits in wf: job room lists it from its first refusal, and the log holds when the wait began, a beat every ten minutes, and how it ended with how long it took (job.waits_for_room, job.found_room, job.left_without_room). Ctrl-C, SIGTERM or SIGHUP while it waits ends the wait with nothing started and exits 128 plus the signal, unless the signal was ignored when wf started, as SIGHUP is under nohup. A signal that arrives once the job is admitted is too late: the job starts and is printed.\n\nA job run again and again whose result depends only on its inputs is worth keeping in the cache instead: see cache --help.", passed = crate::job::PASSED_THROUGH.join(", "), unit = lane::WF_UNIT)
    )]
    Start {
        #[arg(
            long,
            help = "Working directory of the job, where a program named by a relative path such as scripts/check.sh is found; defaults to the current directory"
        )]
        dir: Option<PathBuf>,
        #[arg(long = "env", value_name = "K=V", value_parser = parse_env, help = "Set a variable for the job; repeat for more")]
        env: Vec<(String, String)>,
        #[arg(long, value_parser = parse_size, help = "Kill the job past this much memory, such as 512M or 2G; no swap")]
        memory_max: Option<u64>,
        #[arg(long, value_parser = parse_size, help = "The memory the job will reach, such as 2G: a peak you measured, or a guess you say is one, never the cap or another command's number. A first run starts only if that much is free after the reserve, what running jobs hold back and the one margin; once earlier runs of the same command recorded a peak, it is counted at the highest of the last five instead, and a running job at what it has shown after its first two minutes, above or below this. Refused otherwise, with the numbers")]
        memory_needed: Option<u64>,
        #[arg(long = "slot", value_name = "SLOT", value_parser = parse_slot, help = "Start the job only while this slot has room on this machine, counted over every factory's jobs, such as heavy; repeat for more")]
        slots: Vec<String>,
        #[arg(long, default_value = "10s", value_parser = parse_duration, help = "How long a stopped job has to exit before it is killed")]
        stop_timeout: SignedDuration,
        #[arg(long, value_name = "DURATION", value_parser = parse_duration, help = "Wait this long for room, such as 30m or 8h, when the job is refused for disk space, memory or a slot, in place of exiting: wf says why once on stderr and again when what it waits for changes, asks again every --poll, and starts the job as soon as it is admitted. Past it the job is refused as it is without --wait")]
        wait: Option<SignedDuration>,
        #[arg(long, default_value = "15s", requires = "wait", value_parser = parse_room_poll, help = "With --wait, how long to sleep between asks, from 100ms to 1m")]
        poll: SignedDuration,
        #[arg(
            last = true,
            required = true,
            value_name = "COMMAND",
            help = "The command and its arguments, after --"
        )]
        command: Vec<String>,
    },
    #[command(about = "List jobs, oldest first")]
    List {
        #[arg(long, value_parser = parse_job_state, help = "Only jobs in this state, such as running or lost")]
        state: Option<job::State>,
    },
    #[command(about = "Show one job: its command, times, ending, output file and transitions")]
    Show {
        #[arg(help = "The job's id")]
        id: i64,
    },
    #[command(about = "Ask a job to stop; follow it with observe or wait")]
    Stop {
        #[arg(help = "The job's id")]
        id: i64,
        #[arg(long, default_value = "", help = "Why it is stopped")]
        note: String,
    },
    #[command(
        about = "Ask the OS about one job, or every job not yet ended, and record what it says"
    )]
    Observe {
        #[arg(help = "The job's id; all live jobs when left out")]
        id: Option<i64>,
    },
    #[command(
        about = "Observe a job until it ends and print its ending",
        after_help = "Exits 0 when the job exited with code 0, 1 when it ended any other way, and 2 when --timeout passed first."
    )]
    Wait {
        #[arg(help = "The job's id")]
        id: i64,
        #[arg(long, value_parser = parse_duration, help = "Give up after this long, such as 90s or 30m; waits for good when left out")]
        timeout: Option<SignedDuration>,
        #[arg(long, default_value = "500ms", value_parser = parse_duration, help = "How long to sleep between observations")]
        poll: SignedDuration,
    },
    #[command(
        about = "Forget every job the OS still has under this state's prefix that no live job accounts for"
    )]
    Sweep,
    #[command(
        about = "Show why a job waits: free disk space at the state directory, available memory, the reserve, what each running job on this machine declared, uses, has peaked at, is counted on and holds back, and why, whichever factory started it, the one margin, what is left to admit into, the cores and their load, this store's commands waiting for room, and who holds each slot",
        after_help = "The reserve and the slots' capacities come from ~/.config/wf/machine.toml when it sets them, such as memory_reserve = \"4G\" and a [slots] table with heavy = 2; a slot with no capacity admits every job. A factory names the slots its own checks and jobs take: in the repo wf is built from, each full check of a lane or a session takes full-check, so full-check = 1 runs them one at a time, while the stack lander's gate takes no slot and never waits behind them. A running job holds back its declared need until it has shown its size: while it cannot be read, for its first two minutes when its command has no earlier run, and for its whole run when an older wf started it. After that it is counted at its peak, or its command's earlier peak if higher, above or below what it declared, and holds back that less what it uses. Of the jobs past their first two minutes that are counted at their own peak, only the two furthest below it hold that back, as jobs do not return to their peaks together. Beside them the room keeps one margin for any of them outgrowing what it has shown: half the most any has shown, at least 512M. A command wf is waiting to admit, for a lane, a session's tool or job start --wait, is listed from its first refusal until it starts or its caller leaves; two waits for one command are two rows. A refusal whose caller did not wait is listed apart for five minutes, by command, directory and tag, until that command starts. wf stops starting jobs when free space at the state directory falls below the smaller of 5% and 10 GiB. The cores and their load are shown, never counted."
    )]
    Room,
}

impl JobCommand {
    pub fn name(&self) -> &'static str {
        match self {
            JobCommand::Start { .. } => "job start",
            JobCommand::List { .. } => "job list",
            JobCommand::Show { .. } => "job show",
            JobCommand::Stop { .. } => "job stop",
            JobCommand::Observe { .. } => "job observe",
            JobCommand::Wait { .. } => "job wait",
            JobCommand::Sweep => "job sweep",
            JobCommand::Room => "job room",
        }
    }
}

fn parse_job_state(text: &str) -> Result<job::State, String> {
    job::State::from_str(text).map_err(|_| {
        let states: Vec<String> = job::State::iter().map(|state| state.to_string()).collect();
        format!(
            "{text:?} is not a job state: use one of {}",
            states.join(", ")
        )
    })
}

fn parse_env(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        Some((key, value)) if !key.is_empty() => Ok((key.to_owned(), value.to_owned())),
        _ => Err(format!("{text:?} is not K=V with a name before the =")),
    }
}

fn parse_slot(text: &str) -> Result<String, String> {
    if jobs::is_slot_name(text) {
        Ok(text.to_owned())
    } else {
        Err(format!("{text:?} {}", jobs::SLOT_NAME_RULE))
    }
}

pub fn parse_size(text: &str) -> Result<u64, String> {
    jobs::parse_size(text)
}

fn parse_kind_count(text: &str) -> Result<(String, u32), String> {
    let (name, lanes) = text
        .split_once('=')
        .ok_or_else(|| format!("{text:?} is not KIND=N, such as issues=2"))?;
    let lanes = lanes
        .parse()
        .map_err(|_| format!("{text:?}: {lanes:?} is not a number of lanes"))?;
    if name.is_empty() {
        return Err(format!("{text:?} names no kind of lane, such as issues=2"));
    }
    Ok((name.to_owned(), lanes))
}

fn parse_label(text: &str) -> Result<String, String> {
    if tracker::is_label_name(text) {
        Ok(text.to_owned())
    } else {
        Err(format!(
            "{text:?} is not a label name: {}",
            tracker::LABEL_NAME_RULE
        ))
    }
}

fn parse_only_label(text: &str) -> Result<String, String> {
    if text == tracker::EVERY_LABEL {
        Ok(text.to_owned())
    } else {
        parse_label(text)
    }
}

fn parse_json(text: &str) -> Result<serde_json::Value, String> {
    serde_json::from_str(text).map_err(|error| {
        format!("{text:?} is not one JSON value: {error}; quote a string as '\"text\"'")
    })
}

fn parse_state(text: &str) -> Result<State, String> {
    State::from_str(text).map_err(|_| {
        let states: Vec<String> = State::iter().map(|state| state.to_string()).collect();
        format!(
            "{text:?} is not a unit state: use one of {}",
            states.join(", ")
        )
    })
}

pub const MIN_ROOM_POLL: SignedDuration = SignedDuration::from_millis(100);

pub fn parse_room_poll(text: &str) -> Result<SignedDuration, String> {
    let poll = parse_duration(text)?;
    if poll > jobs::MAX_ROOM_POLL {
        return Err(format!(
            "{text:?} is more than {:#}: a wait that asks less often is lost from job room between its beats",
            jobs::MAX_ROOM_POLL
        ));
    }
    if poll < MIN_ROOM_POLL {
        return Err(format!(
            "{text:?} is less than {MIN_ROOM_POLL:#}: every ask reads each running job from systemd"
        ));
    }
    Ok(poll)
}

pub fn parse_report_window(text: &str) -> Result<SignedDuration, String> {
    if let Some(days) = text.strip_suffix('d')
        && let Ok(days) = days.parse::<u32>()
        && days > 0
    {
        return Ok(SignedDuration::from_hours(i64::from(days) * 24));
    }
    parse_duration(text)
}

pub fn parse_duration(text: &str) -> Result<SignedDuration, String> {
    let ttl = SignedDuration::from_str(text)
        .map_err(|error| format!("{text:?} is not a duration such as 90s, 30m or 2h: {error}"))?;
    if ttl <= SignedDuration::ZERO {
        return Err(format!("{text:?} is not a positive duration"));
    }
    Ok(ttl)
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::parse_duration;

    #[test]
    fn a_duration_takes_seconds_minutes_and_hours() {
        assert_eq!(parse_duration("90s"), Ok(SignedDuration::from_secs(90)));
        assert_eq!(parse_duration("30m"), Ok(SignedDuration::from_mins(30)));
        assert_eq!(parse_duration("2h"), Ok(SignedDuration::from_hours(2)));
        assert!(parse_duration("0s").is_err());
        assert!(parse_duration("soon").is_err());
    }

    #[test]
    fn the_week_in_report_help_is_seven_full_days() {
        assert_eq!(
            super::parse_report_window("7d"),
            Ok(SignedDuration::from_hours(168))
        );
        for invalid in ["0d", "-1d", "9999999999999999999999d"] {
            assert!(
                super::parse_report_window(invalid).is_err(),
                "Reject invalid report window {invalid}"
            );
        }
    }

    #[test]
    fn a_size_takes_bytes_and_binary_suffixes() {
        assert_eq!(super::parse_size("512M"), Ok(512 << 20));
        assert_eq!(super::parse_size("2G"), Ok(2 << 30));
        assert_eq!(super::parse_size("64K"), Ok(64 << 10));
        assert_eq!(super::parse_size("1048576"), Ok(1_048_576));
        assert!(super::parse_size("0").is_err());
        assert!(super::parse_size("2GB").is_err());
        assert!(super::parse_size("lots").is_err());
        assert!(super::parse_size("99999999999T").is_err());
    }

    #[test]
    fn up_takes_until_none_and_only_all_alone() {
        use clap::Parser;

        use super::{FactoryCli, FactoryCommand};
        let up = |args: &[&str]| {
            let cli = FactoryCli::try_parse_from(["toy", "up"].iter().chain(args)).unwrap();
            let FactoryCommand::Up(up) = cli.command else {
                panic!("{cli:?}");
            };
            up
        };
        let now = jiff::Timestamp::from_second(1_800_000_000).unwrap();
        let zone = jiff::tz::TimeZone::UTC;
        let cleared = up(&["--until", "none", "--only", "all"]);
        assert_eq!(
            cleared.until.unwrap().stop_time(now, &zone),
            Ok(tracker::StopTime::Clear)
        );
        assert_eq!(crate::up::only(&cleared.only), Ok(tracker::Only::Every));
        assert_eq!(
            up(&["--until", "1h"]).until.unwrap().stop_time(now, &zone),
            Ok(tracker::StopTime::At(now + SignedDuration::from_hours(1)))
        );
        assert_eq!(crate::up::only(&up(&[]).only), Ok(tracker::Only::Keep));
        let mixed = crate::up::only(&up(&["--only", "all", "--only", "docs"]).only);
        assert!(
            mixed
                .as_ref()
                .is_err_and(|why| why.contains("give it alone")),
            "{mixed:?}"
        );
        assert!(
            FactoryCli::try_parse_from(["toy", "lane", "--name", "n", "--only", "all"]).is_err()
        );
    }

    #[test]
    fn up_waits_for_quiet_only_with_a_length_and_never_beside_dry_run_or_hand_back() {
        use clap::Parser;

        use super::{FactoryCli, FactoryCommand};
        let parsed = |words: &[&str]| {
            FactoryCli::try_parse_from(["toy", "up", "--when-quiet"].iter().chain(words))
        };
        let FactoryCommand::Up(up) = parsed(&["2h"]).unwrap().command else {
            panic!("up parses as up");
        };
        assert_eq!(up.when_quiet, Some(SignedDuration::from_hours(2)));
        for refused in [
            &[][..],
            &["0s"],
            &["2h", "--dry-run"],
            &["2h", "--hand-back"],
        ] {
            assert!(parsed(refused).is_err(), "{refused:?}");
        }
    }

    #[test]
    fn up_takes_the_stack_lander_bare_or_with_an_answer_and_no_word_after_it() {
        use clap::Parser;

        use super::{FactoryCli, FactoryCommand};
        for (words, told) in [
            (&[][..], None),
            (&["--stack-lander", "--lanes", "1"], Some(true)),
            (&["--stack-lander=true"], Some(true)),
            (&["--stack-lander=false"], Some(false)),
        ] {
            let cli = FactoryCli::try_parse_from(["toy", "up"].iter().chain(words)).unwrap();
            let FactoryCommand::Up(up) = cli.command else {
                panic!("{cli:?}");
            };
            assert_eq!(up.stack_lander, told, "{words:?}");
        }
        assert!(FactoryCli::try_parse_from(["toy", "up", "--stack-lander", "false"]).is_err());
    }

    #[test]
    fn news_reads_up_to_a_time_or_waits_but_not_both() {
        use clap::Parser;

        use super::{FactoryCli, FactoryCommand};
        let cli = FactoryCli::try_parse_from(["toy", "news", "--upto", "8h"]).unwrap();
        assert!(
            matches!(
                cli.command,
                FactoryCommand::News(super::NewsArgs { upto: Some(_), .. })
            ),
            "{cli:?}"
        );
        let refused = FactoryCli::try_parse_from(["toy", "news", "--upto", "8h", "--wait", "30m"])
            .unwrap_err();
        assert_eq!(refused.kind(), clap::error::ErrorKind::ArgumentConflict);
        let unread = FactoryCli::try_parse_from(["toy", "news", "--upto", "soon"]).unwrap_err();
        assert!(
            unread.to_string().contains("not a time to read news up to"),
            "{unread}"
        );
    }

    #[test]
    fn an_env_pair_needs_a_name() {
        assert_eq!(
            super::parse_env("K=a=b"),
            Ok((String::from("K"), String::from("a=b")))
        );
        assert!(super::parse_env("=v").is_err());
        assert!(super::parse_env("novalue").is_err());
    }

    #[test]
    fn job_start_takes_slots_by_name_and_refuses_a_bad_one() {
        use clap::Parser;

        use super::{Cli, Command, JobCommand};
        let started = Cli::try_parse_from([
            "wf", "job", "start", "--slot", "heavy", "--slot", "gpu", "--", "make",
        ])
        .unwrap();
        let Command::Job(JobCommand::Start { slots, .. }) = started.command else {
            panic!("{started:?}");
        };
        assert_eq!(slots, ["heavy", "gpu"]);
        assert!(
            Cli::try_parse_from(["wf", "job", "start", "--slot", "a,b", "--", "make"]).is_err()
        );
    }

    #[test]
    fn a_factory_has_a_lane_and_every_wf_command_and_plain_wf_has_no_lane() {
        use clap::Parser;

        use super::{Cli, Command, FactoryCli, FactoryCommand, TrackerCommand};
        let lane =
            FactoryCli::try_parse_from(["toy", "lane", "--name", "n", "--until-empty"]).unwrap();
        let FactoryCommand::Lane(args) = lane.command else {
            panic!("{lane:?}");
        };
        assert_eq!(
            (args.name.as_str(), args.once, args.until_empty, args.idle),
            ("n", false, true, None)
        );
        let listed = FactoryCli::try_parse_from(["toy", "tracker", "list"]).unwrap();
        assert!(matches!(
            listed.command,
            FactoryCommand::Wf(Command::Tracker(TrackerCommand::List { .. }))
        ));
        assert!(
            FactoryCli::try_parse_from(["toy", "lane", "--name", "n", "--once", "--until-empty"])
                .is_err()
        );
        assert!(Cli::try_parse_from(["wf", "lane", "--name", "n"]).is_err());
        let lander = FactoryCli::try_parse_from(["toy", "lander", "--until-empty"]).unwrap();
        assert!(matches!(
            lander.command,
            FactoryCommand::Lander(super::LanderArgs {
                until_empty: true,
                once: false,
                ..
            })
        ));
        assert!(Cli::try_parse_from(["wf", "lander"]).is_err());
        let scoped = FactoryCli::try_parse_from(["toy", "lander", "--scope", "zelda"]).unwrap();
        assert!(matches!(
            scoped.command,
            FactoryCommand::Lander(super::LanderArgs { scope: Some(ref scope), .. }) if scope == "zelda"
        ));
    }

    fn sentences_run_together(help: &str) -> Vec<&str> {
        help.split_whitespace()
            .filter(|word| {
                word.as_bytes().windows(3).any(|three| {
                    (three[0].is_ascii_lowercase() || three[0] == b')')
                        && three[1] == b'.'
                        && three[2].is_ascii_uppercase()
                })
            })
            .collect()
    }

    #[test]
    fn every_command_help_has_a_space_between_sentences() {
        use clap::CommandFactory;

        assert_eq!(
            sentences_run_together("up to its next session.A mixed factory waits."),
            ["session.A"]
        );
        let mut commands = vec![super::Cli::command(), super::FactoryCli::command()];
        while let Some(mut command) = commands.pop() {
            let help = command.render_long_help().to_string();
            let joined = sentences_run_together(&help);
            assert!(
                joined.is_empty(),
                "Put a space after the full stop in the help of {}: {joined:?}",
                command.get_name()
            );
            commands.extend(command.get_subcommands().cloned());
        }
    }

    #[test]
    fn the_news_help_names_every_field_of_an_item() {
        use clap::CommandFactory;
        use jiff::Timestamp;

        let at = Timestamp::UNIX_EPOCH;
        let text = || Some(String::new());
        let item = tracker::NewsItem {
            kind: tracker::NewsKind::ConflictsAgain,
            at,
            unit: Some(tracker::UnitId(1)),
            title: text(),
            question: text(),
            waiting: Some(1),
            run: Some(tracker::RunId(1)),
            lane: text(),
            commit: text(),
            lanes: Some(Vec::new()),
            until: Some(at),
            incident: Some(1),
            cause: Some(tracker::Cause::Network),
            units: Some(Vec::new()),
            held_before: Some(1),
            requeued: Some(tracker::Requeued {
                actor: String::new(),
                at,
                note: String::new(),
            }),
            test: text(),
            job: Some(jobs::JobId(1)),
            pull_request: Some(1),
            files: Some(Vec::new()),
            says: String::new(),
        };
        let shown = serde_json::to_value(item).unwrap();
        let command = super::FactoryCli::command();
        let help = command
            .find_subcommand("news")
            .and_then(clap::Command::get_after_help)
            .unwrap()
            .to_string();
        let (_, fields) = help.split_once("each item has").unwrap();
        let named: Vec<&str> = fields
            .split(|letter: char| !letter.is_ascii_alphanumeric() && letter != '_')
            .collect();
        let missing: Vec<&String> = shown
            .as_object()
            .unwrap()
            .keys()
            .filter(|field| !named.contains(&field.as_str()))
            .collect();
        assert!(
            missing.is_empty(),
            "Name each field of a news item after \"each item has\" in the help of news, where a script learns what the JSON holds: {missing:?} is missing"
        );
    }

    fn without_help(command: &clap::Command, path: &str) -> Vec<String> {
        let blank = |text: Option<&clap::builder::StyledStr>| {
            text.is_none_or(|text| text.to_string().trim().is_empty())
        };
        let arguments = command
            .get_arguments()
            .filter(|argument| !argument.is_hide_set() && blank(argument.get_help()))
            .map(|argument| format!("{path}: the argument {} has no help", argument.get_id()));
        let subcommands = command
            .get_subcommands()
            .filter(|sub| !sub.is_hide_set())
            .flat_map(|sub| {
                let path = format!("{path} {}", sub.get_name());
                let mut found = without_help(sub, &path);
                if blank(sub.get_about()) {
                    found.push(format!("{path} has no about"));
                }
                found
            });
        arguments.chain(subcommands).collect()
    }

    #[test]
    fn every_visible_command_has_an_about_and_every_visible_argument_a_help() {
        use clap::CommandFactory;

        for (name, command) in [
            ("wf", super::Cli::command()),
            ("<factory>", super::FactoryCli::command()),
        ] {
            let found = without_help(&command, name);
            assert!(
                found.is_empty(),
                "Say in about when to use each command, and in help what each argument takes:\n{}",
                found.join("\n")
            );
        }
    }

    #[test]
    fn the_help_walk_names_what_is_visible_at_any_depth_and_skips_what_is_hidden() {
        use clap::{Arg, Command};

        let fixture = |argument: Arg| {
            Command::new("f")
                .subcommand(Command::new("keep").hide(true).arg(Arg::new("unseen")))
                .subcommand(
                    Command::new("tally")
                        .about("Use it to count units")
                        .subcommand(
                            Command::new("list")
                                .about("Use it to list the counts")
                                .arg(Arg::new("effect").hide(true))
                                .arg(argument),
                        ),
                )
        };
        let kind = Arg::new("kind").long("kind");
        assert!(without_help(&fixture(kind.clone().help("Only this kind")), "f").is_empty());
        assert_eq!(
            without_help(&fixture(kind), "f"),
            ["f tally list: the argument kind has no help"]
        );
        let undescribed = Command::new("f").subcommand(
            Command::new("tally")
                .about("Use it to count units")
                .subcommand(Command::new("list")),
        );
        assert_eq!(
            without_help(&undescribed, "f"),
            ["f tally list has no about"]
        );
    }

    #[test]
    fn an_overseer_waits_by_a_name_of_one_line_and_only_with_wait() {
        use clap::Parser;

        use super::FactoryCli;

        let parses =
            |words: &[&str]| FactoryCli::try_parse_from(["toy"].iter().chain(words)).is_ok();
        assert!(parses(&["attend", "thread-7"]));
        assert!(parses(&[
            "news",
            "--wait",
            "30m",
            "--attended-by",
            "thread-7"
        ]));
        assert!(!parses(&["news", "--attended-by", "thread-7"]));
        for name in ["", " ", "two\nlines"] {
            assert!(!parses(&["attend", name]), "{name:?}");
            assert!(
                !parses(&["news", "--wait", "30m", "--attended-by", name]),
                "{name:?}"
            );
        }
    }

    #[test]
    fn a_bad_state_lists_every_state_including_parked() {
        let refused = super::parse_state("later").unwrap_err();
        assert!(refused.contains("parked"), "{refused}");
        assert_eq!(super::parse_state("parked"), Ok(super::State::Parked));
    }
}

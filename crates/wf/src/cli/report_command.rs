use std::path::PathBuf;

use clap::Subcommand;
use jiff::SignedDuration;

use super::parsers::parse_report_window;

#[derive(Debug, Subcommand)]
pub enum ReportCommand {
    #[command(
        about = "Per kind of unit: tool calls per session, calls by tool, calls before the first edit, and recurring checks, jobs, commands, inline scripts and files",
        after_help = "Reads the session.tool and review.tool events in log.db and each unit's kind from state.db. A session counts once it logged a tool call. A review step's reviewer counts as a session of its own, listed apart as the reviews of its unit's kind, with no line on edits, since a reviewer only reads. When a session someone opened submits a unit, wf copies the calls it made since take, a T3 Code thread's from T3 Code's store and a plain Claude Code session's from its transcript, so it counts as a lane's session does. The other calls of a session someone opened are copied when its server ends, whether or not it took a unit, and read from the owner_session.tool events. Never copied are the calls of a plain Codex session, calls made while no server ran, or one without the session's id or lock, those of a server that was killed, and those since a prompt left without a submit. They are listed under the kind owner-session, one session for each T3 Code thread or Claude Code session, with reads relative to its checkout. Calls of a plain Claude Code session's subagents are copied at the same two moments and never added to its own: the kind of the session says beside its figures how many its subagents made, by type, and the kind subagent lists them, one session for each subagent. The session's own submit, the command its prompt told it to end with or a call to the submit tool (mcp__wf__submit), counts in the totals by tool but not as a recurring command or a call before the first edit. An edit is a call to Edit, Write, MultiEdit or NotebookEdit, or a Bash call that writes a file in the work tree: a redirect with > or >> to a path other than /dev/null, tee, sed -i, perl -i, cp, mv or rm into it, git apply, patch, or an inline script that opens a file for writing (best effort). A command's shape is its program, its first plain word and its flags, with paths, numbers, quoted strings and other arguments as placeholders; commands joined by && or ; are counted apart, a pipeline as one. An inline script is code given to python, node, ruby, perl or php with -c or -e, or on stdin from a heredoc; it is grouped by its code with whitespace, comments and literals left out. Reads are the Read tool and cat, head, tail and sed -n on a file, relative to the session's work tree. Check and job requests count run_check and start_job calls by name, including calls to keep waiting or restart. They count requests, even if refused. A list shows only what was called more than once, most sessions first, then most calls: one session looping can call a thing many times, many sessions calling it is what a tool would save.\n\nWith --transcripts or --checkout the same report comes from Claude Code's transcript files, and log.db and state.db are not read. Each file is one session, in no unit, so two files never count as one session. They are listed under the kind transcript. A subagent's file, one whose every tool call is on a line marked isSidechain, is a session of its own and is listed apart under the kind subagent. Reads are relative to the directory on the call's own line (cwd), which can change within a session. A line that is not JSON, such as the last one of a session still running, is skipped, and a file with no tool call is not counted.\n\n--checkout finds the folders in Claude Code's projects directory: projects in CLAUDE_CONFIG_DIR, or in ~/.claude when that is unset. It looks for the folder of the top of the main checkout and of every worktree git worktree list names, whichever of them DIR is in. Git does not record the main checkout of a repository whose git directory is apart from it, as after git init --separate-git-dir: from a linked worktree the report may then say it was not found, and DIR has to be the main checkout. A session started in a directory below a top has a folder of its own: name it with --transcripts. Claude Code names a folder after the directory, with each / and . written as -. Worktrees in the state directory are left out, since a lane's sessions are already in the log.\n\nIt also looks at every folder whose sessions ran in a directory that is gone, as after a worktree was removed. It reads one when a transcript in it links a pull request of a GitHub repository that a remote of this one names, or has a worktree line that names a checkout of this repository as the one it was made from, and says by which. The folder's name is no proof. One whose transcripts name only another repository is counted as left out, and so is one whose directory was in a state directory. One that says neither is counted under may belong here: read it with --transcripts."
    )]
    Tools(ToolsAsked),
    #[command(
        about = "Per tool the factory serves its sessions, such as start_job or one of its own: calls, sessions, refusals by reason, the time a call took and answers cut, most refusals first",
        after_help = "Reads the tool.called events in log.db, which the factory's server logs for each call it answers, in a lane's session, a review and a session someone opened alike. It is for the author of a tool: a reason that comes back says what agents get wrong about it. A call to a tool the session was not offered is not among them.\n\nA reason is the first line of the refusal, with a path as <path> and a number or an id as <n>, so that refusals that differ only in those count as one. A reason too long for the log ends in …. It is unknown for a call logged by a wf that did not keep it yet, and after facts forget removed it. The time is unknown for such an older call too, and the median and the longest are of the calls whose time is known, which TIMED counts.\n\nThe tools are listed a second time by their median time, slowest first. A tool that waits by design, such as job or run_check, comes after all others there and is marked, since its time says how long the thing it waited for took."
    )]
    ServedTools(ServedToolsAsked),
    #[command(
        about = "List the commands that took more than 20 seconds in at least three past Claude Code sessions, with the lines of Rust that make each a job of the factory",
        after_help = "Changes no file: which of them becomes a job is yours to choose. It reads the transcripts that report tools --checkout reads, with the same folders left out, and leaves no state directory behind. A session counts once with all its subagents.\n\nWhat a session typed is first cut down to what a job would run: without the filter it was piped into, such as tail or grep, without output sent to a log, without timeout, and without the cd to the checkout's top, echo and look at a file around it. Several commands in one call stay together, since the transcript has one time for them all. The commands are then grouped by their shape, as in report tools: the program, its first plain word and its flags. The lines hold the command of the group that most sessions typed, and the others are named under it.\n\nThe time of a call goes from its line in the transcript to its answer's, so a wait for a permission is in it. The usual time is the median, and it and the longest are of good runs alone: those that did not fail, were not cut off at the shell's or timeout's limit and did not go to the background. A pipe hides whether a command failed, so a failed run behind one counts as good. A call that took longer than the shell lets a command run waited for something else and is not counted. The time limit in the lines is three times the longest good run, rounded up to a minute. A command with no good run gets no lines, but the job run command that measures it.\n\nThe memory in the lines is the highest peak wf recorded for the same command as a job here. When it recorded none, the lines say so and give the job run command that would measure it.\n\nLeft out are the commands that are already a job, a check or a dev server of this factory, those that run this factory or start a job, and those that only sleep or wait. A check that only a program of the factory names in its own code is not known here. Also left out is a slow call that cannot be read as one command a job could run, such as a loop, one with a variable of the session's shell, one that sleeps first, one that shells may read differently or one in another folder: those are counted at the end. So is a call in a folder that is gone, unless the folder its session started in is gone too: that one is then taken for the top of a removed checkout.\n\nWhat needs a shell is given to sh -c, or to bash -c when sh lacks something in it, such as source.\n\nAn argument that looks like a secret or lies in a home folder is written as LEFT_OUT, and the lines say so.\n\nWith --json it prints one object: checkout, commands, not_read_as_one_command and peaks_not_read, which says why no peak could be read, or is null. Each command has shape, command, sessions, runs, good_runs, usual_ms, longest_ms, memory_peak, arguments_left_out, others_of_this_shape, declare (the lines of Rust, or null) and measure_with (or null when a peak is known)."
    )]
    HeavyCommands(HeavyCommandsAsked),
    #[command(
        about = "List what others decided for the operator in a run, oldest first: when, who, the action, on what, and why",
        after_help = "Reads the owner.acted events in log.db, which every operator command logs, and the runs in state.db. A run's list goes on until the next run starts, so what was decided after it ended is in it. What was decided before the first run is in no list. Titles are as they stood when the decision was made. --json gives each event whole, with what stood at the time: a unit's state and latest note, or a run's lanes and stop time before and after. For operator commands in every run, see log --name owner.acted."
    )]
    Decisions(DecisionsAsked),
    #[command(
        about = "List every instruction file in a repository: its words, which agent app reads it and when, and what every session of each app carries",
        after_help = "It covers Claude Code, Codex and Cursor, changes no file, needs no factory and leaves no state directory behind. It lists AGENTS.md, CLAUDE.md and what they import, rules, skills and commands, from the files git tracks and the new ones git does not ignore. The apps also read what git ignores, so a file with a fixed name, such as CLAUDE.md, CLAUDE.local.md, AGENTS.md or AGENTS.override.md, is listed when git ignores it too, at the top and in every folder with a file git does not ignore, there or further down. Rules, skills and commands that git ignores are left out.\n\nWHEN is for a session started at the top of the repository. In every session: the app hands it over at the start. Working in a folder: once the session touches a file there. Started in a folder: only a session started there gets it. For certain paths: once the session touches a file that matches. When the model picks it: the session has seen its description, or for Codex its name and path, and opens the rest itself. READS is the words that app takes from the file then, so it leaves out front matter, for Claude Code also block comments, and for Codex what is past the first 32 KiB.\n\nThe rules are those each app has without settings: claudeMdExcludes, Codex's project_doc_fallback_filenames and the like are not read. Files above the repository or in the home directory, subagents and plugins are not listed. Copies are files with the same text at different paths; a link is not a copy, and is named under READ AS.\n\n--needed asks which part of them earned its words. It splits each file every session reads at its headings and list items, takes the paths and commands a part names in code spans, and counts the past Claude Code sessions of the checkout that read, searched, changed or ran something at or below such a path, worked in such a folder, or ran such a command, with whatever further arguments. A part nested in another is counted on its own, without its words. A name that only stood in the output of a search or a listing, in a command that only lists names, such as ls or git ls-files, or in the name of a branch does not count. For a skill's or command's description it counts the sessions in which the model opened it with the Skill tool or read its file; one a person called up by typing its name is not counted, since that needs no description. Parts are listed costliest first, by their words times the sessions that did not need them, and with fewer than 10 sessions in the order of the files.\n\nA part in which no path or command is recognised is listed last as cannot tell: that says nothing on whether it was needed, and its code spans that were not recognised are listed below the table. A code block is no code span. A code span counts as a path when it is in the repository or is spelled as one, such as infra/ or src/a.rs, and as a command when it begins with a well-known program, a file of the repository, or a program a past session or a check of the repository ran, so a less known one that no session ran is not recognised, nor is one that stands alone as a single word. npm test and npm run test are one command, and so are the two forms of pnpm, yarn and bun. A word in capitals that is no name in the repository, or one in angle brackets, stands for anything. ALREADY HELD names the checks of the repository, those repo-checks lists with a kind and not from convention alone, and the lints, that the part names. Lints are those switched on by name in Cargo.toml or in the settings of ruff, Flake8, Pylint, mypy, ESLint, Oxlint, Biome, Stylelint or markdownlint, and what clippy.toml disallows.\n\nThe sessions are those report tools --checkout reads, with the same folders left out: a lane's sessions in the state directory are not among them. A session counts once with all its subagents, and one with no tool call is not counted. A few sessions are no proof that a part can go.\n\n--conflicts finds instructions that may disagree, for a reader to judge. It reads these files whole except for front matter, and the repository's guides, the files guides/NAME.md that begin with +++ and have a cue. It splits them into sentences and takes the names in their code spans: a command with its first words, an environment variable, or a path. Code blocks are not read. A name is forbidden where the words of its own sentence say so of it, such as never, do not, must not, avoid, instead of or is not allowed. In \"Never edit `gen/`; run `make gen`\" only gen/ is, and in \"Never push without `make test`\" nothing is. A ban in a heading or in the sentence before does not count. Each name one file forbids and another names without forbidding it is listed with the sentences of both and the apps that read each. A condition, such as outside CI, stays in the sentence and is not judged. A command counts as named by a longer one that begins with it, and a path by one below it. A file that forbids the name too is not listed.\n\nA pair that no single session sees is listed apart: no app reads both files, or Codex would have to start in two folders at once. A guide counts as read by every app, since the factory's hooks hand it over. A guide whose text is in another document is listed as not counted. A command is recognised as --needed does, but without past sessions: it begins with a well-known program or one the repository's checks run, is a file of the repository, stands right after run somewhere in these files, or begins a forbidden code span of several words. A name in capitals with no underscore, such as `PORT`, is a variable only if one of the files also writes it with $ or =, puts it right after set, export or unset, or calls it a variable. A forbidden code span that is none of these is listed at the end as not recognised, and was not looked for in the other files."
    )]
    Instructions(InstructionsAsked),
}

#[derive(Debug, clap::Args)]
pub struct InstructionsAsked {
    #[arg(
        long,
        value_name = "DIR",
        default_value = ".",
        help = "A directory in the repository to list, which is listed whole from its top"
    )]
    pub checkout: PathBuf,
    #[arg(
        long,
        help = "Show instead, for each heading's section and list item of the files every session reads and for each skill's description, its words and how many past sessions needed it; suggests and changes nothing"
    )]
    pub needed: bool,
    #[arg(
        long,
        conflicts_with = "needed",
        help = "Show instead each command, environment variable and path in a code span that one file tells agents not to use and another names without saying so, with both sentences; judges and changes nothing"
    )]
    pub conflicts: bool,
    #[arg(
        long,
        requires = "needed",
        value_parser = parse_report_window,
        help = "With --needed, only tool calls made this recently, such as 2h or 7d (each day is 24 hours)"
    )]
    pub since: Option<SignedDuration>,
    #[arg(
        long,
        requires = "needed",
        value_name = "DIR",
        help = "With --needed, read Claude Code's .jsonl transcripts in this folder and every folder below it too. Give it again for each further folder; a file in two of them is read once"
    )]
    pub transcripts: Vec<PathBuf>,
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
        help = "Only what this one decided, such as overseer-2, or `operator` for the operator's own decisions"
    )]
    pub by: Option<String>,
    #[arg(long, help = "Include what the operator decided")]
    pub all: bool,
}

#[derive(Debug, clap::Args)]
pub struct ServedToolsAsked {
    #[arg(long, value_parser = parse_report_window, help = "Only calls answered this recently, such as 2h or 7d (each day is 24 hours)")]
    pub since: Option<SignedDuration>,
    #[arg(
        long,
        default_value_t = 10,
        help = "Show at most this many reasons for each tool, those with most calls first"
    )]
    pub top: usize,
}

#[derive(Debug, clap::Args)]
pub struct HeavyCommandsAsked {
    #[arg(
        long,
        value_name = "DIR",
        help = "Read Claude Code's transcripts of the git checkout at this directory and of each of its worktrees, removed ones too; the current directory's, unless this or --transcripts is given"
    )]
    pub checkout: Option<PathBuf>,
    #[arg(
        long,
        value_name = "DIR",
        help = "Read Claude Code's .jsonl transcripts in this folder and every folder below it. Give it again for each further folder; a file in two of them is read once"
    )]
    pub transcripts: Vec<PathBuf>,
    #[arg(long, value_parser = parse_report_window, help = "Only calls made this recently, such as 2h or 7d (each day is 24 hours)")]
    pub since: Option<SignedDuration>,
    #[arg(
        long,
        default_value_t = 10,
        help = "Show at most this many commands, those of most sessions first"
    )]
    pub top: usize,
}

#[derive(Debug, clap::Args)]
pub struct ToolsAsked {
    #[arg(
        long,
        help = "Only units of this kind, such as unit or review; subagent for the calls of subagents; with --transcripts or --checkout, transcript or subagent"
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
        help = "Read Claude Code's transcripts of the git checkout at this directory and of each of its worktrees, removed ones too, in place of the log, and say which folders were read, which worktrees had none and which folders may belong here; --transcripts adds more folders"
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
            ReportCommand::ServedTools(_) => "report served-tools",
            ReportCommand::HeavyCommands(_) => "report heavy-commands",
            ReportCommand::Decisions(_) => "report decisions",
            ReportCommand::Instructions(_) => "report instructions",
        }
    }
}

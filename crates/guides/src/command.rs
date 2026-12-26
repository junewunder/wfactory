use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::ask;
use anyhow::bail;
use clap::{ArgGroup, ArgMatches, Command, FromArgMatches, Subcommand};
use instructions::{App, beside_code};
use jiff::SignedDuration;
use serde_json::{Value, json};
use wf::{Factory, Hand};

use crate::checkout::{InCheckout, files_in, in_checkout, tree_around};
use crate::cues::uses;
use crate::examples::{self, Counts};
use crate::given::ForUnits;
use crate::guide::{Guide, Read};
use crate::limits::never_given_together;
use crate::names::Unsure;
use crate::tried::{self, Tried};
use crate::{NAME, covering, idle, names, notes, personal, private, retired, tested, used};

const HISTORY_NOT_CHECKED: &str = "History was not checked, since this clone does not have all of it: a path that a commit moved or removed is listed as unsure. Get the rest with git fetch --unshallow, or in a workflow check out with fetch-depth: 0";

const NOT_ASKED_FOR: &str = "its before stops edits alone, and the factory's code does not ask for that, so it is given after the edit: name it in MAY_STOP_EDITS of the factory's guides::ForUnits, add the commands it is about, or leave out before";

#[derive(Subcommand)]
enum GuideCommand {
    #[command(
        about = "List this checkout's guides, what calls for each and the questions nothing answered",
        after_help = "A guide is guides/NAME.md in any folder of the repository. Its paths are globs relative to the folder that holds guides. It begins with a line +++, then cue = \"One line on when it applies.\" and paths = [\"src/**\"], words = [\"some words\"], commands = [\"git worktree add\"], reads = [\"vendor/**\"], uses = [\"streams@3\"], finished = { changed = [\"web/**\"], untouched = [\"mobile/**\"] } or failed = { check = \"tests\", output = \"some text it printed\" }, one or more of them, then another line +++ and a body of at most 200 words. A line reason = \"...\" beside the cue may say why no check can hold what the guide asks. A line before = true beside commands or paths has the guide stop a call, as told below. A line quotes = [{ file = \"src/a.rs\", words = \"words that stand there\" }] names what the guide leans on: guides check fails once the words leave the file, which is named relative to the folder that holds guides. Line breaks and runs of spaces do not count. A line followed = { command = \"cargo xtask machines\" }, followed = { path = \"machines/**\" } or followed = { check = \"tests\" }, or else avoided = { command = \"git stash\" }, says how one can tell that a session did what the guide asks, and guides used counts it. The command is written as in commands, the path as in paths, and the check by the name run_check takes.\n\nA code block may say after its language that it must work, as in ```sh runs, or that it is shown as a mistake and must fail, as in ```sh fails. guides check --run runs those, and a session does not get the word.\n\nInstead of a body, a line from = \"docs/a.md#a-heading\" beside the cue names a document, or with # and a heading's anchor as GitHub makes it, one section of it, relative to the folder that holds guides. A session gets that text as it stands in the checkout. Of a text over 200 words it gets the path, the first paragraph and the headings, and is told to read it before it goes on. One guide may give each of several areas its document: below the cue write [[areas]], paths = [\"src/**\"] and from = \"docs/a.md\" for each. Each area is listed, and given once, on its own.\n\nA session gets the body once in each context, after it first edits a file there under the paths. One a person opened also gets it after a shell command that changed such a file, and with a message the person typed that says one of the words. Words count whole and in their order, in any case, but not as part of a longer name such as target/release, nor in a code block, a quote or a pasted log. With commands, a session gets it after a shell command that ran one of those programs with those first arguments in the folder that holds guides or below it, also behind a cd, a wrapper such as sudo, or git -C, and not when the words are only text, as in echo or grep. A program written with a slash, such as ./release.sh, is that file relative to the folder that holds guides, run from anywhere, also with sh. With reads, whose globs are written as in paths, a session gets it after it reads such a file with its app's read tool or in the shell, such as with cat or a grep that names the file, or enters a folder with cd whose files they match. A search of a folder is no read. With uses, a session gets it after an edit in the folder that holds guides or below it of a Rust, TypeScript, JavaScript or Python file that imports one of those packages, whichever line was edited and also when the edit took the import out, or after one that adds the package to a Cargo.toml, package.json or pyproject.toml. What an edit took out or added is told from the last commit. Imports are read line by line: a crate that only a path in the code names, with no use line, is not seen. Write the package as the code imports it, without a path inside it. Where manifests and lock files have it under another name, write that after from: uses = [\"yaml from pyyaml\"], or with a version uses = [\"yaml from pyyaml@6\"], looks for imports of yaml, and for pyyaml in manifests and lock files. After an @ may stand the version the guide is about, as far as it matters: streams@3 is every 3, streams@3.1 every 3.1, and streams@>=3 <5 a range. The version there is read from the nearest Cargo.lock, package-lock.json, pnpm-lock.yaml or uv.lock at or above the file, as the one the file's own package uses where the lock file tells. In another version the guide is not given. Where no lock file tells, as when the package was just added to a manifest and the lock file does not have it for that package yet, it is given and says which version it was written for. A guide with several of these comes once, at the first that matches.\n\nWhat a hook adds before a call is shown beside its result, too late for a command that cannot be taken back. With before = true, the first call in a conversation that would run one of the guide's commands, or edit a file under its paths with an editing tool, is stopped: it does not run, and the session gets the body and is told that the same call will now go through. No later call is stopped by that guide in that conversation, whatever its arguments and also after a compaction, which brings the body after a matching call as for any other guide. A subagent's conversation is its own. A session that had the guide already is not stopped, and neither is one whose stop cannot be recorded, since it would then be stopped again and again: the call runs with the body beside it. The body of a stop is given whole whatever the limits below, and counts towards the 1500. A stop costs a call, so those guides are marked here, and one with paths and no commands stops only when the factory names it in MAY_STOP_EDITS of its guides::ForUnits. It judges nothing and never holds a call for good: that takes a guard. A shell command that changes a file under the paths is not stopped, since what it changes shows only once it ran.\n\nWith finished, a session gets it when it is about to finish and changed a file under changed and none under untouched: one a person opened at its stop, which it holds once, and a lane's before its work is handed in, where the first submit with done is refused once. A lane's session that submits through the shell, or runs in Codex without hooks, is not reminded. With failed, a session gets it at the end of the answer in which run_check or job tells it that a check or a job failed: one with the name under check, one that printed the text under output on one line anywhere in its whole output, or, with both, one of that name that printed it. A pass and a run with no verdict bring nothing. No hook is needed for it. A subagent's call counts as its parent's here. For anything else a subagent has a context of its own, and a compaction starts a new one. A guide that is not whole is not listed: guides check says why.\n\nA session gets at most 400 words of guides at one moment and 1500 in one context, unless its factory sets LIMITS in its guides::ForUnits. When more apply, those that fit are given whole, the closest first: the one whose paths or reads leave the least of the file's path open, and among equals by file name. Each of the others is named once in a context, by its cue and its file, and is given whole at a later moment that calls for it and has room. At the finish it is named and does not hold the session again. What ask_guides answered counts towards the 1500 and is never held back.\n\nWhere the factory gives instructions kept beside the code, such as services/a/AGENTS.md or a rules file with paths, they are listed after the guides, each with the paths it is about and the apps it is written for. A session gets one, on the same terms as a guide with paths, only where its own app does not load it, the outermost first. The files at the top of the repository are never given, and a session in Copilot CLI or Gemini CLI gets none. A factory gives them by calling guides::register_for with guides::WithInstructions<U>, where U is what it would pass otherwise, such as guides::EveryGuide; they go to a unit's session whatever guides U chose for it.\n\nThe questions listed after the guides are those a session asked with the tool ask_guides, where the factory offers it, and no passage answered: they are the guides that are missing. One that a guide here would answer now is left out. ask_guides matches words, so a page under many headings answers better than a few long sections.\n\nGuides of your own stay out of the repository: put them in wf/guides in $XDG_CONFIG_HOME, or in ~/.config where that is not set. A file wf/guides/NAME.md there is for every repository, and wf/guides/HOST/OWNER/REPO/NAME.md, such as wf/guides/github.com/ada/toy/NAME.md, for the one whose remote origin is at that address, in lowercase and without .git, wherever its checkouts are. guides list --personal names both folders. They are written as the others are, but their paths and from are relative to the top of the checkout. Only sessions a person opened on this machine get them, never one the harness started, in a lane or to settle a conflict. They come after the repository's guides, introduced as that person's preference, and count towards the same limits. The log keeps the guide's name and none of its text. They are listed apart, with what is wrong with them, and --json leaves them out without --personal. wf writes nothing there."
    )]
    List {
        #[arg(
            long,
            help = "Show your own guides also with --json, and name the folders they are read from"
        )]
        personal: bool,
        #[arg(
            long,
            value_name = "DURATION",
            value_parser = wf::parse_report_window,
            conflicts_with = "personal",
            help = "List only the repository's guides that no session got in the last DURATION, such as 60d, and those whose paths match no file git tracks, each with why it is listed. A guide added in that time is listed only for its paths. One a session was offered or told to read counts as got. With no log here of any session, only the paths are judged"
        )]
        idle: Option<SignedDuration>,
    },
    #[command(
        about = "Say what is wrong with this checkout's guides, also what they name that is gone, and fail if anything is",
        after_help = "Run it in the gate: a session is given the other guides and hears nothing of one that is wrong. It warns, and does not fail, when the guides that apply to one file by their paths are too long to be given together.\n\nOf what a guide names, its code spans and links are checked, and no code block. Where from names a document, the whole of it is checked, or the whole section, also where a session is given only its first paragraph. A path fails when git's history held it and it is gone now, and the message gives the new path where git saw it move. A link to a file that is not here fails too, as does a quote whose words left their file. A path is looked for from the guide's folder and from each folder above it. A path that is not here and was never committed, or that git ignores now, is listed as unsure and fails nothing: it may be an output, an example or a placeholder. A clone without its whole history says so, and lists what it cannot tell as unsure. In a workflow, check out with fetch-depth: 0.\n\nOf commands, just RECIPE, cargo xtask VERB and a script run through npm, pnpm or yarn are checked, by reading the justfiles, the package.json files and the sources of xtask, and none is run. Every justfile and package.json of the repository counts. A verb counts as there while a source of xtask has it as a text or as the name of a variant. A recipe, a script or a verb whose whole file was removed, in any folder, fails when some commit had it there. Without run, a word after pnpm or yarn may be a program a package brings, so it fails only when it once was a script. In an instruction file, which may be copied from elsewhere, a recipe or a script fails only when this repository once had it. Other commands are not checked.\n\nA guide whose uses names a version fails once the lock files git sees here hold that package only in others. Where none holds the package, the version is listed as unsure. A package that lock files have under another name than the code imports is looked for by that name when uses gives it, as in yaml from pyyaml@6.\n\nA guide is for everyone who has the repository, so one fails when a line holds a path in a person's home directory or an email address, except stand-ins such as /home/user and a@example.com. While no commit has the guide, it also fails when it holds this machine's own name or home directory, which no other machine could tell. A line that guides from-notes marked fails until the mark is gone.\n\nA guide leaves with guides retire. One the checkout started with, at its last commit in common with the default branch, and that is gone now fails without an entry in guides/retired.toml, unless its text is unchanged in a new file of guides. A guide with a name that has an entry fails too, with the reason it went. Where the clone cannot tell what the default branch has, it says so and compares nothing. A factory that keeps such a list elsewhere names it in RETIRED_ONES_ARE_KEPT_IN of its guides::ForUnits, and neither is judged here.\n\nA person's own guides are not looked at, so they never fail a gate: guides list says what is wrong with them.\n\nWith --run each code block marked runs or fails, as in ```sh runs, is run by sh or bash with -e, so its first command that fails ends it; of a pipe only the last command counts. One marked runs must exit with 0, and one marked fails must not. Each starts at the top of a copy of its own of the tracked files as they stand, uncommitted edits included, which is a git repository of one commit with no remote. Files git ignores, such as builds, are not in it. WF_ variables and the ids of the conversation are cleared, and the rest of the environment is yours, HOME too. One that reads its standard input fails, as does one over --limit, and what it leaves running is ended. Without --run nothing is run."
    )]
    Check {
        #[arg(
            long,
            help = "Check in the same way what the instruction files name, such as AGENTS.md, CLAUDE.md, rules and skills. wf report instructions lists them"
        )]
        instructions: bool,
        #[arg(
            long,
            help = "Also run the examples marked runs or fails, each in a throwaway copy of the tracked files"
        )]
        run: bool,
        #[arg(
            long,
            value_name = "DURATION",
            requires = "run",
            default_value = "10s",
            value_parser = wf::parse_report_window,
            help = "With --run, stop an example after this long and fail"
        )]
        limit: SignedDuration,
    },
    #[command(
        about = "List the notes Claude Code keeps on this machine about this checkout, sorted by whether each could be a guide, or draft a guide from one",
        after_help = "Claude Code writes what it learns about a repository into memory/ in a folder of its own on this machine. The folders looked in are those report tools --checkout reads transcripts from: of the main checkout and its worktrees, but not of worktrees in the state directory or since removed. MEMORY.md, the index of the notes, is left out, and so are folders inside memory/.\n\nEach note is listed once, by its title and file, under the first that holds: it is marked as being about the person (type: user); it names a file or folder git sees here, or a command, so a guide could have a cue; it names a path that git's history held and that is gone; or none of these. A path counts in a code span or a link, and one with a / also in plain text. A command counts in a code span, when it begins with a well-known program and says more than its name. The kind the app gives a note is the only sign of the person that is read, so a note under another heading may be about one too.\n\n--draft writes the note's whole text, uncommitted, with paths and commands filled in from what it names. It is a start to edit: guides check says what is still wrong with it, such as more than 200 words. Each line with a home directory path, an email address or this machine's name is marked, and guides check fails until those lines are reworded and the marks are gone. Names of people and anything else private are not recognised: read the draft before you commit it. No note is ever changed."
    )]
    FromNotes {
        #[arg(
            long,
            value_name = "NOTE",
            help = "Write this note, named by its file as the list shows it, to guides/NAME.md for a person to edit"
        )]
        draft: Option<String>,
    },
    #[command(
        about = "Take a guide away and keep in guides/retired.toml why, and how many sessions got it",
        after_help = "It deletes the guide's file and adds an entry with its name, the day, the reason, to how many sessions the log here shows it was given, when last, and the day that log begins. With no log here of any session, the entry says unknown. Both changes are left uncommitted: commit them together. For a guide whose file was already deleted it adds the entry.\n\nguides check then refuses a guide of that name and prints the reason. To have the guide back, take its entry out."
    )]
    Retire {
        #[arg(value_name = "NAME", help = "The guide, named as guides list shows it")]
        name: String,
        #[arg(
            long,
            value_name = "TEXT",
            help = "Why nobody needs it any more, for whoever would write it again"
        )]
        because: String,
        #[arg(
            long,
            value_name = "TEXT",
            help = "The check, guard or guide that took over"
        )]
        replaced_by: Option<String>,
    },
    #[command(
        about = "Show which sessions got each guide, which were only told of it and opened it, and which attempts were offered it",
        after_help = "An attempt counts once per guide, across all its sessions. A Read or a shell command that reads or searches the gathered guide file counts as an open. This includes commands passed to sh, bash or zsh with -c or -lc. Each delivery, by a hook or with the answer about a failure, counts separately, even when the attempt had no offer, and also in a session with no unit. A guide the log names and this checkout does not have is shown without its cue, and as gone where no file of its name is left. A person's own guides are left out.\n\nBelow that come the sessions that got it whole, each once, also when it came again after a compaction: those of lanes, and those people opened, which are all that no lane ran. Each delivery says what brought it, by its key in the guide or question for an answer of ask_guides, and how long after the session's start and after how many of its own calls, and whether it stopped the call. A session that was only told to read the file, for want of room, is listed apart. It opened the file when the agent that was told read or searched it later, in the same ways as above. A read before that does not count.\n\nStart, calls and reads come from Claude Code's transcripts of this checkout and its worktrees. Without a transcript, or outside a checkout, the start of a lane's session comes from the log and the rest is unknown, null in --json. Where the guide has followed or avoided, the sessions that got it are counted that did so afterwards: that ran the command, changed a file under the path or were told by run_check that the check passed, or that did not run the command again. What came before the guide does not count. Beside it stands the same count for the sessions from before the guide existed whose calls or requests its cue matches, counted from the first match: the guide began with the commit that added its file, also under an earlier name in the same folder, or with the first session that was told of it. --since does not limit these. Reviewers are not among them, nor does failed match any, since what a check printed is not kept with a session. A session that made at most one call after the guide or the match is left out. One without a whole transcript is not known, unless what could be read settles it. What a subagent did counts, a call that was refused does not, and a file that only a script changed is not seen. A session still open counts as it stands. With fewer than ten sessions on a side no comparison is given, and a comparison shows no cause, since other things changed too. Guides that five sessions or more got and did not follow are listed again at the end."
    )]
    Used {
        #[arg(
            long,
            value_name = "DURATION",
            value_parser = wf::parse_report_window,
            help = "Limit offers, opens, deliveries and what was only named to the last DURATION, such as 2h or 7d"
        )]
        since: Option<SignedDuration>,
    },
    #[command(
        about = "Show which guides an edit, a command or a request would bring, or how many past sessions each would have come to",
        after_help = "Nothing is run or changed, and no guide is recorded as given.\n\nWhere a guide with before = true would stop the call, that comes first, and then what the call would bring once it is sent again.\n\nWith --edit, --command or --request it prints what a session someone opens now in this folder with Claude Code would get, word for word and within the limits guides list tells of, and then, for each other guide that such a thing can call for, why it does not. A path need not exist yet. Of a command, the files count that its words name as changed: what a script changes shows only once it ran. What it runs and reads is taken from its words too. A file git ignores does not count, though an edit of it does. An edit also brings the instructions kept beside the code, where the factory gives them. Guides of your own are among both, except in a session the harness started.\n\nWith --since it holds today's guides of the repository, or the one of NAME, against the sessions that went on in that time: those someone opened, from Claude Code's transcripts of this checkout and its worktrees, and those of lanes from the log. Reviewers are left out. A session counts once, at the first thing in it that called for the guide. A subagent's calls count for its session, and are numbered apart. A guide only words call for is held against the sessions someone opened, since a lane's prompt brings none. A lane's session counts as though the factory gave it every guide, and only the files its editing tools changed call for one with paths there. Of a command that names a file which this checkout ignores today, that file does not count either. What a file imports, and in which version, is read from this checkout as it stands, and what an edit added to a manifest is not tried. Whether a path it names is a file or a folder is looked up in this checkout where the one of then is gone. A guide the limits would only have named counts as one that came. finished is judged once, by what the whole session changed. failed is not tried, since what a check printed is not kept with a session.\n\nA session with a transcript, or a line of it, that cannot be read is counted apart, unless what could be read called for the guide. So is a lane's session where the log kept only the start of an edit or, for a guide with finished, commands or reads, of a command, since that call may have brought the guide. A guide that would have come to more than half of the sessions, or to none, is marked. Of what was said and done in a session only the path or command that matched is printed, or which of the guide's own words did.",
        group(ArgGroup::new("what").required(true).args(["edit", "command", "request", "since"]))
    )]
    Try {
        #[arg(
            value_name = "NAME",
            requires = "since",
            help = "With --since, look only at this guide"
        )]
        name: Option<String>,
        #[arg(
            long,
            value_name = "PATH",
            help = "Show what an edit of this file would bring"
        )]
        edit: Option<PathBuf>,
        #[arg(
            long,
            value_name = "TEXT",
            help = "Show what this shell command would bring, without running it"
        )]
        command: Option<String>,
        #[arg(
            long,
            value_name = "TEXT",
            help = "Show what a message with this text would bring"
        )]
        request: Option<String>,
        #[arg(
            long,
            value_name = "DURATION",
            value_parser = wf::parse_report_window,
            help = "Look at the past sessions of the last DURATION, such as 2h or 30d"
        )]
        since: Option<SignedDuration>,
    },
    #[command(
        about = "Name the guides whose paths cover some files, or everything this branch changed, each with the files it covers",
        after_help = "Files are judged by the paths of the repository's guides alone, and need not exist. A folder stands for every file git sees below it. Guides of your own and instructions kept beside the code are not named.\n\n--changed takes what differs from the last commit in common with the default branch, also what is staged, unstaged or in new files git does not ignore. A renamed file counts under both its names. A guide that changed itself is judged as it is and as it was, so one that was removed, or whose paths no longer cover a file, is still named. It is shown as changed, and so is one whose document under from changed.\n\nA program gets the same from guides::for_files and guides::for_changed, and for one commit from guides::for_commit.",
        group(ArgGroup::new("which").required(true).args(["paths", "changed"]))
    )]
    For {
        #[arg(
            value_name = "PATH",
            help = "A file or folder, relative to the folder you are in"
        )]
        paths: Vec<PathBuf>,
        #[arg(
            long,
            help = "Take what differs from the merge base with the default branch, uncommitted work included"
        )]
        changed: bool,
    },
    #[command(
        about = "Give a guide's small tasks to sessions with it and without it, and fail unless those with it did better",
        after_help = "This starts real sessions of the factory's default worker, one after another, and they count towards the plan's usage. Without --yes it says how many it would start, starts none and fails. No gate should run it.\n\nA case of guides/NAME.md is a folder guides/NAME/CASE/ that git sees. Its case.toml has prompt = \"the task\" and check = [\"sh\", \"-c\", \"grep -q word out.txt\"], the command that judges what the session left: exit 0 passes, 75, 126 and 127 give no verdict, and any other exit fails. It may have time_limit = \"15m\", the usual one, for each session and each check, and control = true. Its folder files/ holds the small tree the session starts from, which stands for the folder that holds guides, so the guide's paths are relative to its top. Write a task that sessions get wrong without the guide. A control is one they get right either way, and shows that the guide does no harm: it must pass every time, both ways.\n\nEach run gets a new copy of files/ outside the checkout, a git repository with no commit and none of the checkout's other files. With the guide, the copy also holds its file and the document its from names. Both are taken out again before the check runs, unless files/ has the document itself. The check runs at the top of the copy and finds the case's folder in $GUIDE_CASE, so what the session should not see can be kept there. In both kinds of run .claude/settings.json asks this factory's hooks. A worker whose sessions do not ask them never gets the guide.\n\nA run has no verdict when the guide never reached its session, when the session did not end by itself within the limit or ended with an error, and when the check could not run. A case with such a run is not compared, unless sessions without the guide all passed, which already shows that it proves nothing. Sessions and checks run as jobs, and each line names the file with what the session printed. Ctrl-C stops the one that runs. The copies are removed."
    )]
    Test {
        #[arg(value_name = "NAME", help = "The guide, by the name guides list shows")]
        name: String,
        #[arg(
            long,
            value_name = "N",
            default_value_t = 3,
            value_parser = clap::value_parser!(u32).range(1..),
            help = "Run each case N times with the guide and N times without it"
        )]
        runs: u32,
        #[arg(long, help = "Start the sessions")]
        yes: bool,
    },
}

pub fn register<U: ForUnits>(factory: Factory) -> Factory {
    factory.command(
        GuideCommand::augment_subcommands(
            Command::new(NAME)
                .about("List, check and try the repository's guides, and report on their use"),
        )
        .subcommand_required(true),
        run::<U>,
    )
}

fn run<U: ForUnits>(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    match GuideCommand::from_arg_matches(matches)? {
        GuideCommand::List {
            idle: Some(within), ..
        } => idle::list(within, U::MAY_STOP_EDITS, hand),
        GuideCommand::List {
            personal,
            idle: None,
        } => list::<U>(personal, hand),
        GuideCommand::Check {
            instructions,
            run,
            limit,
        } => check::<U>(instructions, run.then_some(limit), hand),
        GuideCommand::Retire {
            name,
            because,
            replaced_by,
        } => match U::RETIRED_ONES_ARE_KEPT_IN {
            Some(list) => bail!(
                "this factory keeps the guides it took away in {list}: take the guide out and add it there"
            ),
            None => retired::retire(&name, &because, replaced_by.as_deref(), hand),
        },
        GuideCommand::FromNotes { draft: None } => notes::list(hand),
        GuideCommand::FromNotes { draft: Some(note) } => notes::draft(&note, hand),
        GuideCommand::Used { since } => used::show(since, U::GIVES_INSTRUCTIONS, hand),
        GuideCommand::For { paths, .. } => covering::show(&paths, hand),
        GuideCommand::Test { name, runs, yes } => tested::run(&name, runs, yes, hand),
        GuideCommand::Try {
            name,
            edit,
            command,
            request,
            since,
        } => {
            let tried = edit
                .map(Tried::Edit)
                .or(command.map(Tried::Command))
                .or(request.map(Tried::Request));
            match (tried, since) {
                (Some(tried), _) => tried::show::<U>(tried, hand),
                (None, Some(since)) => tried::over_past_sessions(name.as_deref(), since, hand),
                (None, None) => bail!("give one of --edit, --command, --request and --since"),
            }
        }
    }
}

fn list<U: ForUnits>(asked_for_personal: bool, hand: &Hand<'_>) -> anyhow::Result<()> {
    let root = hand.root()?;
    let InCheckout { guides, faults } = in_checkout(root)?;
    let beside_code = if U::GIVES_INSTRUCTIONS {
        beside_code(root)?
    } else {
        Vec::new()
    };
    let mut human: Vec<String> = guides
        .iter()
        .map(|guide| in_words(guide, U::MAY_STOP_EDITS))
        .collect();
    if !faults.is_empty() {
        human.push(String::from(tried::SOMETHING_IS_WRONG));
    }
    if !beside_code.is_empty() {
        human.push(String::from(
            "Instructions beside the code, given to a session whose app does not load them:",
        ));
        human.extend(beside_code.iter().map(|it| {
            let apps: Vec<String> = it.read_by.iter().map(App::to_string).collect();
            format!(
                "  {} ({} words)\n    paths: {}\n    written for: {}",
                it.path,
                it.words,
                it.about.join(", "),
                apps.join(", ")
            )
        }));
    }
    let missing = ask::missing(hand.state_dir(), &guides)?;
    if !missing.is_empty() {
        human.push(String::from("Questions nothing here answered:"));
        human.extend(missing.iter().map(|missing| {
            let times = if missing.asked == 1 { "time" } else { "times" };
            format!("  {} (asked {} {times})", missing.question, missing.asked)
        }));
    }
    let mut json = json!({ "guides": with_their_files(&guides, U::MAY_STOP_EDITS), "instructions": beside_code, "faults": faults, "not_found": missing });
    if personal::the_harness_started_it(None) {
        if asked_for_personal {
            bail!(
                "a session the harness started does not get a person's own guides, nor their list: leave out --personal"
            );
        }
    } else {
        let tree = tree_around(root)?;
        let of_the_repo = guides;
        let Read { guides, mut faults } = personal::kept_for(&tree)?;
        faults.extend(personal::private_ones_named_as_the_repos(
            &tree,
            &guides,
            &of_the_repo,
        ));
        if asked_for_personal || !guides.is_empty() || !faults.is_empty() {
            human.push(String::from(
                "Your own, which only sessions you open on this machine get:",
            ));
            human.extend(
                guides
                    .iter()
                    .map(|guide| in_words(guide, U::MAY_STOP_EDITS)),
            );
            human.extend(faults.iter().map(|fault| format!("Not given: {fault}")));
        }
        if asked_for_personal {
            let every_repo = personal::for_every_repo();
            let this_repo = personal::for_this_repo(&tree)?;
            human.push(format!("Read for every repo: {}", every_repo.display()));
            human.push(match &this_repo {
                Some(folder) => format!("Read for this repo: {}", folder.display()),
                None => String::from(
                    "Read for this repo: no folder, since no remote named origin says which repo it is",
                ),
            });
            json["personal"] = json!({
                "guides": with_their_files(&guides, U::MAY_STOP_EDITS),
                "faults": faults,
                "every_repo": every_repo,
                "this_repo": this_repo,
            });
        }
    }
    hand.show(&human.join("\n"), &json)
}

fn with_their_files(guides: &[Guide], may_stop_edits: &[&str]) -> Vec<Value> {
    guides
        .iter()
        .map(|guide| {
            json!({
                "file": guide.file(),
                "guide": guide,
                "stops_a_call": guide.stops_a_call(may_stop_edits),
                "examples": Counts::of(guide.blocks()),
            })
        })
        .collect()
}

fn stops_edits_unasked(guide: &Guide, may_stop_edits: &[&str]) -> bool {
    guide.is_before_edits_alone() && !guide.stops_a_call(may_stop_edits)
}

pub fn in_words(guide: &Guide, may_stop_edits: &[&str]) -> String {
    let mut lines = vec![format!(
        "{} ({})\n  {}",
        guide.cue,
        guide.name,
        guide.file().display()
    )];
    if guide.stops_a_call(may_stop_edits) {
        lines.push(String::from(
            "  STOPS A CALL: the first matching one in a conversation, once",
        ));
    } else if stops_edits_unasked(guide, may_stop_edits) {
        lines.push(format!("  {NOT_ASKED_FOR}"));
    }
    lines.extend(
        guide
            .every_cue()
            .map(|(key, written)| format!("  {key}: {}", written.join(", "))),
    );
    lines.extend(guide.finished.iter().map(|finished| {
        format!(
            "  finished: changed {}; untouched {}",
            finished.changed.join(", "),
            finished.untouched.join(", ")
        )
    }));
    lines.extend(
        guide
            .failed
            .iter()
            .map(|failed| format!("  failed: {}", failed.in_words())),
    );
    lines.extend(guide.from.iter().map(|from| format!("  from: {from}")));
    lines.extend(
        guide
            .quotes
            .iter()
            .map(|quote| format!("  quotes: {}", quote.in_words())),
    );
    lines.extend(
        guide
            .asked
            .iter()
            .map(|asked| format!("  {}", asked.in_words())),
    );
    lines.extend(
        Counts::of(guide.blocks())
            .in_words()
            .map(|counts| format!("  examples: {counts}")),
    );
    lines.extend(
        guide
            .reason
            .iter()
            .map(|reason| format!("  reason: {reason}")),
    );
    lines.join("\n")
}

fn check<U: ForUnits>(
    with_instructions: bool,
    runs_examples_for: Option<SignedDuration>,
    hand: &Hand<'_>,
) -> anyhow::Result<()> {
    let root = hand.root()?;
    let InCheckout { guides, mut faults } = in_checkout(root)?;
    let mut unasked: Vec<String> = guides
        .iter()
        .filter(|guide| stops_edits_unasked(guide, U::MAY_STOP_EDITS))
        .map(|guide| format!("{}: {NOT_ASKED_FOR}", guide.file().display()))
        .collect();
    unasked.dedup();
    faults.extend(unasked);
    let tree = tree_around(root)?;
    let mut texts = names::of_guides(&tree, &guides)?;
    let instructions = if with_instructions {
        names::of_instructions(&tree)?
    } else {
        Vec::new()
    };
    let instruction_files = instructions.len();
    texts.extend(instructions);
    let files_here = files_in(&tree)?;
    let mut found = names::judge(&tree, &files_here, &texts, &guides)?;
    faults.extend(found.stale);
    let versions = uses::versions_still_here(tree.folder(), &files_here, &guides);
    faults.extend(versions.gone);
    let not_known = versions.not_known.into_iter().map(|(file, name)| Unsure {
        file: file.display().to_string(),
        name,
        why: String::from("no lock file here holds that package, so its version is not checked. If lock files have it under another name than the code imports, write both, as in yaml from pyyaml@6"),
    });
    found.unsure.extend(not_known);
    faults.extend(private::faults(&tree, &files_here)?);
    let of_examples: BTreeSet<String> = guides
        .iter()
        .flat_map(|guide| guide.blocks().iter().map(move |block| (guide, block)))
        .filter_map(|(guide, block)| {
            Some(format!("{}: {}", guide.file().display(), block.fault()?))
        })
        .collect();
    faults.extend(of_examples);
    let examples_run = match runs_examples_for {
        Some(limit) => {
            let all = examples::run(&tree, &guides, limit.unsigned_abs())?;
            faults.extend(all.faults);
            Some(all.count)
        }
        None => None,
    };
    let mut besides = Vec::new();
    let mut removals_checked = None;
    if U::RETIRED_ONES_ARE_KEPT_IN.is_none() {
        let judged = retired::judge(&tree, &files_here, &hand.default_branch()?)?;
        faults.extend(judged.faults);
        removals_checked = Some(judged.not_compared.is_none());
        besides.extend(judged.not_compared);
    }
    if !found.history_is_whole {
        besides.push(String::from(HISTORY_NOT_CHECKED));
    }
    if !faults.is_empty() {
        faults.extend(besides);
        bail!("{}", faults.join("\n"));
    }
    if !found.unsure.is_empty() {
        besides.push(String::from("Unsure, and no fault:"));
        besides.extend(
            found
                .unsure
                .iter()
                .map(|it| format!("  {}: {}: {}", it.file, it.name, it.why)),
        );
    }
    let files: BTreeSet<_> = guides.iter().map(Guide::file).collect();
    let count = files.len();
    let warnings = never_given_together(&guides, &files_here, U::LIMITS);
    let mut human = format!("Nothing is wrong with the guides here, {count} in all");
    let mut json = json!({
        "guides": count,
        "warnings": warnings,
        "unsure": found.unsure,
        "history_checked": found.history_is_whole,
        "removals_checked": removals_checked,
    });
    if with_instructions {
        human.push_str(&format!(
            ", nor with what the instruction files name, {instruction_files} in all"
        ));
        json["instructions"] = json!(instruction_files);
    }
    if let Some(count) = examples_run {
        human.push_str(&format!(". Examples run: {count}"));
        json["examples_run"] = json!(count);
    }
    let mut lines = vec![human];
    lines.extend(warnings.iter().map(|it| format!("Warning: {it}")));
    lines.extend(besides);
    hand.show(&lines.join("\n"), &json)
}

use clap::{Args, Subcommand};
use jiff::SignedDuration;

use super::parsers::parse_duration;
use crate::guard::INSTALLS_GIT_HOOKS;

#[derive(Debug, Subcommand)]
pub enum GuardsCommand {
    #[command(
        about = "Let one call that a guard refused go through once, by the code its refusal ended with",
        after_help = "Type it in a terminal of your own. Within 30 minutes of the refusal, the code lets the session it was shown to run that same call once, within 30 minutes from now: the same command in the same folder, or the same edit. One changed argument makes it another call, which is refused with a code of its own. Then tell the session to try again.\n\nWith --for, the guard says nothing at all in that session for that long, about any call. Given again, it replaces the length.\n\nA call that several guards refused has one code, for all of them. A code that is unknown, used or expired is refused with the ones that can still be allowed. A lane's session is shown no code, because nobody is there to type it.\n\nA session that runs this command through a tool is refused, also behind sh -c. That stops a slip and is no wall: a script that runs it gets past.\n\nWith --json it prints one object: code, session, guards, call (null for a session forgotten on request), quiet (whether --for was given) and until."
    )]
    Allow(AllowArgs),
    #[command(
        about = "List the guards in force and those the factory dropped, each with what it stops, its answer, its pack, how often it fired in the last 30 days and the agent apps it holds in",
        after_help = "The answer is the one the guard was declared with. A guard that also looks at the state may warn, refuse or say nothing about one call, and one the factory softened never refuses: where it would, the session is told that the call goes through and why it was risky. One that only watches tells the session nothing, is not counted as fired, and has its calls in guards watched.\n\nA guard is marked as new for 14 days after it was first noticed in a pack this repository already used. It is noticed at a session's start, at up and here. A pack just added marks no other guard, and one that is new through another pack stays new.\n\nA guard holds in an app when this checkout has the factory's hook for it, which mcp --install writes. Copilot CLI runs the hooks of Claude Code's file. Codex asks the person to trust the hook first, and a lane's Codex session runs it only with Codex::runs_the_factorys_hooks.\n\nThe guard private-words reads a list you keep outside git: git config --global wf.keptOutWords FILE names it, and may be given several times. A list set in one repository holds for what is sent from it. Each line is a word, found in any case but never inside a longer one, or a pattern between slashes, such as /desk-[0-9]+/. Lines that start with # are left out. Here and in the log only the number of words is shown. The guard says nothing about a repository that GitHub reports as private, unless git config wf.keptOutOfPrivateToo is true in that repository.\n\nWith --json it prints one object. Its listed_words is the number of words listed, and its guards is a list of objects: guard, stops, answer, dropped, softened, watching, set_on_this_machine (whether guards strict or guards watch set it, and not the factory), packs (empty for a guard of the factory's own or of wf), by_wf, new_until (null unless it is new), fired_in_30_days and apps."
    )]
    List,
    #[command(
        about = "Have a guard answer as it was declared to, on this machine",
        after_help = "Use it once guards watched has shown you what a watching guard would have stopped. It also ends a softening by the factory. It holds from the next call of every session of this checkout and its worktrees, and wins over the factory's code until the main checkout's code changes how it sets that guard: then this setting ends, and the next guards watched says so. A linked worktree whose code sets the guard in another way goes by its own code and ends nothing. So this runs in the main checkout alone, and is refused in a linked worktree.\n\nWith --json it prints one object: guard, way (strict or watching), code_says (strict, softened or watching), by and why."
    )]
    Strict(WayArgs),
    #[command(
        about = "Have a guard only watch on this machine: it decides and logs as always, and lets every call go without a word to the session",
        after_help = "guards watched then shows what it would have stopped, and guards strict makes it answer again. It holds from the next call of every session of this checkout and its worktrees, and wins over the factory's code until the main checkout's code changes how it sets that guard: then this setting ends, and the next guards watched says so. A linked worktree whose code sets the guard in another way goes by its own code and ends nothing. So this runs in the main checkout alone, and is refused in a linked worktree. A session that runs this command through a tool is refused, as with guards allow.\n\nWith --json it prints one object: guard, way (strict or watching), code_says (strict, softened or watching), by and why."
    )]
    Watch(WayArgs),
    #[command(
        about = "Show for each guard that only watches how many calls and sessions it would have stopped in the last 30 days, how those calls ended, and up to five of them",
        after_help = "A call counts as failed when the agent app said so or gave an exit code other than 0. How a call ended is not recorded when it was left running in the background, when a person refused it, or when the app does not say. A call that another guard or a hook handler refused never ran, and is counted apart.\n\nA call the guard broke on is not counted as one it would have let pass, since what it would have done is not known.\n\nIt also says, once, which settings made with guards strict or guards watch ended because the main checkout's code changed that guard's setting. Run in a linked worktree, it shows them too, and the main checkout still says them once.\n\nWith --json it prints one object. Its guards is a list of objects: guard, set_on_this_machine, would_have_stopped and would_have_warned_about (each with calls, sessions, succeeded, failed, refused_by_another and end_not_recorded), broke_on and examples (each with session, at, end and call, which is null for a session forgotten on request). Its ended_by_the_code is a list of objects: guard, was, code_said, changed_to (what the code then changed it to, null when it dropped the guard), by, why and at."
    )]
    Watched,
    #[command(
        name = INSTALLS_GIT_HOOKS,
        about = "Write git's pre-commit and pre-push hooks, so that the guards about a commit or a push also hold in apps without hooks, in scripts and for people, and a commit is told which checks its files have not passed",
        after_help = "The hooks are shared by this checkout and its linked work trees. They ask a build of the factory that is there and never build one: without one, git goes on after a line that says so. A commit is judged by the index, a push by the refs git hands over.\n\nAn agent is known by the variables its app sets, and is refused what a guard refuses. A person is refused only for secrets and private words, and is told the rest. A guard that is softened or only watches does so here too. git commit --no-verify and git push --no-verify leave the hooks out, as git promises.\n\nThe pre-commit hook also names each check of the factory that the staged files call for and that has no pass that counts for them, as needed-checks says which do. It only looks this up and starts no check. That is a warning, unless the factory refuses such commits with Factory::refuses_commits_left_unchecked.\n\nWhere the repository already has hooks (core.hooksPath, a hook manager's file, or a pre-commit or pre-push file wf did not write), nothing is written, and the line to add to each of them is printed instead. Put the pre-push line before anything that reads stdin. It passes the same refs on to the rest of the hook.\n\nWith --json it prints one object: hooks (each with hook, path and done: added, updated, unchanged or removed), left_alone (why nothing was written or what was not removed, else null) and lines_to_add (each with hook and line)."
    )]
    InstallGitHooks(InstallGitHooksArgs),
}

#[derive(Debug, Args)]
pub struct InstallGitHooksArgs {
    #[arg(
        long,
        help = "Take the hooks away again: only files wf wrote and nobody has changed since"
    )]
    pub remove: bool,
}

#[derive(Debug, Args)]
pub struct WayArgs {
    #[arg(value_name = "NAME", help = "The guard, by the name guards list shows")]
    pub guard: String,
    #[arg(
        long,
        alias = "note",
        default_value = "",
        help = "Why you set it, kept in the log. Needed with --by"
    )]
    pub why: String,
}

#[derive(Debug, Args)]
pub struct AllowArgs {
    #[arg(help = "The code the refusal ended with")]
    pub code: String,
    #[arg(
        long = "for",
        value_name = "LENGTH",
        value_parser = parse_duration,
        help = "Keep the guard quiet in that session for this long instead, such as 2h"
    )]
    pub quiet_for: Option<SignedDuration>,
    #[arg(
        long,
        alias = "note",
        default_value = "",
        help = "Why you allow it, kept in the log. Needed with --by"
    )]
    pub why: String,
}

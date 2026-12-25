use clap::{Args, Subcommand};
use jiff::SignedDuration;

use super::parsers::parse_duration;

#[derive(Debug, Subcommand)]
pub enum GuardsCommand {
    #[command(
        about = "Let one call that a guard refused go through once, by the code its refusal ended with",
        after_help = "Type it in a terminal of your own. Within 30 minutes of the refusal, the code lets the session it was shown to run that same call once, within 30 minutes from now: the same command in the same folder, or the same edit. One changed argument makes it another call, which is refused with a code of its own. Then tell the session to try again.\n\nWith --for, the guard says nothing at all in that session for that long, about any call. Given again, it replaces the length.\n\nA call that several guards refused has one code, for all of them. A code that is unknown, used or expired is refused with the ones that can still be allowed. A lane's session is shown no code, because nobody is there to type it.\n\nA session that runs this command through a tool is refused, also behind sh -c. That stops a slip and is no wall: a script that runs it gets past.\n\nWith --json it prints one object: code, session, guards, call (null for a session forgotten on request), quiet (whether --for was given) and until."
    )]
    Allow(AllowArgs),
    #[command(
        about = "List the guards in force and those the factory dropped, each with what it stops, its answer, its pack, how often it fired in the last 30 days and the agent apps it holds in",
        after_help = "The answer is the one the guard was declared with. A guard that also looks at the state may warn, refuse or say nothing about one call, and one the factory softened never refuses: where it would, the session is told that the call goes through and why it was risky.\n\nA guard is marked as new for 14 days after it was first noticed in a pack this repository already used. It is noticed at a session's start, at up and here. A pack just added marks no other guard, and one that is new through another pack stays new.\n\nA guard holds in an app when this checkout has the factory's hook for it, which mcp --install writes. Copilot CLI runs the hooks of Claude Code's file. Codex asks the person to trust the hook first, and a lane's Codex session runs it only with Codex::runs_the_factorys_hooks.\n\nWith --json it prints one object whose guards is a list of objects: guard, stops, answer, dropped, softened, packs (empty for a guard of the factory's own or of wf), by_wf, new_until (null unless it is new), fired_in_30_days and apps."
    )]
    List,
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

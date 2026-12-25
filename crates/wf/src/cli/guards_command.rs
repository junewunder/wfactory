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

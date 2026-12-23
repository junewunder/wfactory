use std::num::NonZeroUsize;

use anyhow::Context;
use clap::{Arg, ArgMatches, Command};
use jiff::SignedDuration;
use wf::Hand;

use crate::calls::StateLog;
use crate::command::Subcommand;

pub const SUBCOMMAND: Subcommand = Subcommand { declare, run };

fn declare() -> Command {
    Command::new("offered")
        .about("Show how many sessions called each check, job and tool they were offered")
        .after_help("Session and review steps count separately. Each row counts sessions that called the name out of those offered it, all their calls and when the last call was logged. A run_check or start_job request counts for both the command and the tool only when the session was offered that command. Sessions with unknown offers, no matching tools.offered event or missing calls are left out and counted. The period for a name nobody called runs from the first to the last session offered it.")
        .arg(
            Arg::new("since")
                .long("since")
                .value_parser(wf::parse_report_window)
                .help("Count whole sessions that ended this recently, such as 2h or 7d (each day is 24 hours)"),
        )
        .arg(
            Arg::new("min-sessions")
                .long("min-sessions")
                .value_parser(clap::value_parser!(NonZeroUsize))
                .default_value("10")
                .help("List a name nobody called separately once this many sessions were offered it"),
        )
}

fn run(asked: &ArgMatches, _: &[String], hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let log = StateLog::open(hand.state_dir())?;
    let since = asked.get_one::<SignedDuration>("since").copied();
    let since_micros = wf::since_micros(hand.now(), since)?;
    let min_sessions = asked
        .get_one::<NonZeroUsize>("min-sessions")
        .context("friction offered needs a minimum session count")?;
    let found = log.offered(since_micros, min_sessions.get())?;
    hand.show(&found.human(), &serde_json::to_value(&found)?)
}

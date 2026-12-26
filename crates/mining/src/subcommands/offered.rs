use std::num::NonZeroUsize;

use anyhow::{Context, ensure};
use clap::{Arg, ArgMatches, Command};
use jiff::SignedDuration;
use wf::Hand;

use crate::command::{InThisFactory, Subcommand};
use crate::opened::Picked;
use crate::opened_offers::Enough;
use crate::picked::{lanes_or_opened_arg, missing_transcripts, picked, picked_calls};
use crate::repo_pieces::RepoPieces;

const MIN_DAYS: &str = "min-days";
const DAYS_BEFORE_A_VERDICT: u16 = 7;

pub const SUBCOMMAND: Subcommand = Subcommand { declare, run };

fn declare() -> Command {
    Command::new("offered")
        .about("Show how many sessions called each check, job and tool they were offered")
        .after_help("Session and review steps count separately. Each row counts sessions that called the name out of those offered it, all their calls and when the last call was logged. A run_check or start_job request counts for both the command and the tool only when the session was offered that command. Sessions with unknown offers, no matching tools.offered event or missing calls are left out and counted. The period for a name nobody called runs from the first to the last session offered it.\n\nWith --sessions opened it reads the sessions someone opened in this checkout or a worktree of it, whole and with their subagents, from their Claude Code transcripts. It lists each check and job the factory offers such a session, the fix of a check among the jobs, each tool the newest of them was offered, and each skill, command and agent git tracks under .claude. Your own skills are not listed. Guides have guides list --idle.\n\nA session had a tool, check or job when tools.offered in the log names it. That event named no checks and jobs at first: a session from then had one if it had run_check or start_job and a lane had been offered that name by then. It had a skill or agent when its transcript names it at the start, or when it used it. BY HAND counts the sessions, from the first that had the piece on, that ran the command of a check or job in the shell, for any package where it runs for each, or asked the tracker there in place of github_read. For other pieces that cannot be seen.\n\nA piece is used when one session used it, a subagent of it or the person who typed /NAME included. It is done by hand when none did and one did the same by hand. It is too new to say when the first session had it less than --min-days ago, whatever --since is, too few sessions to say when fewer than --min-sessions had it, and unused otherwise. For an unused one it prints the command that records its retirement, unless a lane's session used it, and runs nothing. Where the log cut the input of a lane's call that may name it, it says that this is not known. A session whose transcript is gone, or has a line that cannot be read, is not judged.")
        .arg(lanes_or_opened_arg())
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
        .arg(
            Arg::new(MIN_DAYS)
                .long(MIN_DAYS)
                .value_parser(clap::value_parser!(u16))
                .help(format!("With --sessions opened: call a piece unused only this many days after the first session had it [default: {DAYS_BEFORE_A_VERDICT}]")),
        )
}

fn run(asked: &ArgMatches, here: &InThisFactory, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let log = here.log(hand)?;
    let since = asked.get_one::<SignedDuration>("since").copied();
    let since_micros = wf::since_micros(hand.now(), since)?;
    let min_sessions = asked
        .get_one::<NonZeroUsize>("min-sessions")
        .context("friction offered needs a minimum session count")?;
    let min_days = asked.get_one::<u16>(MIN_DAYS).copied();
    if picked(asked) == Picked::Opened {
        let enough = Enough {
            sessions: min_sessions.get(),
            days: i64::from(min_days.unwrap_or(DAYS_BEFORE_A_VERDICT)),
        };
        enough.fits_in(since)?;
        let calls = picked_calls(asked, &log, None, &here.owner_jobs, hand)?;
        let pieces = RepoPieces::of(hand)?;
        let mut found = log.offered_to_opened(
            &calls,
            &pieces,
            (since_micros, hand.now()),
            &enough,
            here.retires_with.as_deref(),
        )?;
        found.no_transcripts_at = missing_transcripts(asked);
        return hand.show(&found.human(), &serde_json::to_value(&found)?);
    }
    ensure!(
        min_days.is_none(),
        "--{MIN_DAYS} is for the sessions someone opened: add --sessions opened"
    );
    let found = log.offered(since_micros, min_sessions.get())?;
    hand.show(&found.human(), &serde_json::to_value(&found)?)
}

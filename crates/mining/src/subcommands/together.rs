use clap::{Arg, ArgMatches, Command};
use jiff::SignedDuration;
use wf::Hand;

use crate::command::{InThisFactory, Subcommand};
use crate::picked::{missing_transcripts, picked_calls, sessions_arg};
use crate::read_together::{
    FEWEST_SESSIONS_FOR_ANY_GROUP, FEWEST_SESSIONS_OF_A_GROUP, FEWEST_TIMES_AS_OFTEN,
    MOST_FALSE_PAIRS, read_together,
};

pub const SUBCOMMAND: Subcommand = Subcommand { declare, run };

fn declare() -> Command {
    Command::new("together")
        .about("Find groups of files that sessions read together more often than chance explains")
        .after_help(format!("Such a group is often knowledge nobody wrote down: a guide, or one tool that answers from all of its files, could replace the reads.\n\nThe measure: take each file of a group in turn. If S sessions read any file, F of them read this one and R read all the others of the group, then F x R / S sessions would read the whole group if the two had nothing to do with each other. The group is listed when, for every one of its files, at least {FEWEST_TIMES_AS_OFTEN} times that many sessions read the whole group. So a file that more than one in {FEWEST_TIMES_AS_OFTEN} sessions read is in no group, however often it is seen beside another. At least {FEWEST_SESSIONS_OF_A_GROUP} sessions must have read the whole group, so nothing can be listed below {FEWEST_SESSIONS_FOR_ANY_GROUP} sessions that read a file. The overlap must also be unlikely to be luck: its chance (hypergeometric), times the number of pairs of files compared, is at most {MOST_FALSE_PAIRS}.\n\nGroups are ranked by the reads one text in place of the files would have spared: the sessions beyond the number that separate counts explain, times the files less one. A pair takes in another file as long as that number rises, so three files always read together are one group. A group is left out, and counted at the end, when more than half of its files are in one group above it.\n\nEach group gives the sessions that read all of it, the share of each file's sessions that did, and the calls that read any of its files before the session first edited something. For a session that never edited, all its calls count.\n\nA file is read by the Read tool or by a shell command that shows it, such as cat, head or sed -n. A search is no read. A file counts once in a session however often it was read. It does not count when the session itself had written it before it first read it, nor when it was gathered for the unit, since each unit is given its own. Paths are relative to the session's work tree. A session is one run, as in friction list, and is judged under the same rules as its reads there."))
        .arg(
            Arg::new("since")
                .long("since")
                .value_parser(wf::parse_report_window)
                .help("Only sessions that ended this recently, such as 2h or 7d (each day is 24 hours)"),
        )
        .arg(sessions_arg())
}

fn run(asked: &ArgMatches, here: &InThisFactory, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let log = here.log(hand)?;
    let since = asked.get_one::<SignedDuration>("since").copied();
    let since_micros = wf::since_micros(hand.now(), since)?;
    let mut found = read_together(&picked_calls(
        asked,
        &log,
        since_micros,
        &here.owner_jobs,
        hand,
    )?);
    found.no_transcripts_at = missing_transcripts(asked);
    hand.show(&found.human(), &serde_json::to_value(&found)?)
}

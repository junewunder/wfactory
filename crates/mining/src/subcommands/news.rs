use clap::{Arg, ArgMatches, Command};
use wf::Hand;

use crate::command::{InThisFactory, Subcommand, since};
use crate::sightings::News;

pub const SUBCOMMAND: Subcommand = Subcommand { declare, run };

fn declare() -> Command {
    Command::new("news")
        .about("List shared fixes by when they were first seen, with the units that started after that and came to carry them too")
        .after_help("A lane looks for what friction shared finds every fifteen minutes while it is between units, and keeps each fix the first time it sees its name. Run the scheduled function shared-fixes by hand to look now. Newest first.\n\nA unit seen to carry the lines later is added to the fix, also when it is the only one in flight that carries them. A unit whose first claim came after the fix was first seen is listed as started after it: landing the fix by then would have spared it. A unit that was claimed before that and added the lines later is listed apart.")
        .arg(
            Arg::new("since")
                .long("since")
                .value_parser(wf::parse_report_window)
                .help("Only fixes first seen this recently, such as 2h or 7d (each day is 24 hours)"),
        )
}

fn run(asked: &ArgMatches, _: &InThisFactory, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let news = News::read(hand.state_dir(), since(asked, hand.now())?)?;
    hand.show(&news.human(), &serde_json::to_value(&news)?)
}

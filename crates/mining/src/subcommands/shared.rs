use clap::{Arg, ArgMatches, Command};
use wf::Hand;

use crate::command::{InThisFactory, Subcommand, since};
use crate::shared_fixes::shared_fixes;

pub const SUBCOMMAND: Subcommand = Subcommand { declare, run };

fn declare() -> Command {
    Command::new("shared")
        .about("Find runs of added lines that two or more units carry to the same file")
        .after_help("Reads every claimed, waiting, ready or landing unit, uncommitted and untracked files included, and writes nothing. A unit's work is compared with where it started, both as it stands and as it stood before each merge of the default branch, so a fix that another unit landed first still counts for each unit that had made it. A unit that landed is read from the commit it landed as.\n\nTwo lines are the same when they differ only in whitespace: indentation, the width of a gap and blank lines do not count. A run needs three lines, blank ones and leading ones that only close something not counted, and three of them must hold a letter or a digit, or two if the run holds a whole block: a line that ends in an opening bracket and a later one that begins with a closing bracket. So one value, one line beside it and the bracket that ends their block, shared by two otherwise different changes, are no run. A shorter run that a listed one already shows is left out. Most units first, then most lines. A name is a hash of the path and the lines, so it stays the same from run to run.")
        .arg(
            Arg::new("since")
                .long("since")
                .value_parser(wf::parse_report_window)
                .help("Also read the units that finished this recently, such as 2h or 7d (each day is 24 hours)"),
        )
}

fn run(asked: &ArgMatches, _: &InThisFactory, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let since = since(asked, hand.now())?;
    let units = hand.tracker().list(None)?;
    let found = shared_fixes(hand.root()?, hand.state_dir(), &units, since)?;
    hand.show(&found.human(), &serde_json::to_value(&found)?)
}

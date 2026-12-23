use anyhow::Context;
use clap::{Arg, ArgMatches, Command};
use store::Store;
use tracker::Tracker;
use wf::{Factory, Hand};

use crate::spent::unit_spent;

const UNIT: &str = "unit";
const ID_OR_KEY: &str = "id-or-key";

pub fn register(factory: Factory) -> Factory {
    factory.command(command(), run)
}

fn command() -> Command {
    Command::new("spent")
        .about("Show where wall time went")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(
            Command::new(UNIT)
                .about("Split a unit's wall time into its steps, its waits and the states between them, for each attempt and in total")
                .after_help("The wall time runs from the unit's first claim until it was done or dropped, and to now for a unit in any other state. An attempt runs from its claim to the next one, so the time queued, stuck or parked after it is in its column.\n\nEach moment counts once, so the parts add up to the wall time. A wait inside a step is taken out of that step: a session of an hour that waited ten minutes for room counts as 50 minutes of sessions and 10 of waiting for room. Parts that took no time are left out.\n\nwaiting on the owner is a wait on a question or on a pull request the owner merges, and time stuck or parked. waiting on GitHub is a wait on a pull request the factory or the stack lander merges. A wait on several things counts under the first of these two that one of them fits, and otherwise as waiting on a job, another unit or a time, as does a wait on any other probe. waiting for usage is a session or review that could not start while its plan was paused. waiting to land is the time between handing the work to the lander and the lander taking it. other steps are all the rest, such as a push or a merge of the base branch. A step that never ended counts until the next one began or its attempt ended.\n\nWhat no row accounts for is time the unit was held with no step begun, such as between two steps or while its lane was down.\n\nTimes are cut to whole seconds, so a column can look a few seconds short.\n\nWith --json it prints one object with the fields title, unit, state, ended, still_running, attempts, wall_ms and parts. An attempt has attempt, from, until, wall_ms and parts, and parts names every part, in milliseconds. still_running is null, or the step counted to now, with its part and when it began. A unit never claimed has no attempts.")
                .arg(
                    Arg::new(ID_OR_KEY)
                        .value_name("ID_OR_KEY")
                        .required(true)
                        .help("The unit's id, or its key, such as github:OWNER/REPO#12. Of several units with one key, the newest that was not dropped"),
                ),
        )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let Some((UNIT, asked)) = matches.subcommand() else {
        anyhow::bail!("spent needs a subcommand: see spent --help");
    };
    let named = asked
        .get_one::<String>(ID_OR_KEY)
        .context("spent unit needs a unit's id or key")?;
    let now = hand.now();
    let mut store = Store::open_to_read(&hand.state_dir().join(wf::DATABASE_FILE))?;
    let unit = Tracker::new(&mut store)
        .unit_named(named)?
        .with_context(|| {
            format!("no unit has the id or key {named}: tracker list shows every unit's id")
        })?;
    let snapshot = store.sql()?.unchecked_transaction()?;
    let spent = unit_spent(&snapshot, &unit, hand.scopes(), now)?;
    drop(snapshot);
    hand.show(&spent.human(), &serde_json::to_value(&spent)?)
}

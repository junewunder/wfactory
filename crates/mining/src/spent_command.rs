use anyhow::Context;
use clap::{Arg, ArgMatches, Command};
use store::Store;
use tracker::Tracker;
use wf::{Factory, Hand, SignedDuration};

use crate::calls::StateLog;
use crate::lanes_spent::lanes_spent;
use crate::spent::unit_spent;

const UNIT: &str = "unit";
const ID_OR_KEY: &str = "id-or-key";
const LANES: &str = "lanes";
const SINCE: &str = "since";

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
        .subcommand(
            Command::new(LANES)
                .about("Split a period of each lane into work, waits, idle time by the reason the lane logged, and time it was not running, and name the idle stretches beside work it could take")
                .after_help("Each moment counts once, so each lane's parts add up to the period, and the total to the period times the lanes. A wait inside a run is taken out of the work. Parts that took no time are left out. Landers are no lanes and are not shown. A lane that never ran in the period is not listed.\n\nworking is time inside a run of a unit. paused for usage is time the lane took nothing because its plan was paused, and a session or review that could not start for it: other steps of a unit go on during a pause and count as work. idle is the rest of the time the lane's process ran, under the last reason it logged for taking nothing, named by its event in the log. A poll that logs no reason counts as no reason logged, and so does the time from the end of a run to the next poll.\n\nnot running is time outside the lane's process. A run or process that the log never saw end counts to now if the lane is alive and this is its newest process, and otherwise to the last thing that process logged.\n\nThe faults are the stretches of more than 10 minutes in which a unit was queued throughout with its needs met, while the lane logged no reason, lane.nothing_fits or lane.only_other_labels. A pause for usage is never one, and ends a stretch. Each fault names the units queued throughout, longest queued first. One stretch gives two faults that can overlap when no unit was queued for all of both. The store does not say when a need was added, so a need counts from the start. It does not say either which kinds or labels a lane took then, or that an issue lane passed a queued issue over because GitHub showed it closed, blocked or without its label: such a unit is named too.\n\nTimes are cut to whole seconds, so a column can look a few seconds short.\n\nWith --json it prints one object with the fields from, until, period_ms, log_begins, lanes, parts, idle_floor_ms and faults. A lane has lane and parts, in milliseconds, where idle_ms has a field for each reason and no_reason. A fault has lane, from, until, idle_ms, logged and units. log_begins is null unless the log begins inside the period.")
                .arg(
                    Arg::new(SINCE)
                        .long(SINCE)
                        .value_parser(wf::parse_report_window)
                        .default_value("1d")
                        .help("How far back the period reaches from now, such as 2h or 7d (each day is 24 hours)"),
                ),
        )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    match matches.subcommand() {
        Some((UNIT, asked)) => unit(asked, hand),
        Some((LANES, asked)) => lanes(asked, hand),
        _ => anyhow::bail!("spent needs unit or lanes: see spent --help"),
    }
}

fn unit(asked: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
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

fn lanes(asked: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let since = *asked
        .get_one::<SignedDuration>(SINCE)
        .context("spent lanes needs a --since")?;
    let now = hand.now();
    let from = now
        .checked_sub(since)
        .with_context(|| format!("--since {since} reaches before any time wf can name"))?;
    let store = Store::open_to_read(&hand.state_dir().join(wf::DATABASE_FILE))?;
    let snapshot = store.sql()?.unchecked_transaction()?;
    let is_alive = |lane: &str| Ok(!lane::holder_gone(hand.state_dir(), lane)?);
    let log = StateLog::open(hand.state_dir())?;
    let spent = lanes_spent(&log, &snapshot, from, now, &is_alive)?;
    drop(snapshot);
    hand.show(&spent.human(), &serde_json::to_value(&spent)?)
}

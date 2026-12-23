use anyhow::Context;
use clap::builder::PossibleValuesParser;
use clap::{Arg, ArgAction, ArgMatches, Command};
use store::Store;
use strum::{EnumString, VariantNames};
use tracker::Tracker;
use wf::{Factory, Hand};

use crate::command::since;
use crate::spent::unit_spent;
use crate::spent_jobs::{RankedBy, jobs_spent, units_spent};

const UNIT: &str = "unit";
const ID_OR_KEY: &str = "id-or-key";
const JOBS: &str = "jobs";
const BY: &str = "by";

#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumString, VariantNames)]
#[strum(serialize_all = "snake_case")]
enum By {
    Time,
    Memory,
    Unit,
}

fn asked_by(asked: &ArgMatches) -> anyhow::Result<Vec<By>> {
    asked
        .get_many::<String>(BY)
        .unwrap_or_default()
        .map(|by| {
            by.parse().ok().with_context(|| {
                format!(
                    "spent jobs records nobody who runs it, so its --by takes {}, not {by}",
                    By::VARIANTS.join(", ")
                )
            })
        })
        .collect()
}

fn ranked_by(by: &[By]) -> anyhow::Result<RankedBy> {
    match (by.contains(&By::Time), by.contains(&By::Memory)) {
        (true, true) => {
            anyhow::bail!("spent jobs ranks by one figure: give --by time or --by memory, not both")
        }
        (_, true) => Ok(RankedBy::Memory),
        (_, false) => Ok(RankedBy::Time),
    }
}

pub fn register(factory: Factory) -> Factory {
    factory.command(command(), run)
}

fn command() -> Command {
    Command::new("spent")
        .about("Show where a unit's wall time went, and what jobs took in time and memory")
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
            Command::new(JOBS)
                .about("Rank checks, jobs and sessions, or units, by the time and memory their jobs took")
                .after_help("Jobs count together under session, review, or the name of a gate check, of a check a session ran itself or of a job a session started. A check's gate runs and a session's own runs of it are two rows. A session's job goes by the name it was offered under, whatever target it was given. Every other job counts under its command, as does one whose step the store no longer names.\n\nMEMORY is in GiB-hours: a job's most memory in each minute it was followed, added up. It is not peak times run time, so a short peak costs little. A minute nobody followed is not in it. A job with no minute kept in the period reads memory not kept, is left out of the figure and ranks last by memory.\n\nTIME adds up jobs that ran side by side, so it can pass the length of the period. A lane or a lander is a job too, listed by its command, and runs for as long as the sessions and checks it starts. A session with no job of its own, such as one in an app the owner has open, is not here.\n\nWith --since, a job counts when it ran in the period, and only for the time and minutes that lie in it. A job still running counts to now.\n\nWith --by unit, a unit has the figures over all its attempts, and jobs whose tag names no unit are apart.\n\nWith --json it prints one object with the fields since, ranked_by and jobs. Each job has kind (session, review, gate_check, session_check, session_job or command), name unless it is a session or a review, runs, still_running, time_ms, memory_byte_minutes (null when no memory was kept; divide by 60 * 2^30 for GiB-hours) and runs_memory_not_kept. With --by unit it has units, each with title, unit and the same figures, and no_unit in place of jobs.")
                .arg(
                    Arg::new("since")
                        .long("since")
                        .value_parser(wf::parse_report_window)
                        .help("Only what jobs took this recently, such as 2h or 7d (each day is 24 hours)"),
                )
                .arg(
                    Arg::new(BY)
                        .long(BY)
                        .value_parser(PossibleValuesParser::new(By::VARIANTS))
                        .action(ArgAction::Append)
                        .help("Rank by time, which is the default, or by memory; unit gives each unit in place of each job. Give it twice to rank units by memory: --by unit --by memory"),
                ),
        )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    match matches.subcommand() {
        Some((UNIT, asked)) => unit(asked, hand),
        Some((JOBS, asked)) => jobs(asked, hand),
        _ => anyhow::bail!("spent needs unit or jobs: see spent --help"),
    }
}

fn jobs(asked: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let by = asked_by(asked)?;
    let ranked_by = ranked_by(&by)?;
    let now = hand.now();
    let since = since(asked, now)?;
    let store = Store::open_to_read(&hand.state_dir().join(wf::DATABASE_FILE))?;
    let snapshot = store.sql()?.unchecked_transaction()?;
    if by.contains(&By::Unit) {
        let spent = units_spent(&snapshot, since, now, ranked_by)?;
        return hand.show(&spent.human(), &serde_json::to_value(&spent)?);
    }
    let spent = jobs_spent(&snapshot, since, now, ranked_by)?;
    hand.show(&spent.human(), &serde_json::to_value(&spent)?)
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

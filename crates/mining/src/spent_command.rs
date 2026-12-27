use anyhow::Context;
use clap::builder::PossibleValuesParser;
use clap::{Arg, ArgAction, ArgMatches, Command};
use store::Store;
use strum::{EnumString, VariantNames};
use tracker::Tracker;
use wf::{Factory, Hand, SignedDuration, UnitName};

use crate::calls::StateLog;
use crate::command::since;
use crate::lanes_spent::lanes_spent;
use crate::machine_spent::{MachineMemory, machine_spent};
use crate::spent::unit_spent;
use crate::spent_jobs::{RankedBy, jobs_spent, units_spent};
use crate::spent_trend::trend;

const UNIT: &str = "unit";
const NAMED: &str = "named";
const LANES: &str = "lanes";
const JOBS: &str = "jobs";
const MACHINE: &str = "machine";
const TREND: &str = "trend";
const SINCE: &str = "since";
const BEFORE: &str = "before";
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
        .about("Show where a unit's wall time went, what each lane spent a period on, what jobs took in time and memory, how much of the machine they used, and how the last hours compare with the day before")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(
            Command::new(UNIT)
                .about("Split a unit's wall time into its steps, its waits and the states between them, for each attempt and in total")
                .after_help("The wall time runs from the unit's first claim until it was done or dropped, and to now for a unit in any other state. An attempt runs from its claim to the next one, so the time queued, stuck or parked after it is in its column.\n\nEach moment counts once, so the parts add up to the wall time. A wait inside a step is taken out of that step: a session of an hour that waited ten minutes for room counts as 50 minutes of sessions and 10 of waiting for room. Parts that took no time are left out.\n\nwaiting on a person is a wait on a question or on a pull request left to someone who may merge, and time stuck or parked. waiting on GitHub is a wait on a pull request the factory or the stack lander merges. A wait on several things counts under the first of these two that one of them fits, and otherwise as waiting on a job, another unit or a time, as does a wait on any other probe. waiting for usage is a session or review that could not start while its plan was paused. waiting to land is the time between handing the work to the lander and the lander taking it. other steps are all the rest, such as a push or a merge of the base branch. A step that never ended counts until the next one began or its attempt ended.\n\nWhat no row accounts for is time the unit was held with no step begun, such as between two steps or while its lane was down.\n\nTimes are cut to whole seconds, so a column can look a few seconds short.\n\nWith --json it prints one object with the fields title, unit, state, ended, still_running, attempts, wall_ms and parts. An attempt has attempt, from, until, wall_ms and parts, and parts names every part, in milliseconds. still_running is null, or the step counted to now, with its part and when it began. A unit never claimed has no attempts.")
                .arg(
                    Arg::new(NAMED)
                        .value_name("UNIT")
                        .required(true)
                        .value_parser(clap::value_parser!(UnitName))
                        .help("The unit: its id, its key, OWNER/REPO#N or issue:N. Of several units with one key, the newest that was not dropped"),
                ),
        )
        .subcommand(
            Command::new(LANES)
                .about("Split a period of each lane into work, waits, idle time by the reason the lane logged, and time it was not running, and name the idle stretches beside work it could take")
                .after_help("Each moment counts once, so each lane's parts add up to the period, and the total to the period times the lanes. A wait inside a run is taken out of the work. Parts that took no time are left out. Landers are no lanes and are not shown. A lane that never ran in the period is not listed.\n\nworking is time inside a run of a unit. paused for usage is time the lane took nothing because its plan was paused, and a session or review that could not start for it: other steps of a unit go on during a pause and count as work. idle is the rest of the time the lane's process ran, under the last reason it logged for taking nothing, named by its event in the log. A lane logs such a reason when it begins or changes and then every 10 minutes, and it counts until the lane logs another or lane.idle_ended, or its process ends. A log from before lanes did that has the reason at each poll, and there a poll that logs none counts as no reason logged. So does a poll that found nothing to take at all, and the time from the end of a run to the next poll, and the time a lane that just started spends on overdue scheduled functions before its first poll.\n\nnot running is time outside the lane's process. A run or process that the log never saw end counts to now if the lane is alive and this is its newest process, and otherwise to the last thing that process logged.\n\nThe faults are the stretches of more than 10 minutes in which a unit was queued throughout with its needs met, while the lane logged no reason, lane.nothing_fits or lane.only_other_labels. A pause for usage is never one, and ends a stretch. Each fault names the units queued throughout, longest queued first. One stretch gives two faults that can overlap when no unit was queued for all of both. The store does not say when a need was added, so a need counts from the start. It does not say either which kinds or labels a lane took then, or that an issue lane passed a queued issue over because GitHub showed it closed, blocked or without its label: such a unit is named too.\n\nTimes are cut to whole seconds, so a column can look a few seconds short.\n\nWith --json it prints one object with the fields from, until, period_ms, log_begins, lanes, parts, idle_floor_ms and faults. A lane has lane and parts, in milliseconds, where idle_ms has a field for each reason and no_reason. A fault has lane, from, until, idle_ms, logged and units. log_begins is null unless the log begins inside the period.")
                .arg(
                    Arg::new("since")
                        .long("since")
                        .value_parser(wf::parse_report_window)
                        .default_value("1d")
                        .help("How far back the period reaches from now, such as 2h or 7d (each day is 24 hours)"),
                ),
        )
        .subcommand(
            Command::new(JOBS)
                .about("Rank checks, jobs and sessions, or units, by the time and memory their jobs took")
                .after_help("Jobs count together under session, review, or the name of a gate check, of a check a session ran itself or of a job a session started. A check's gate runs and a session's own runs of it are two rows. A session's job goes by the name it was offered under, whatever target it was given. Every other job counts under its command, as does one whose step the store no longer names.\n\nMEMORY is in GiB-hours: a job's most memory in each minute it was followed, added up. It is not peak times run time, so a short peak costs little. A minute nobody followed is not in it. A job with no minute kept in the period reads memory not kept, is left out of the figure and ranks last by memory.\n\nTIME adds up jobs that ran side by side, so it can pass the length of the period. A lane or a lander is a job too, listed by its command, and runs for as long as the sessions and checks it starts. A session with no job of its own, such as one in an app the operator has open, is not here.\n\nWith --since, a job counts when it ran in the period, and only for the time and minutes that lie in it. A job still running counts to now. Time the machine slept is left out once a job has ended. The store does not say when in the job that was, so a job that slept and began before the period counts for the time from the start of the period to its end, or for all the time it was awake if that is shorter: the most it can have worked in the period.\n\nWith --by unit, a unit has the figures over all its attempts, and jobs whose tag names no unit are apart.\n\nWith --json it prints one object with the fields since, ranked_by and jobs. Each job has kind (session, review, gate_check, session_check, session_job or command), name unless it is a session or a review, runs, still_running, time_ms, memory_byte_minutes (null when no memory was kept; divide by 60 * 2^30 for GiB-hours) and runs_memory_not_kept. With --by unit it has units, each with title, unit and the same figures, and no_unit in place of jobs.")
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
        .subcommand(
            Command::new(MACHINE)
                .about("Show how much of the machine a period really used: how many lanes ran, the memory this factory's jobs held together, the memory jobs may use, and how often and how long lanes waited for memory and for each slot")
                .after_help("It covers the open run from its start to now, or with --since that long before now. It states what happened and recommends no number of lanes. Only this factory's jobs are counted: jobs of other factories and every other program on the machine are left out, though a lane can wait because of them. job room shows what every factory's jobs hold at this moment.\n\nlanes that ran counts each lane once however often it started again, and at most at once is the most that ran at one moment. Landers are no lanes. Both come from the log, so a lane that ran only before the log begins is missing.\n\nThe memory of a minute is the sum, over the jobs read in that minute, of the most each held in it. Two jobs that never ran in the same minute are never added up. Two that ran one after the other within one minute are, so the highest can be a little above what was held at one moment. The files the system keeps in memory for a job are left out where wf read them apart, and counted in otherwise: the text says for how many minutes. The median is over the minutes in which some job was read. The other minutes are left out and not counted as zero. A job nobody read in a minute is missing from its sum. Lanes, landers and sessions are jobs too.\n\nmemory jobs may use is the machine's memory less the reserve wf keeps back, both as they are now. Other programs use part of it.\n\nA wait counts for the time that lies in the period, and one still open counts to now, or to the last its lane logged if the lane is gone. Waits of several lanes at the same time add up. A wait for memory and a slot, or for several slots, counts under each, so the rows can add up to more than the time waited. The store keeps only what a wait lacked when that was last recorded, so a wait that began for one thing and ended for another counts whole under the later one. something else is a wait for neither memory nor a slot, such as disk space. A slot of this machine's configuration that no lane waited for is listed with no waits. Waits for a build or a plan's usage are not here, nor are waits of landers and of sessions' own jobs: spent lanes has the first two, and the hours lanes sat idle.\n\nWith --json it prints one object with the fields from, until, run (null with --since), log_begins (null unless the log begins inside the period), lanes, memory, machine and waits. lanes has ran and most_at_once. memory has median_bytes, highest_bytes and highest_at, each null when no job was read, and minutes, minutes_read and minutes_counting_files. machine has total and reserve_bytes, and for_jobs_bytes, null when the machine's memory could not be read. waits has memory and something_else, each with waits and waited_ms, and slots, each with slot, waits and waited_ms.")
                .arg(
                    Arg::new(SINCE)
                        .long(SINCE)
                        .value_parser(wf::parse_report_window)
                        .help("How far back the period reaches from now, such as 2h or 14d (each day is 24 hours); the open run when left out"),
                ),
        )
        .subcommand(
            Command::new(TREND)
                .about("Compare the last hours with the day before them: what landed and how fast, what the full checks cost, how often they ran for each change, how much lane time went unused, and the machine's load over the last hour")
                .after_help("Both periods are shown side by side and nothing is judged. A figure that cannot be read for a period says not known, which is never zero.\n\nchanges landed per hour counts from the store's first unit if that lies inside the period. finished to landed runs from the first time the unit's change was handed over to its landing: to the lander, or for a GitHub pull request from the log's first fence.ready_for_review to pull_request.merged. A landing with no hand-over on record is left out of the median, and the cell says how many were known.\n\nThe medians of a check are those of its whole runs that ended in the period. A run that passed is whole. So is one stopped at its time limit: it counts with the time it had used by then, so the cell says at least and how many such runs there were. Any other failed run is whole if it used at least as much processor time as the cheapest passing run of the same row in the two periods, as when every test ran and one failed. One that used less ended early and would read as a cheaper check, so it is left out, as is a run stopped for another reason. A check with fewer than 3 whole runs in either period has no median. If the processor time of some whole runs was not kept, the cell says how many were known. processor time is what all the run's processes used together, so it grows when the check does more even if the time on the clock does not. The runs of a gate check that sessions made themselves, which the gate can take in place of its own, are a row apart, and so are the stack lander's, under its command.\n\nruns per landed change counts every run that ended in the period, failed and stopped ones too, over the changes this factory landed: work done twice makes it grow. The stack lander also checks changes that other machines finished, which are not in that count.\n\nlane time idle or held back is the part of the time lanes ran that was not work: idle for any reason, waiting for room or a build, or paused for usage. spent lanes says which.\n\nload over the last hour is this machine's, whoever caused it, whatever --since says: the one-minute load the run's keeper reads every minute, beside the number of threads the machine has. A load far above the threads means that work waits for a processor. status names it as the fault machine_overloaded once it has been above 1.5 times the threads for an hour, with what used them, until it has been below the threads for half an hour.\n\nWith --json it prints one object with the fields load, periods, checks and runs_per_landed_change, the last three each with the figures of the two periods under since and before. load has machine (known or unknown), and threads, average, highest and readings, or why it is unknown. A period has from, until, landed, landed_per_hour, landed_with_a_known_finish, finished_to_landed_ms and idle_or_held_back (a share of 1). A check has check, run_by (gate, session or stack_lander) and for each period runs, whole, stopped_at_limit (of the whole ones), whole_with_known_cpu, median_cpu_ms and median_clock_ms. runs_per_landed_change has check, run_by (gate_or_session or stack_lander) and a number for each period. null is not known.")
                .arg(
                    Arg::new(SINCE)
                        .long(SINCE)
                        .value_parser(wf::parse_report_window)
                        .default_value("3h")
                        .help("How far back the newer period reaches from now, such as 3h or 1d (each day is 24 hours)"),
                )
                .arg(
                    Arg::new(BEFORE)
                        .long(BEFORE)
                        .value_parser(wf::parse_report_window)
                        .default_value("1d")
                        .help("How long the period before it is, such as 12h or 7d"),
                ),
        )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    match matches.subcommand() {
        Some((UNIT, asked)) => unit(asked, hand),
        Some((LANES, asked)) => lanes(asked, hand),
        Some((JOBS, asked)) => jobs(asked, hand),
        Some((MACHINE, asked)) => machine(asked, hand),
        Some((TREND, asked)) => compared(asked, hand),
        _ => anyhow::bail!("spent needs unit, lanes, jobs, machine or trend: see spent --help"),
    }
}

fn compared(asked: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let length = |name: &str| {
        asked
            .get_one::<SignedDuration>(name)
            .copied()
            .with_context(|| format!("spent trend needs a --{name}"))
    };
    let (since, before) = (length(SINCE)?, length(BEFORE)?);
    let now = hand.now();
    let store = Store::open_to_read(&hand.state_dir().join(wf::DATABASE_FILE))?;
    let snapshot = store.sql()?.unchecked_transaction()?;
    let is_alive = |lane: &str| Ok(!lane::holder_gone(hand.state_dir(), lane)?);
    let log = StateLog::open(hand.state_dir())?;
    let trend = trend(&log, &snapshot, since, before, now, &is_alive)?;
    drop(snapshot);
    hand.show(&trend.human(), &serde_json::to_value(&trend)?)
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
        .get_one::<UnitName>(NAMED)
        .context("spent unit needs a unit")?;
    let now = hand.now();
    let id = hand.unit_named(named)?;
    let mut store = Store::open_to_read(&hand.state_dir().join(wf::DATABASE_FILE))?;
    let (unit, _) = Tracker::new(&mut store).show(id)?;
    let snapshot = store.sql()?.unchecked_transaction()?;
    let spent = unit_spent(&snapshot, &unit, hand.scopes(), now)?;
    drop(snapshot);
    hand.show(&spent.human(), &serde_json::to_value(&spent)?)
}

fn lanes(asked: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let now = hand.now();
    let from = since(asked, now)?.context("spent lanes needs a --since")?;
    let store = Store::open_to_read(&hand.state_dir().join(wf::DATABASE_FILE))?;
    let snapshot = store.sql()?.unchecked_transaction()?;
    let is_alive = |lane: &str| Ok(!lane::holder_gone(hand.state_dir(), lane)?);
    let log = StateLog::open(hand.state_dir())?;
    let spent = lanes_spent(&log, &snapshot, from, now, &is_alive)?;
    drop(snapshot);
    hand.show(&spent.human(), &serde_json::to_value(&spent)?)
}

fn machine(asked: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let now = hand.now();
    let since = since(asked, now)?;
    let limits = jobs::MachineLimits::read(&jobs::machine_file(), now)?;
    let memory = MachineMemory::of(
        jobs::job_runner()?.memory_total(),
        limits.memory_reserve.unwrap_or(hand.memory_reserve()),
    );
    let store = Store::open_to_read(&hand.state_dir().join(wf::DATABASE_FILE))?;
    let snapshot = store.sql()?.unchecked_transaction()?;
    let is_alive = |lane: &str| Ok(!lane::holder_gone(hand.state_dir(), lane)?);
    let log = StateLog::open(hand.state_dir())?;
    let spent = machine_spent(
        &log,
        &snapshot,
        since,
        now,
        memory,
        limits.slots.keys().map(String::as_str),
        &is_alive,
    )?;
    drop(snapshot);
    hand.show(&spent.human(), &serde_json::to_value(&spent)?)
}

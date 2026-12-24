mod admission;
mod adopt;
mod adoptions;
mod close;
mod compare;
mod find;
mod finding;
mod link;
mod list;
mod look_back;
mod new;
mod plan;
mod proposing;
mod relate;
mod rename;
mod reopen;
mod retire;
mod retirements;
mod show;
mod start;
mod trial;
mod trials;
mod tried;
mod unit;

pub use admission::{LABEL, has_both_labels};
pub use tried::tool as tried;
pub use unit::worked_by;

use experiments::{Record, Records, SessionCount};
use wf::anyhow::Result;
use wf::clap::{self, ArgMatches, Command, FromArgMatches, Subcommand};
use wf::{Factory, Hand, Value, json};

use crate::trial::TRIAL_WORKER;

const NAME: &str = "experiment";

#[derive(Subcommand)]
enum Experiment {
    New(new::New),
    List(list::List),
    Find(find::Find),
    Rename(rename::Rename),
    Relate(relate::Relate),
    Show(show::Show),
    Start(start::Start),
    Plan(plan::Plan),
    Trials(trials::Trials),
    Compare(compare::Compare),
    Finding(finding::Finding),
    Close(close::Close),
    Adopt(adopt::Adopt),
    Adoptions(adoptions::List),
    Retire(retire::Retire),
    Retirements(retirements::List),
    Reopen(reopen::Reopen),
    #[command(subcommand)]
    Trial(trial::Trial),
}

pub fn register(factory: Factory) -> Factory {
    let factory = match std::env::var(TRIAL_WORKER) {
        Ok(program) => factory.env(TRIAL_WORKER, &program),
        Err(_) => factory,
    };
    factory
        .command(command(), run)
        .program(unit::KIND, unit::work)
        .queued_lane(unit::LANE, &[unit::KIND])
        .every(admission::FUNCTION, admission::EVERY, admission::admit)
        .every(look_back::FUNCTION, look_back::EVERY, |hand| {
            look_back::record_what_can_be_told(hand).map_err(|error| format!("{error:#}"))
        })
        .every(proposing::FUNCTION, proposing::EVERY, |hand| {
            proposing::propose(hand).map_err(|error| format!("{error:#}"))
        })
}

fn command() -> Command {
    Experiment::augment_subcommands(
        Command::new(NAME)
            .about("Keep this checkout's experiments, one tracked file each under experiments/")
            .after_help(format!("To have the factory run a started experiment, land its record on the default branch, then label an open issue wf-experiment whose body has the line `{}`. The label approves spending its session budget. An issue that also has wf-ready is refused. A queued run is set aside once the label is gone or the issue is closed. The factory comments on the issue when the run ends.", admission::sample_line())),
    )
    .subcommand_required(true)
    .arg_required_else_help(true)
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> Result<()> {
    match Experiment::from_arg_matches(matches)? {
        Experiment::New(new) => new.run(hand),
        Experiment::List(list) => list.run(hand),
        Experiment::Find(find) => find.run(hand),
        Experiment::Rename(rename) => rename.run(hand),
        Experiment::Relate(relate) => relate.run(hand),
        Experiment::Show(show) => show.run(hand),
        Experiment::Start(start) => start.run(hand),
        Experiment::Plan(plan) => plan.run(hand),
        Experiment::Trials(trials) => trials.run(hand),
        Experiment::Compare(compare) => compare.run(hand),
        Experiment::Finding(finding) => finding.run(hand),
        Experiment::Close(close) => close.run(hand),
        Experiment::Adopt(adopt) => adopt.run(hand),
        Experiment::Adoptions(list) => list.run(hand),
        Experiment::Retire(retire) => retire.run(hand),
        Experiment::Retirements(list) => list.run(hand),
        Experiment::Reopen(reopen) => reopen.run(hand),
        Experiment::Trial(trial) => trial.run(hand),
    }
}

fn records(hand: &Hand<'_>) -> Result<Records> {
    Ok(Records::of_checkout(hand.root()?))
}

fn line(record: &Record) -> String {
    format!(
        "{}  {}  goal {}",
        record.title(),
        record.standing(),
        record.goal
    )
}

fn line_with(record: &Record, replacement: Option<&Record>) -> String {
    match replacement {
        None => line(record),
        Some(by) => format!("{}  replaced by {}", line(record), by.title()),
    }
}

fn as_json(record: &Record) -> Result<Value> {
    let mut shown = json!({ "title": record.title() });
    if let (Some(shown), Value::Object(fields)) =
        (shown.as_object_mut(), serde_json::to_value(record)?)
    {
        shown.extend(fields);
    }
    Ok(shown)
}

fn as_json_with(record: &Record, replacement: Option<&Record>) -> Result<Value> {
    let mut shown = as_json(record)?;
    if let Some(by) = replacement {
        shown["replaced_by"] = named(by);
    }
    Ok(shown)
}

fn with_sessions(mut shown: Value, sessions: SessionCount) -> Value {
    shown["sessions_used"] = json!(sessions.used);
    shown["over_budget"] = json!(sessions.over_budget());
    shown
}

pub fn named(record: &Record) -> Value {
    json!({ "id": record.id(), "title": record.title() })
}

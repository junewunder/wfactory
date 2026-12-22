mod close;
mod compare;
mod find;
mod list;
mod new;
mod plan;
mod rename;
mod show;
mod start;
mod trial;

use experiments::{Record, Records, State};
use wf::anyhow::Result;
use wf::clap::{self, ArgMatches, Command, FromArgMatches, Subcommand};
use wf::{Factory, Hand, Value, json};

const NAME: &str = "experiment";

#[derive(Subcommand)]
enum Experiment {
    New(new::New),
    List(list::List),
    Find(find::Find),
    Rename(rename::Rename),
    Show(show::Show),
    Start(start::Start),
    Plan(plan::Plan),
    Compare(compare::Compare),
    Close(close::Close),
    #[command(subcommand)]
    Trial(trial::Trial),
}

pub fn register(factory: Factory) -> Factory {
    factory.command(command(), run)
}

fn command() -> Command {
    Experiment::augment_subcommands(
        Command::new(NAME)
            .about("Keep this checkout's experiments, one tracked file each under experiments/"),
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
        Experiment::Show(show) => show.run(hand),
        Experiment::Start(start) => start.run(hand),
        Experiment::Plan(plan) => plan.run(hand),
        Experiment::Compare(compare) => compare.run(hand),
        Experiment::Close(close) => close.run(hand),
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
        status(record),
        record.goal
    )
}

fn status(record: &Record) -> String {
    match (record.status(), record.outcome) {
        (State::Closed, Some(outcome)) => format!("{} as {outcome}", State::Closed),
        (status, _) => status.to_string(),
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

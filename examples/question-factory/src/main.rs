mod answers;
mod check;
mod question;
mod record;
mod searches;
mod snapshot;

use std::path::PathBuf;
use std::process::ExitCode;

use wf::anyhow::{self, Context};
use wf::clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use wf::{Factory, Hand, Handler, Script, SignedDuration, json};

use crate::answers::{Asked, LandedRecord};
use crate::record::{EXAMPLE, Record, SPLIT_EXAMPLE};
use crate::searches::searches_help;

const CANNOT_CHECK: u8 = 2;
const WORKER_ENV: &str = "QUESTION_FACTORY_WORKER";
const POLL_MS_ENV: &str = "QUESTION_FACTORY_POLL_MS";

fn main() -> ExitCode {
    let factory = Factory::new("question-factory")
        .built_from(
            "examples/question-factory/Cargo.toml",
            env!("CARGO_BIN_NAME"),
        )
        .program(question::KIND, question::answer)
        .subcommands(
            Command::new("record")
                .about("Work with the record of what a question's answer rests on")
                .after_long_help(asking_help()),
            CANNOT_CHECK,
            [
                (check_command(), Handler::WithoutStore(check_record)),
                (answers_command(), Handler::WithoutStore(check_answers)),
            ],
        );
    let factory = match std::env::var(WORKER_ENV) {
        Ok(command) => factory.env(WORKER_ENV, &command).worker(Script {
            command: vec![command],
        }),
        Err(_) => factory,
    };
    match std::env::var(POLL_MS_ENV).map(|ms| ms.parse()) {
        Ok(Ok(ms)) => factory
            .looks_at_jobs_every(SignedDuration::from_millis(ms))
            .env(POLL_MS_ENV, &ms.to_string()),
        _ => factory,
    }
    .main(wf::revision!())
}

fn asking_help() -> String {
    format!(
        "To have a question answered, add a unit of kind {} and start a lane. Its payload names the record, says what is asked and may split it into smaller questions, which are answered first:\n\n{}",
        question::KIND,
        question::PAYLOAD_EXAMPLE
    )
}

fn check_command() -> Command {
    Command::new("check")
        .about("Check the evidence of each claim in a record against the commit it names")
        .long_about("Check the evidence of each claim in a record against the commit it names. Quotes are looked up and searches run again at that commit, never in the working files. Whether an inferred claim follows from the claims it rests on is left to a reader. Exits 0 when the record holds, 1 when it does not, and 2 when it could not be checked.")
        .after_long_help(record_help())
        .arg(record_arg())
}

fn record_arg() -> Arg {
    Arg::new("record")
        .value_name("FILE")
        .help("The record, one tracked TOML file for each question, such as questions/price-parsing.toml")
        .required(true)
        .value_parser(value_parser!(PathBuf))
}

fn answers_command() -> Command {
    Command::new("answers")
        .about("Check that a record answers the question its unit asks and leaves out none of the smaller ones")
        .long_about("Check that a record answers the question its unit asks and leaves out none of the smaller ones it was split into. A record can hold and still fail this. Exits 0 when it does, 1 when it does not, and 2 when it could not be checked.")
        .arg(record_arg())
        .arg(
            Arg::new("asks")
                .long("asks")
                .value_name("QUESTION")
                .help("The question, as it was asked")
                .required(true),
        )
        .arg(
            Arg::new("at")
                .long("at")
                .value_name("COMMIT")
                .help("The commit it is asked at")
                .required(true),
        )
        .arg(
            Arg::new("landed")
                .long("landed")
                .value_name("PATH@COMMIT")
                .help("A smaller question's record and the commit it landed at")
                .action(ArgAction::Append)
                .value_parser(LandedRecord::parse),
        )
        .arg(
            Arg::new("unanswered")
                .long("unanswered")
                .value_name("PATH")
                .help("The record a smaller question would have landed, had it got an answer")
                .action(ArgAction::Append),
        )
}

fn record_help() -> String {
    format!(
        "{}\n\nAn example record:\n\n{EXAMPLE}\nThe record of a question that was split into smaller ones:\n\n{SPLIT_EXAMPLE}",
        searches_help()
    )
}

fn check_record(matches: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    judge(
        matches,
        hand,
        "the evidence of every claim holds",
        |record| check::problems(hand.root()?, record),
    )
}

fn check_answers(matches: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let text = |name: &str| matches.get_one::<String>(name).cloned().unwrap_or_default();
    let asked = Asked {
        asks: text("asks"),
        at: text("at"),
        landed: matches
            .get_many::<LandedRecord>("landed")
            .into_iter()
            .flatten()
            .cloned()
            .collect(),
        unanswered: matches
            .get_many::<String>("unanswered")
            .into_iter()
            .flatten()
            .cloned()
            .collect(),
    };
    judge(matches, hand, "it answers what was asked", |record| {
        answers::problems(hand.root()?, record, &asked)
    })
}

fn judge(
    matches: &ArgMatches,
    hand: &Hand<'_, ()>,
    holds: &str,
    problems_of: impl FnOnce(&Record) -> anyhow::Result<Vec<String>>,
) -> anyhow::Result<ExitCode> {
    let path = matches
        .get_one::<PathBuf>("record")
        .context("name the record to check")?;
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read the record {}", path.display()))?;
    let problems = match Record::parse(&text) {
        Ok(record) => problems_of(&record)?,
        Err(error) => vec![format!("the record cannot be read: {error}")],
    };
    let shown = path.display().to_string();
    let human = if problems.is_empty() {
        format!("{shown}: {holds}")
    } else {
        format!("{shown} does not hold:\n{}", problems.join("\n"))
    };
    hand.show(&human, &json!({ "record": shown, "problems": problems }))?;
    Ok(if problems.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

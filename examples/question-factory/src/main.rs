mod answers;
mod ask_again;
mod check;
mod drift;
mod question;
mod record;
mod renewal;
mod searches;
mod snapshot;

use std::path::PathBuf;
use std::process::ExitCode;

use wf::anyhow::{self, Context};
use wf::clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use wf::{Factory, Hand, Handler, Script, SignedDuration, json};

use crate::answers::{Asked, LandedRecord};
use crate::drift::{Drift, Reads};
use crate::record::{EXAMPLE, RENEWED_EXAMPLE, Record, SPLIT_EXAMPLE, is_record_path};
use crate::searches::searches_help;
use crate::snapshot::Snapshot;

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
        .every(ask_again::FUNCTION, ask_again::EVERY, ask_again::ask_again)
        .subcommands(
            Command::new("record")
                .about("Work with the record of what a question's answer rests on")
                .after_long_help(asking_help()),
            CANNOT_CHECK,
            [
                (check_command(), Handler::WithoutStore(check_record)),
                (answers_command(), Handler::WithoutStore(check_answers)),
                (due_command(), Handler::WithoutStore(show_due)),
                (renews_command(), Handler::WithoutStore(check_renews)),
            ],
        );
    let factory = ntfy::register(factory);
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
        "To have a question answered, add a unit of kind {} and start a lane. Its payload names the record, says what is asked and may split it into smaller questions, which are answered first:\n\n{}\n\nThe scheduled function {} files one more for each record that holds claims whose evidence changed, about those claims only. Such a record keeps each replaced claim beside what replaced it.",
        question::KIND,
        question::PAYLOAD_EXAMPLE,
        ask_again::FUNCTION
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

fn due_command() -> Command {
    Command::new("due")
        .about("List the claims whose evidence changed since they were made, and those inferred from them")
        .long_about(format!("Look up each quote and run each search of the landed records again at the tip. A claim is current when its evidence is still there, wherever in its file those lines stand now. It is due when its evidence changed, or when a claim it rests on or cites is due, and the change is named. A claim that cannot be checked reads unknown. Claims that were replaced are left out. Exits 0 when every claim is current, 1 when one is due or unknown, and 2 when nothing could be checked. The scheduled function {} files a question for the due claims of each record.", ask_again::FUNCTION))
        .arg(
            Arg::new("record")
                .value_name("PATH")
                .help("A record to check, by its path at the tip, such as questions/price-parsing.toml; every record there when none is named")
                .action(ArgAction::Append),
        )
        .arg(
            Arg::new("tip")
                .long("tip")
                .value_name("REV")
                .help("The commit to read the records and check their evidence at; the default is the branch that answers land on, as it was last fetched")
                .default_value(ask_again::TIP),
        )
}

fn renews_command() -> Command {
    Command::new("renews")
        .about("Check that a record asked again keeps its old claims and replaces those that were due, and no other")
        .long_about("Check that a record asked again keeps every claim of the landed one word for word, replaces each that was due and no other, takes new evidence from the commit it is asked at, and adds no claim that is due there already. Exits 0 when it does, 1 when it does not, and 2 when it could not be checked.")
        .arg(record_arg())
        .arg(
            Arg::new("at")
                .long("at")
                .value_name("COMMIT")
                .help("The commit it is asked again at, which holds the landed record")
                .required(true),
        )
}

fn record_help() -> String {
    format!(
        "{}\n\nAn example record:\n\n{EXAMPLE}\nThe record of a question that was split into smaller ones:\n\n{SPLIT_EXAMPLE}\nThe record of a question that was asked again, where new claims carry the commit they were read `at` and name what they replace:\n\n{RENEWED_EXAMPLE}",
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

fn check_renews(matches: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let at = matches
        .get_one::<String>("at")
        .context("name the commit it is asked again at")?;
    let path = matches
        .get_one::<PathBuf>("record")
        .and_then(|path| path.to_str())
        .filter(|path| is_record_path(path))
        .context("name the record by its path from the repository's root, such as questions/price-parsing.toml")?;
    judge(
        matches,
        hand,
        "it keeps what stood and replaces what was due",
        |record| renewal::problems(hand.root()?, path, record, at),
    )
}

fn show_due(matches: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let root = hand.root()?;
    let rev = matches
        .get_one::<String>("tip")
        .context("name the commit to check at with --tip")?;
    let tip = Snapshot::commit_named(root, rev)?.with_context(|| {
        format!("{rev} is no commit in this repository: fetch it, or name another with --tip")
    })?;
    let mut drift = Drift::at(root, &tip)?;
    let paths: Vec<String> = match matches.get_many::<String>("record") {
        Some(named) => named.cloned().collect(),
        None => drift.records()?,
    };
    let mut lines = Vec::new();
    let mut records = Vec::new();
    let mut all_current = true;
    for path in &paths {
        let read = match drift.record(path)? {
            Ok(record) => drift.claims_read(&record),
            Err(why) => {
                all_current = false;
                lines.push(format!("unknown  every claim in {why}"));
                records.push(json!({ "record": path, "reads": "unknown", "why": why }));
                continue;
            }
        };
        for (claim, reads) in &read {
            lines.push(match reads {
                Reads::Current => format!("current  {path} {claim:?}"),
                Reads::Due(why) => format!("due      {path} {claim:?}: {why}"),
                Reads::Unknown(why) => format!("unknown  {path} {claim:?}: {why}"),
            });
            all_current &= *reads == Reads::Current;
        }
        records.push(json!({ "record": path, "claims": read }));
    }
    if paths.is_empty() {
        lines.push(format!("there is no record at {tip}"));
    }
    hand.show(
        &lines.join("\n"),
        &json!({ "tip": tip, "records": records }),
    )?;
    Ok(if all_current {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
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

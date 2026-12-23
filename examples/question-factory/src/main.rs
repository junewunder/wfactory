mod check;
mod record;
mod searches;
mod snapshot;

use std::path::PathBuf;
use std::process::ExitCode;

use wf::anyhow::{self, Context};
use wf::clap::{Arg, ArgMatches, Command, value_parser};
use wf::{Factory, Hand, Handler, json};

use crate::record::{EXAMPLE, Record};
use crate::searches::SEARCHES;

const CANNOT_CHECK: u8 = 2;

fn main() -> ExitCode {
    Factory::new("question-factory")
        .built_from(
            "examples/question-factory/Cargo.toml",
            env!("CARGO_BIN_NAME"),
        )
        .subcommands(
            Command::new("record")
                .about("Work with the record of what a question's answer rests on"),
            CANNOT_CHECK,
            [(check_command(), Handler::WithoutStore(check_record))],
        )
        .main()
}

fn check_command() -> Command {
    Command::new("check")
        .about("Check the evidence of each claim in a record against the commit it names")
        .long_about("Check the evidence of each claim in a record against the commit it names. Quotes are looked up and searches run again at that commit, never in the working files. Whether an inferred claim follows from the claims it rests on is left to a reader. Exits 0 when the record holds, 1 when it does not, and 2 when it could not be checked.")
        .after_long_help(record_help())
        .arg(
            Arg::new("record")
                .value_name("FILE")
                .help("The record, one tracked TOML file for each question, such as questions/price-parsing.toml")
                .required(true)
                .value_parser(value_parser!(PathBuf)),
        )
}

fn record_help() -> String {
    let searches: Vec<String> = SEARCHES
        .iter()
        .map(|(name, finds)| format!("  {name}  {finds}"))
        .collect();
    format!(
        "Searches a claim may cite in `by`:\n{}\n\nAn example record:\n\n{EXAMPLE}",
        searches.join("\n")
    )
}

fn check_record(matches: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let path = matches
        .get_one::<PathBuf>("record")
        .context("name the record to check")?;
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read the record {}", path.display()))?;
    let problems = match Record::parse(&text) {
        Ok(record) => check::problems(hand.root()?, &record)?,
        Err(error) => vec![format!("the record cannot be read: {error}")],
    };
    let shown = path.display().to_string();
    let human = if problems.is_empty() {
        format!("{shown}: the evidence of every claim holds")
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

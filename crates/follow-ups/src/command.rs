use std::path::PathBuf;

use anyhow::Context;
use clap::{Arg, ArgMatches, Command, value_parser};
use wf::{Factory, Hand};

use crate::collect::collect;

const TRANSCRIPTS: &str = "transcripts";

pub fn register(factory: Factory) -> Factory {
    factory.command(command(), run)
}

fn command() -> Command {
    Command::new("follow-ups")
        .about("What a person typed after an agent had started, kept as private data")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(
            Command::new("collect")
                .about("Keep each message typed after a session's first tool call, with the calls just before it")
                .after_help("Reads Claude Code's transcripts and writes only to follow-ups/ in the state directory, one JSON record a line. Nothing runs this on a schedule and nothing reads the records into a prompt. What was typed before a session's first tool call is its request and is left out. So are headless sessions, subagents and messages marked as sent by a program. Collecting again adds only what is new, and keeps the records of transcripts since deleted.")
                .arg(
                    Arg::new(TRANSCRIPTS)
                        .long(TRANSCRIPTS)
                        .value_name("DIR")
                        .required(true)
                        .value_parser(value_parser!(PathBuf))
                        .help("The folder to read .jsonl transcripts from, with every folder below it, such as one project's folder under ~/.claude/projects"),
                ),
        )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let Some(("collect", asked)) = matches.subcommand() else {
        anyhow::bail!("follow-ups needs collect");
    };
    let transcripts = asked
        .get_one::<PathBuf>(TRANSCRIPTS)
        .context("follow-ups collect needs --transcripts DIR")?;
    let collected = collect(transcripts, hand.state_dir())?;
    hand.show(&collected.human(), &serde_json::to_value(&collected)?)
}

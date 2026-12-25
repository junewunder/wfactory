use std::path::PathBuf;

use anyhow::Context;
use clap::{Arg, ArgMatches, Command};
use wf::Hand;

use crate::calls::StateLog;
use crate::command::{Subcommand, parse_with_calls, write_new};
use crate::count::FrictionName;
use crate::picked::{picked_calls, sessions_arg};
use crate::sample::Sample;

pub const SUBCOMMAND: Subcommand = Subcommand { declare, run };

fn declare() -> Command {
    Command::new("sample")
        .about("Write the calls around a friction to a file, with only what may be made public")
        .after_help("Takes the first three sessions friction show gives examples from and labels them A, B and C. Each line is the call's position in its session, its tool and no more than this:\n  Bash: each command's shape. A program, subcommand or long flag is written only when wf knows it as a common one, and otherwise reads <program>, <arg> or <flag>. A program run as ./FILE or by its whole path is written as a path. A short flag keeps its first letter, and what follows it reads <v> unless wf knows the letters as common ones. A path inside the session's work tree is relative to it, any other path is <outside>, quoted text is <str>, and every other argument is a placeholder. An inline script shows only its interpreter.\n  Read, Edit, Write, NotebookEdit, Grep and Glob: the path, relative to the work tree, or <outside>.\n  Any other tool: nothing more.\n\nThe calls of the friction are marked *. A relative path reads <outside> when the log cannot tell that the shell was in the work tree, as in a session the owner opened. A path inside the work tree is written as it is, so read the file before you publish it. wf publishes nothing.")
        .arg(
            Arg::new("name")
                .value_name("NAME")
                .required(true)
                .value_parser(parse_with_calls)
                .help("The name friction list gives, such as command:1a2b3c4d"),
        )
        .arg(
            Arg::new("to")
                .long("to")
                .value_name("FILE")
                .required(true)
                .value_parser(clap::value_parser!(PathBuf))
                .help("The file to write. One that exists is left alone and refused"),
        )
        .arg(
            Arg::new("around")
                .long("around")
                .value_name("N")
                .value_parser(clap::value_parser!(usize))
                .default_value("5")
                .help("How many calls to write before and after each call of the friction"),
        )
        .arg(sessions_arg())
}

fn run(asked: &ArgMatches, _: &[String], hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let name = asked
        .get_one::<FrictionName>("name")
        .context("friction sample needs a NAME")?;
    let file = asked
        .get_one::<PathBuf>("to")
        .context("friction sample needs --to FILE")?;
    let around = asked
        .get_one::<usize>("around")
        .context("friction sample needs a number of calls")?;
    let log = StateLog::open(hand.state_dir())?;
    let sample = Sample::of(&picked_calls(asked, &log, None, &[], hand)?, name, *around)
        .with_context(|| {
            format!(
                "no session has the friction {}: friction list shows every name",
                name.as_str()
            )
        })?;
    write_new("sample", file, &sample.text())?;
    let (sessions, calls) = (sample.sessions(), sample.calls());
    hand.show(
        &format!(
            "wrote {calls} calls from {sessions} sessions to {}: read it before you publish it",
            file.display()
        ),
        &serde_json::json!({
            "name": name.as_str(),
            "file": file,
            "sessions": sessions,
            "calls": calls,
        }),
    )
}

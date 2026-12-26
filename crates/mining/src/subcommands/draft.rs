use std::num::NonZeroUsize;
use std::path::PathBuf;

use anyhow::Context;
use clap::{Arg, ArgMatches, Command};
use wf::Hand;

use crate::command::{InThisFactory, Subcommand, parse_with_calls, write_new};
use crate::count::FrictionName;
use crate::draft::Draft;
use crate::picked::{picked_calls, sessions_arg};

pub const SUBCOMMAND: Subcommand = Subcommand { declare, run };

fn declare() -> Command {
    Command::new("draft")
        .about("Write a draft issue about one friction to a file, for a person to finish")
        .after_help("Reads the whole log, and the transcripts of the sessions someone opened. The file holds Markdown: a title, how many judged sessions had the friction, its calls and units, the period those sessions ended in, up to three example calls, the checks, jobs and tools involved, the paths that more than one example shows, and a **Done when**. Its first bullet is the friction compare that must find the friction gone, with how many judged sessions that takes: at least as many as here, and enough that none having it would be unlikely had nothing changed. Its second is marked REPLACE THIS LINE: write there what the work itself must do.\n\nA check or job is named when a call asked for it or ran its command in the shell, and only when wf knows the session was offered it. The example calls show no more than friction sample does. A call-failure also gives its message as friction list titles it, and the call that worked next, with the paths taken out of both. A session logged twice counts once, as in friction compare.\n\nThe words of a failure's message are written as they are, and so are unit titles, except that an absolute path in them reads [path]. So read the file before you publish it. wf publishes nothing, calls no tracker and adds no unit.")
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
            Arg::new("min-sessions")
                .long("min-sessions")
                .value_name("N")
                .value_parser(clap::value_parser!(NonZeroUsize))
                .default_value("5")
                .help("Refuse a friction seen in fewer sessions than this"),
        )
        .arg(sessions_arg())
}

fn run(asked: &ArgMatches, here: &InThisFactory, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let name = asked
        .get_one::<FrictionName>("name")
        .context("friction draft needs a NAME")?;
    let file = asked
        .get_one::<PathBuf>("to")
        .context("friction draft needs --to FILE")?;
    let min_sessions = asked
        .get_one::<NonZeroUsize>("min-sessions")
        .context("friction draft needs a minimum session count")?;
    let log = here.log(hand)?;
    let draft = Draft::of(
        &picked_calls(asked, &log, None, &[], hand)?.each_session_once(),
        name,
        min_sessions.get(),
    )?;
    write_new("draft", file, &draft.text())?;
    hand.show(
        &format!(
            "wrote a draft issue to {}: replace its marked line and read it before you publish it",
            file.display()
        ),
        &serde_json::json!({
            "name": name.as_str(),
            "file": file,
            "sessions": draft.sessions(),
            "units": draft.units(),
        }),
    )
}

use std::process::ExitCode;

use anyhow::Context;
use clap::{Arg, ArgMatches, Command};
use wf::Hand;

use super::{folders, transcripts_arg};
use crate::kept::Keeping;
use crate::sessions::Sessions;
use crate::view::View;

pub const fn view<K: Keeping>() -> View {
    View {
        declare: command,
        run: run::<K>,
    }
}

const SESSION: &str = "session";

fn command() -> Command {
    Command::new("show")
        .about("Show the facts of one session")
        .arg(
            Arg::new(SESSION)
                .value_name("ID")
                .required(true)
                .help("The session's id, as facts list shows it"),
        )
        .arg(transcripts_arg())
        .after_help("A check is one the factory names, asked for with run_check or run as its command in the shell. One run in the shell passed or failed only when the shell's exit code can tell: through a pipe, in the background or before another command, its result is unknown. A run_check that ran nothing is not counted: it found an earlier pass on the same files, could not run the check, or was still waiting to start it. Edits are the calls that edit a file, also those that failed. Calls of subagents are left out. A lane's session whose transcript is gone gets its facts from the log, which never holds whether a call worked: what it lacks is unknown, null in --json. Guards and guides come from the log, and are unknown for a session none of whose hooks reached the factory. The harness is a fingerprint of the instruction files and of the files the factory declares as guides, guards, checks, jobs and tools, as they were in the commit the session started at: --json has one for each, null where the file had uncommitted changes then. Two sessions with one fingerprint met the same harness, whatever their dates. The server build is that of the server that first offered the session its tools. What wf did not understand of a transcript is unfamiliar, and a fact read from it is unknown and not zero: facts formats lists this for each version of the app. How a session ended is unknown when the log has neither its answer nor a job of it that still runs.")
}

fn run<K: Keeping>(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let session = asked
        .get_one::<String>(SESSION)
        .context("facts show needs the id of a session: facts list shows them")?;
    let sessions = Sessions::find(hand, &folders(asked))?.with_harness::<K>(hand)?;
    if let Some(since) = sessions.forgotten_since(session) {
        anyhow::bail!(
            "session {session} was forgotten on request at {since:.0}, so no facts of it are shown"
        );
    }
    let facts = sessions
        .facts(session)?
        .with_context(|| {
            format!(
                "no session {session} has a transcript of this checkout or is in the log: facts list shows those that are, and --transcripts DIR reads one more folder"
            )
        })?;
    hand.show(&facts.in_words(), &serde_json::to_value(&facts)?)?;
    Ok(ExitCode::SUCCESS)
}

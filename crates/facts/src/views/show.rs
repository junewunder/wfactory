use std::process::ExitCode;

use anyhow::Context;
use clap::{Arg, ArgMatches, Command};
use wf::{Hand, json};

use super::{derived_another_way, folders, refuse_the_forgotten, transcripts_arg};
use crate::for_the_person::how_they_ended;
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
        .after_help("A check is one the factory names, asked for with run_check or run as its command in the shell. One run in the shell passed or failed only when the shell's exit code can tell: through a pipe, in the background or before another command, its result is unknown. A run_check that ran nothing is not counted: it found an earlier pass on the same files, could not run the check, or was still waiting to start it. Edits are the calls that edit a file, also those that failed. Calls of subagents are left out. A Codex script that ran two commands is two calls, each with its own result. A session whose transcript was deleted has the facts kept when it was last read, and says that they can no longer be checked. Derived as, in --json, names the version of wf's reading and a fingerprint of the checks the factory named: facts with another one may not compare. A lane's session whose transcript was gone before it was read gets its facts from the log, which never holds whether a call worked: what it lacks is unknown, null in --json. Guards and guides come from the log, and are unknown for a session none of whose hooks reached the factory. The harness is a fingerprint of the instruction files and of the files the factory declares as guides, guards, checks, jobs and tools, as they were in the commit the session started at: --json has one for each, null where the file had uncommitted changes then. Two sessions with one fingerprint met the same harness, whatever their dates. The server build is that of the server that first offered the session its tools. What wf did not understand of a transcript is unfamiliar, and a fact read from it is unknown and not zero: facts formats lists this for each version of the app. How a session ended is unknown when the log has neither its answer nor a job of it that still runs.\n\nFor the person says what became of its work, by what happened next and by no word anyone said. Accepted: a change it is linked to landed, as facts changes shows them, and before that no other session edited it later. The other sessions that count are those linked to that change, and those that edited a file of it in the same checkout, unless they are known to have been on another branch. Corrected: the person refused a call and said why, or another session changed lines it had written before they landed. Left unfinished: it edited files, and a week later neither a change nor a commit on any branch that is still here holds them. Work kept only in a stash, or in a commit whose branch was deleted, is on no branch. A commit that was rebased, amended or squashed is compared by the lines it added with later commits on branches, while git still has it. Not known: everything else, such as a session that only answered a question, or one whose transcript does not show the lines it wrote to files that later commits changed. What a forked session copied from the one before it is not its own work. Too early to say: its last event is less than a day old, or its last edit less than a week and nothing has settled it yet. Interruptions are shown and decide nothing. This reads transcripts anew and asks GitHub which pull requests were merged, and keeps nothing of either.")
}

fn run<K: Keeping>(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let session = asked
        .get_one::<String>(SESSION)
        .context("facts show needs the id of a session: facts list shows them")?;
    let sessions = Sessions::find(hand, &folders(asked))?.with_harness::<K>(hand)?;
    refuse_the_forgotten(&sessions, session)?;
    let facts = sessions
        .facts(session)?
        .with_context(|| {
            format!(
                "no session {session} has a transcript of this checkout or is in the log: facts list shows those that are, and --transcripts DIR reads one more folder"
            )
        })?;
    let ended = how_they_ended(hand, &sessions, std::slice::from_ref(&facts), None)?;
    let mut words = facts.in_words();
    let for_the_person = ended
        .of
        .first()
        .context("no answer was given for this session")?;
    words.push_str(&format!("\nfor the person: {}", for_the_person.in_words()));
    words.extend(ended.what_may_be_missing());
    let another_way = sessions.was_derived_another_way(&facts);
    words.extend(derived_another_way(usize::from(another_way)));
    let mut shown = serde_json::to_value(&facts)?;
    shown["for_the_person"] = serde_json::to_value(for_the_person)?;
    shown["github_not_read"] = json!(ended.github_not_read);
    shown["derived_another_way"] = json!(another_way);
    hand.show(&words, &shown)?;
    Ok(ExitCode::SUCCESS)
}

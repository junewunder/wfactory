use std::process::ExitCode;

use clap::{ArgMatches, Command};
use wf::Hand;

use super::{folders, since, since_arg, transcripts_arg};
use crate::harness::{Change, Changed, History, State, short};
use crate::kept::Keeping;
use crate::sessions::Sessions;
use crate::view::View;

pub const fn view<K: Keeping>() -> View {
    View {
        declare: command,
        run: run::<K>,
    }
}

fn command() -> Command {
    Command::new("harness")
        .about("List when each piece of the harness was added, changed or removed, and how many sessions ran under each state")
        .arg(since_arg("30d", "Only changes this recent, and sessions with an event this recent, such as 12h or 90d"))
        .arg(transcripts_arg())
        .after_help("A piece is an instruction file an app reads, or a file the factory declares as a guide, guard, check, job or tool. A Rust file and the folder of its name are one piece, and a piece takes in the files it imports, links to or takes its text from. This build's declaration says which files count, at every commit.\n\nThe dates are when each change landed on the default branch, as this checkout last fetched it. Sessions are not sorted by these dates: each is counted under the state its piece had in the commit that session started at. A state that comes back is the same state, so its sessions are counted at each place it stands.\n\nA piece with uncommitted changes when a session started is unknown for that session, and so is one that was not committed yet when git named only an untracked folder it may have been in. All pieces are unknown when nothing recorded the commit it started at, or that commit is gone. Files git ignores, such as CLAUDE.local.md, are not seen, nor are those outside the repository.\n\nOnly names and fingerprints are read out, no text. facts show ID --json has the fingerprint of each piece one session met.")
}

fn run<K: Keeping>(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let since = since(asked, hand)?;
    let sessions = Sessions::find(hand, &folders(asked))?.with_harness::<K>(hand)?;
    let history = sessions.harness_since(hand, since)?;
    hand.show(&in_words(&history), &serde_json::to_value(&history)?)?;
    Ok(ExitCode::SUCCESS)
}

fn counted(count: usize) -> String {
    match count {
        1 => String::from("1 session"),
        count => format!("{count} sessions"),
    }
}

fn row(state: &State) -> [String; 4] {
    let (at, commit) = match (state.at, &state.commit) {
        (Some(at), Some(commit)) => (format!("  {at:.0}"), short(commit).to_owned()),
        _ => (String::from("  before"), String::new()),
    };
    let sessions = counted(state.sessions);
    let (what, sessions) = match state.change {
        Change::StoodBefore => ("stood", sessions),
        Change::Added => ("added", sessions),
        Change::Changed => ("changed", sessions),
        Change::Removed => ("removed", format!("{sessions} without it")),
    };
    [at, commit, what.to_owned(), sessions]
}

fn block(changed: &Changed) -> String {
    let rows: Vec<[String; 4]> = changed.states.iter().map(row).collect();
    let is_shown_as_removed = changed
        .states
        .iter()
        .any(|state| state.change == Change::Removed);
    let others = [
        (
            changed.sessions_without_it,
            "without it",
            !is_shown_as_removed,
        ),
        (
            changed.sessions_under_another_state,
            "under a state not listed here, from before or from a branch",
            true,
        ),
        (
            changed.sessions_unknown,
            "unknown, for uncommitted changes to it or an untracked folder it may have been in",
            true,
        ),
    ];
    let others: String = others
        .into_iter()
        .filter(|(count, _, is_told_here)| *count > 0 && *is_told_here)
        .map(|(count, how, _)| format!("\n  {} {how}", counted(count)))
        .collect();
    format!(
        "{} ({})\n{}{others}",
        changed.piece,
        changed.kind,
        wf::table(&rows)
    )
}

fn in_words(history: &History) -> String {
    let mut words = format!(
        "{} since {:.0}, on {}: {} pieces changed, {} did not",
        counted(history.sessions),
        history.since,
        history.of,
        history.changed.len(),
        history.unchanged.len()
    );
    for (why, count) in &history.sessions_with_no_known_harness {
        words.push_str(&format!(
            "\n{} with an unknown harness: {why}",
            counted(*count)
        ));
    }
    if history.history_is_cut_short {
        words.push_str("\nthis clone is shallow, so what its first commit holds is listed as added there: git fetch --unshallow gets the rest");
    }
    for changed in &history.changed {
        words.push_str("\n\n");
        words.push_str(&block(changed));
    }
    words
}

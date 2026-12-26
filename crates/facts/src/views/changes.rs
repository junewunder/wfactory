use std::process::ExitCode;

use clap::{Arg, ArgMatches, Command, value_parser};
use wf::Hand;

use super::{and_more, counted, day, folders, how_many_changes, since, since_arg, transcripts_arg};
use crate::changes::{Changes, Landed, LedToNothing, LinkedBy, changes};
use crate::harness::short;
use crate::sessions::Sessions;
use crate::view::View;

const LIMIT: &str = "limit";
const NONE: &str = "-";

pub const fn view() -> View {
    View {
        declare: command,
        run,
    }
}

fn command() -> Command {
    Command::new("changes")
        .about("Show which sessions made each change that landed on the default branch, and which edited files and led to no change")
        .arg(since_arg("7d", "Only changes that landed, and sessions that edited, this recently, such as 12h or 30d"))
        .arg(transcripts_arg())
        .arg(
            Arg::new(LIMIT)
                .long(LIMIT)
                .value_name("COUNT")
                .default_value("20")
                .value_parser(value_parser!(u32).range(1..))
                .help("How many changes and sessions to print of each list. --json always has them all"),
        )
        .after_help("A change is a merged pull request, or a commit or merge pushed to the default branch without one. Git does not say which commits were pushed together, so each is counted by itself. Pull requests are read from GitHub, pushes from what this checkout last fetched. Nothing is written to either, and nothing is kept.\n\nA session belongs to a change by the first of these that holds, and LINKED BY names it. pull request: the session opened it, or its transcript names it and the session worked on its branch, made one of its commits or edited most of its files. branch: it edited or committed on the branch of the pull request before that landed. commits: git told it of a commit of the change as it was made. When none of these finds a session for a change, those count that ran as a commit of it was made and had edited most of the files of that commit by then.\n\nA session that only read a pull request or commented on it is not linked, though its transcript names it. What a subagent did belongs to the session that started it. A change can have several sessions, and a session several changes.\n\nFiles git ignores count for nothing here. A session that edited others of this checkout within the period and is linked to nothing is listed with the last branch it worked on, if that is known, is not the default branch and still exists here or on the remote. Its work may still be open. A change with no session may be the work of another person or machine, whose sessions are not read, or done without an agent.\n\nA session whose transcript was deleted cannot be linked. Those whose facts were kept are counted.")
}

fn in_a_word(linked_by: LinkedBy) -> &'static str {
    match linked_by {
        LinkedBy::PullRequest => "pull request",
        LinkedBy::Branch => "branch",
        LinkedBy::Commits => "commits",
    }
}

fn rows(change: &Landed) -> Vec<[String; 5]> {
    let commit = change.commit.as_deref().map_or(NONE, short);
    let title = change.title.clone().unwrap_or_else(|| {
        let number = change.pull_request.unwrap_or_default();
        format!("pull request #{number}, not fetched here yet")
    });
    let mut first = [day(change.landed), commit.to_owned(), title];
    let mut sessions = change
        .sessions
        .iter()
        .map(|link| [link.session.clone(), in_a_word(link.linked_by).to_owned()])
        .collect::<Vec<_>>();
    if sessions.is_empty() {
        sessions.push([String::from("not known"), String::from(NONE)]);
    }
    sessions
        .into_iter()
        .map(|[session, linked_by]| {
            let [landed, commit, title] = std::mem::take(&mut first);
            [landed, commit, session, linked_by, title]
        })
        .collect()
}

fn landed(shown: &Changes, limit: usize) -> String {
    let mut table = vec![["LANDED", "COMMIT", "SESSION", "LINKED BY", "CHANGE"].map(String::from)];
    table.extend(shown.changes.iter().take(limit).flat_map(rows));
    format!(
        "{}{}",
        wf::table(&table),
        and_more(shown.changes.len(), limit)
    )
}

fn nothing(sessions: &[LedToNothing], limit: usize) -> String {
    let mut table = vec![["LAST EDIT", "FILES", "SESSION", "BRANCH"].map(String::from)];
    table.extend(sessions.iter().take(limit).map(|one| {
        [
            day(one.last_edit),
            one.files_edited.to_string(),
            one.session.clone(),
            one.branch.clone().unwrap_or_else(|| String::from(NONE)),
        ]
    }));
    format!(
        "Edited files and linked to no change\n{}{}",
        wf::table(&table),
        and_more(sessions.len(), limit)
    )
}

fn in_words(shown: &Changes, limit: usize) -> String {
    let with_a_session = shown
        .changes
        .iter()
        .filter(|change| !change.sessions.is_empty())
        .count();
    let mut words = vec![format!(
        "{} on {} since {}, {with_a_session} of them linked to a session",
        how_many_changes(shown.changes.len()),
        shown.of,
        day(shown.since)
    )];
    if let Some(why) = &shown.github_not_read {
        words.push(format!(
            "GitHub could not be read, so these are from git alone, as last fetched. What may be missing: pull requests merged since that fetch, and the branch and commits of a squashed or rebased one, so sessions that worked on it may be listed as linked to nothing. One whose number its commit does not name counts as a push. {why}"
        ));
    }
    if shown.history_is_cut_short {
        words.push(String::from(
            "This clone is shallow, so changes before its first commit are missing: git fetch --unshallow gets them",
        ));
    }
    if !shown.changes.is_empty() {
        words.push(landed(shown, limit));
    }
    if with_a_session < shown.changes.len() {
        words.push(String::from(
            "not known: no session read here made it. Those of other people and other machines are not read, nor is work done without an agent",
        ));
    }
    if !shown.sessions_linked_to_nothing.is_empty() {
        words.push(nothing(&shown.sessions_linked_to_nothing, limit));
    }
    if shown.sessions_without_a_transcript > 0 {
        words.push(format!(
            "{} that edited could not be linked: the transcript was deleted",
            counted(shown.sessions_without_a_transcript)
        ));
    }
    words.join("\n\n")
}

fn run(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let sessions = Sessions::find(hand, &folders(asked))?;
    let shown = changes(hand, &sessions, since(asked, hand)?)?;
    let limit = asked.get_one::<u32>(LIMIT).copied().unwrap_or_default();
    hand.show(
        &in_words(&shown, usize::try_from(limit)?),
        &serde_json::to_value(&shown)?,
    )?;
    Ok(ExitCode::SUCCESS)
}

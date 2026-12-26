use std::process::ExitCode;

use clap::{ArgMatches, Command};
use jiff::SignedDuration;
use wf::{Hand, json};

use super::{folders, since, since_arg, transcripts_arg};
use crate::formats::{versions_by_name, versions_not_read};
use crate::picked_up::{Counted, Week, weeks_since};
use crate::sessions::Sessions;
use crate::view::View;

pub const fn view() -> View {
    View {
        declare: command,
        run,
    }
}

fn command() -> Command {
    Command::new("picked-up")
        .about("Count per week the sessions that began by finding out what an earlier one did, how, and what it cost them")
        .arg(since_arg("56d", "Only sessions started this recently, such as 30d, and those started earlier in the same week"))
        .arg(transcripts_arg())
        .after_help("Counts the sessions a person opened, by the week they started in, from Monday in UTC. Those of lanes, and those a program started, are left out.\n\nA session picks up when, before its first edit, it reads another session's transcript, chat, recap or handover note. A session without an edit is judged over its first 30 calls and shown apart. A file written to a scratch folder such as /tmp is no edit.\n\nThe ways: a transcript file read raw, with a tool, jq, grep or a script; a chat read through T3 Code; sessions show; the file of a recap; and a note whose file name says handover or handoff. A session that used two ways is counted under both. Its own transcript, its own chat and those of the subagents and chats it started do not count, nor do the app's memory notes. Listing transcripts is not reading them. What a subagent read, and a chat read from the app's database, are not seen.\n\nMore than ten different sessions read is a task of its own, such as a report, and is counted apart. A pattern such as *.jsonl counts each transcript here now that had begun by then, so one removed since is missed.\n\nThe calls are those that read another session. The time runs from each until the agent's next reply, so it takes in what the agent thought about it.\n\nThe last table counts the first message a person typed in each session, and those with the link or id of another session. A session whose calls, edits or times wf cannot read, as after a new version of the app changed its format, is left out, and how many those are is said with the version. Only counts are printed.")
}

fn or_dash(figure: Option<String>) -> String {
    figure.unwrap_or_else(|| String::from("-"))
}

fn table_of(weeks: &[Week], of: fn(&Week) -> &Counted) -> String {
    let mut rows = vec![
        [
            "WEEK FROM",
            "SESSIONS",
            "PICKED UP",
            "TRANSCRIPT",
            "CHAT",
            "SESSIONS SHOW",
            "RECAP",
            "HANDOVER NOTE",
            "MEDIAN CALLS",
            "MEDIAN TIME",
            "OVER TEN READ",
        ]
        .map(String::from)
        .to_vec(),
    ];
    rows.extend(weeks.iter().map(|week| {
        let counted = of(week);
        let mut row = vec![
            week.from.to_string(),
            counted.sessions.to_string(),
            counted.picked_up.to_string(),
        ];
        row.extend(counted.by_way.values().map(usize::to_string));
        row.extend([
            or_dash(counted.median_calls.map(|calls| calls.to_string())),
            or_dash(counted.median_seconds.map(|seconds| {
                let time = SignedDuration::from_secs(seconds.cast_signed());
                format!("{time:#}")
            })),
            counted.read_transcripts_as_the_task.to_string(),
        ]);
        row
    }));
    wf::table(&rows)
}

fn in_words(weeks: &[Week]) -> String {
    if weeks.is_empty() {
        return String::from(
            "no sessions a person opened in this period: --since AGO looks further back",
        );
    }
    let mut messages = vec![
        [
            "WEEK FROM",
            "FIRST MESSAGES",
            "POINTED AT AN EARLIER SESSION",
        ]
        .map(String::from),
    ];
    messages.extend(weeks.iter().map(|week| {
        [
            week.from.to_string(),
            week.first_messages.typed.to_string(),
            week.first_messages
                .pointed_at_an_earlier_session
                .to_string(),
        ]
    }));
    format!(
        "Sessions with an edit, before the first one\n{}\n\nSessions without an edit, in their first 30 calls\n{}\n\nWhat the person typed first\n{}",
        table_of(weeks, |week| &week.before_the_first_edit),
        table_of(weeks, |week| &week.without_an_edit),
        wf::table(&messages)
    )
}

fn run(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let since = since(asked, hand)?;
    let sessions = Sessions::find(hand, &folders(asked))?;
    let picked_up = weeks_since(&sessions, since)?;
    let left_out = picked_up.sessions_not_understood;
    let formats = &picked_up.formats_not_understood;
    let mut words = in_words(&picked_up.weeks);
    if left_out > 0 {
        words.push_str(&format!(
            "\n\n{left_out} sessions are left out: wf does not understand the calls, edits or times that {} wrote. facts formats says more",
            versions_not_read(formats)
        ));
    }
    hand.show(
        &words,
        &json!({
            "weeks": picked_up.weeks,
            "left_out_as_not_understood": {
                "sessions": left_out,
                "versions": versions_by_name(formats),
            },
        }),
    )?;
    Ok(ExitCode::SUCCESS)
}

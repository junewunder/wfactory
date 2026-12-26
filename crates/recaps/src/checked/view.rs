use std::process::ExitCode;

use clap::{ArgMatches, Command};
use facts::{Sessions, StartedBy, View, folders, since_arg, transcripts_arg};
use jiff::Timestamp;
use wf::Hand;

use super::order::AfterTheLastEdit;
use super::report::{Counted, Report, Spread, Told};
use crate::recap::counted;

pub const CHECKS: View = View { declare, run };

const CANNOT_TELL: &str = "This cannot tell whether a check covers the part that was edited: any check the factory names counts for every file, and a part such as text may call for none.";
const NOT_KNOWN: &str = "unknown";
const NONE: &str = "-";

fn declare() -> Command {
    Command::new("checks")
        .about("Show how many edits sessions make before their first check and first failure, and which stop with their last edit unchecked")
        .arg(since_arg(
            "7d",
            "Only sessions with an event this recent, such as 12h or 30d",
        ))
        .arg(transcripts_arg())
        .after_help("Takes in each session that edited a file of the checkout, whoever started it. A check is one the factory names, asked for with run_check or run as its command in the shell. A job is none. Calls of subagents are left out, and so are the checks a lane runs after its session ended.\n\nAn edit is a call of an edit tool that worked, or a command seen to write or remove a file that ended with exit code 0, or of which only the check failed. What a formatter or another program writes by itself is not seen. A file outside the checkout and its worktrees is no edit, nor is what the check itself prints into a file. For a session of a worktree wf no longer knows, the checkout is the folder it started in.\n\nA session is unchecked when no check began after its last edit, whatever passed before. A check that began before that edit does not count, also when it ended later. When several began after it, the last one is shown. One whose end was not seen counts as still running, and one run through a pipe, or whose answer does not say how it ended, has an unknown result.\n\nEdits before a check are those made before it began. The first failure is the check that failed first.\n\nA session is unknown, and in no share, when its transcript is gone or in a folder that only an earlier command was given with --transcripts, when it is a session of Codex, when lines of it could not be read, when wf does not understand what its app wrote of its edits, its checks or its end, and when it may have written a file after its last check: a command wrote one it does not name, or failed, or a command or an edit has no answer. It is also unknown when all its edits are of that kind. A session that still works, or was cut off in the middle of a turn, has not stopped and is in no share either.\n\nThe parts are the top folder and the ending of each file edited. A part is unchecked in a session when no check began after the last edit of that part, so a session may be in several rows.\n\n--json has every session. Only the facts of each session are kept, as facts list keeps them, and nobody is stopped.")
}

fn share(count: usize, of: usize) -> String {
    match (count * 100 + of / 2).checked_div(of) {
        Some(percent) => format!("{percent}%"),
        None => String::from(NONE),
    }
}

fn starter(started_by: Option<StartedBy>) -> String {
    started_by.map_or_else(|| String::from(NOT_KNOWN), |by| by.to_string())
}

fn time(at: Option<Timestamp>) -> String {
    at.map_or_else(|| String::from(NOT_KNOWN), |at| format!("{at:.0}"))
}

fn after_the_last_edit(counted: &Counted) -> String {
    let rows = [
        ("a check passed", counted.passed),
        ("a check failed", counted.failed),
        ("a check ran, its result unknown", counted.result_unknown),
        ("a check was still running", counted.still_running),
        ("no check: unchecked", counted.unchecked),
    ];
    let mut table = vec![["AFTER THE LAST EDIT", "SESSIONS", "SHARE"].map(String::from)];
    table.extend(rows.map(|(what, count)| {
        [
            what.to_owned(),
            count.to_string(),
            share(count, counted.sessions),
        ]
    }));
    wf::table(&table)
}

fn spreads(report: &Report) -> String {
    let row = |what: &str, spread: Option<Spread>| {
        let figures = spread.map_or_else(
            || {
                [
                    String::from("0"),
                    NONE.into(),
                    NONE.into(),
                    NONE.into(),
                    NONE.into(),
                ]
            },
            |spread| {
                [
                    spread.sessions.to_string(),
                    spread.least.to_string(),
                    spread.median.to_string(),
                    spread.p90.to_string(),
                    spread.most.to_string(),
                ]
            },
        );
        std::iter::once(what.to_owned())
            .chain(figures)
            .collect::<Vec<_>>()
    };
    wf::table(&[
        ["EDITS BEFORE", "SESSIONS", "LEAST", "MEDIAN", "P90", "MOST"]
            .map(String::from)
            .to_vec(),
        row("the first check", report.edits_before_the_first_check),
        row("the first failure", report.edits_before_the_first_failure),
    ])
}

fn parts(report: &Report) -> String {
    let mut parts: Vec<(&String, &Counted)> = report.by_part.iter().collect();
    parts.sort_by_key(|(_, counted)| std::cmp::Reverse(counted.sessions));
    let mut table = vec![["PART EDITED", "SESSIONS", "UNCHECKED", "SHARE"].map(String::from)];
    table.extend(parts.into_iter().map(|(part, counted)| {
        [
            part.clone(),
            counted.sessions.to_string(),
            counted.unchecked.to_string(),
            share(counted.unchecked, counted.sessions),
        ]
    }));
    wf::table(&table)
}

fn by_name(sessions: &[&Told]) -> String {
    let or_none =
        |count: Option<usize>| count.map_or_else(|| String::from(NONE), |count| count.to_string());
    let mut table = vec![
        [
            "SESSION",
            "STARTED BY",
            "LAST EVENT",
            "EDITS",
            "BEFORE THE FIRST CHECK",
            "BEFORE THE FIRST FAILURE",
        ]
        .map(String::from),
    ];
    table.extend(sessions.iter().map(|told| {
        let order = &told.order;
        [
            told.session.clone(),
            starter(told.started_by),
            time(told.last_event),
            order.edits.to_string(),
            or_none(order.edits_before_the_first_check),
            or_none(order.first_failure.map(|failure| failure.edits_before)),
        ]
    }));
    wf::table(&table)
}

fn in_words(report: &Report) -> String {
    let of = &report.after_the_last_edit;
    let mut words = Vec::new();
    if of.sessions == 0 {
        words.push(String::from(
            "no session that edited is known to have stopped in this period: --since AGO looks further back",
        ));
    } else {
        words.push(format!(
            "{} edited and stopped: {} of them ({}) with the last edit unchecked, {} ({}) without any check.\n{CANNOT_TELL}",
            counted(of.sessions as u64, "session"),
            of.unchecked,
            share(of.unchecked, of.sessions),
            report.without_a_check,
            share(report.without_a_check, of.sessions),
        ));
        words.push(after_the_last_edit(of));
        words.push(spreads(report));
        words.push(parts(report));
        let unchecked: Vec<&Told> = report
            .stopped
            .iter()
            .filter(|told| told.order.after_the_last_edit == AfterTheLastEdit::Unchecked)
            .collect();
        if !unchecked.is_empty() {
            words.push(format!(
                "Stopped with the last edit unchecked\n{}",
                by_name(&unchecked)
            ));
        }
    }
    if !report.not_stopped.is_empty() {
        words.push(format!(
            "{} that edited not counted: still at work, or cut off in the middle of a turn",
            counted(report.not_stopped.len() as u64, "session")
        ));
    }
    if !report.unknown.is_empty() {
        let mut table = vec![["SESSION", "STARTED BY", "WHY"].map(String::from)];
        table.extend(report.unknown.iter().map(|unknown| {
            [
                unknown.session.clone(),
                starter(unknown.started_by),
                unknown.why.in_words().to_owned(),
            ]
        }));
        words.push(format!(
            "Unknown whether the last edit was checked, and not counted\n{}",
            wf::table(&table)
        ));
    }
    words.join("\n\n")
}

fn run(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let since = facts::since(asked, hand)?;
    let sessions = Sessions::find(hand, &folders(asked))?;
    let report = super::since(&sessions, since)?;
    let mut told = serde_json::to_value(&report)?;
    told["cannot_tell"] = CANNOT_TELL.into();
    hand.show(&in_words(&report), &told)?;
    Ok(ExitCode::SUCCESS)
}

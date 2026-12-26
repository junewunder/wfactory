use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use clap::{Arg, ArgMatches, Command, value_parser};
use wf::{Hand, json};

use super::{counted, folders, transcripts_arg};
use crate::export::{Exported, FEWEST_SESSIONS, Figures, Here, OWN, Public, exported};
use crate::kept::Keeping;
use crate::sessions::Sessions;
use crate::view::View;

const TO: &str = "to";
const NAMES_SHOWN: usize = 12;

pub const fn view<K: Keeping>() -> View {
    View {
        declare: command,
        run: run::<K>,
    }
}

fn command() -> Command {
    Command::new("export")
        .about("Write a file of figures about the sessions that can be shared, with nothing from a transcript in it")
        .arg(
            Arg::new(TO)
                .long(TO)
                .value_name("FILE")
                .required(true)
                .value_parser(value_parser!(PathBuf))
                .help("The file to write. One that exists is left alone and refused"),
        )
        .arg(transcripts_arg())
        .after_help("The file is built up from a list of figures, and what is not on the list is not in it. It has counts and spreads over the sessions of a week, for all sessions facts list knows, of any time. Its head describes each field and figure.\n\nA name is written only when it is in one of these lists: the checks, jobs, guards and tools compiled into this build of the factory; the script tools whose declaration file is tracked on the default branch, the checks and jobs in the wf.toml there if the factory reads one, and the guides and files tracked there, all as this checkout last fetched that branch; and the apps and models wf knows. Every other name is left out, and this command says how many. A script tool, check or job that is only in your working folder or on another branch is so left out, but a build made from a branch of your own has what that branch compiles in, so export with one from the default branch. A friction is written as its kind and a hash of what recurs.\n\nA row over fewer than 5 sessions is left out, and the file says how many were. A week is an ISO week in UTC, and no day or hour is written. The same facts give the same bytes.\n\nWhat the file says about you is printed before it is written. Nothing is sent anywhere.")
}

fn listed<K: Keeping>() -> Vec<Figures> {
    std::iter::once(OWN)
        .chain(K::FIGURES.iter().copied())
        .collect()
}

fn run<K: Keeping>(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let file = asked
        .get_one::<PathBuf>(TO)
        .context("facts export needs --to FILE")?;
    anyhow::ensure!(
        std::fs::symlink_metadata(file).is_err(),
        "{} exists: give --to a file that does not exist yet",
        file.display()
    );
    let public = Public::of::<K>(hand)?;
    let sessions = Sessions::find(hand, &folders(asked))?;
    let facts = sessions.since(None)?.sessions;
    let listed = listed::<K>();
    let here = Here {
        hand,
        sessions: &sessions,
        facts: &facts,
    };
    let exported = exported(&public, &listed, &facts, |seen| {
        listed
            .iter()
            .try_for_each(|figures| (figures.read)(&here, seen))
    })?;
    hand.show(
        &in_words(&exported, file),
        &json!({"file": file, "exported": exported}),
    )?;
    std::fs::File::create_new(file)
        .and_then(|mut created| created.write_all(exported.text.as_bytes()))
        .with_context(|| {
            format!(
                "cannot write the figures to {}: give --to a file that does not exist yet, in a folder that does",
                file.display()
            )
        })?;
    Ok(ExitCode::SUCCESS)
}

fn rows_in_words(rows: usize) -> String {
    match rows {
        1 => String::from("1 row"),
        rows => format!("{rows} rows"),
    }
}

fn in_words(exported: &Exported, file: &Path) -> String {
    let mut lines = Vec::new();
    match (&exported.first_week, &exported.last_week) {
        (Some(first), Some(last)) => {
            lines.push(format!(
                "The file tells whoever reads it this about you, for each week from {first} to {last}:"
            ));
        }
        _ => lines.push(format!(
            "The file tells nothing about you: no figure is over {FEWEST_SESSIONS} sessions or more in one week."
        )),
    }
    for told in &exported.says {
        let mut line = format!("- {} ({})", told.about_the_person, rows_in_words(told.rows));
        if !told.of.is_empty() {
            let shown: Vec<&str> = told
                .of
                .iter()
                .take(NAMES_SHOWN)
                .map(String::as_str)
                .collect();
            line.push_str(&format!(": {}", shown.join(", ")));
            let more = told.of.len() - shown.len();
            if more > 0 {
                line.push_str(&format!(" and {more} more, which --json lists"));
            }
        }
        lines.push(line);
    }
    lines.push(String::from(
        "It has no day or hour, no session's id, and no words from a prompt, an answer, a command or its output. Whoever knows about how many sessions you have can still learn from which weeks have few or none, and taking one count from another can tell of a smaller group.",
    ));
    if exported.rows_left_out_for_fewer_sessions > 0 {
        lines.push(format!(
            "Left out, and counted in the file: {} over fewer than {FEWEST_SESSIONS} sessions",
            rows_in_words(exported.rows_left_out_for_fewer_sessions)
        ));
    }
    if !exported.names_left_out.is_empty() {
        let names: Vec<String> = exported
            .names_left_out
            .iter()
            .map(|(figure, count)| format!("{count} for {figure}"))
            .collect();
        lines.push(format!(
            "Left out, and not told in the file: names that are on no list of what may leave: {}",
            names.join(", ")
        ));
    }
    if exported.sessions_without_a_time > 0 {
        lines.push(format!(
            "Left out, and not told in the file: {} with no known time",
            counted(exported.sessions_without_a_time)
        ));
    }
    for lacking in &exported.lacking {
        lines.push(format!("Not in the file: {lacking}"));
    }
    lines.push(format!(
        "Writing it to {}. Nothing is sent: read the file before you share it",
        file.display()
    ));
    lines.join("\n")
}

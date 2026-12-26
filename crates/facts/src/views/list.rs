use std::process::ExitCode;

use clap::{ArgMatches, Command};
use serde_json::Value;
use wf::{Hand, json};

use super::{folders, since, since_arg, transcripts_arg};
use crate::facts::Facts;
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
    Command::new("list")
        .about("List sessions with the facts of each, the newest first")
        .arg(since_arg(
            "7d",
            "Only sessions with an event this recent, such as 12h or 30d",
        ))
        .arg(transcripts_arg())
        .after_help("The sessions are those of Claude Code and of Codex in this checkout and its worktrees, and those of lanes. facts show ID says what each fact counts and shows the rest of them. --json has all of them but the fingerprint of each piece of the harness.")
}

fn without_each_piece(listed: &[Facts]) -> anyhow::Result<Vec<Value>> {
    listed
        .iter()
        .map(|facts| {
            let mut facts = serde_json::to_value(facts)?;
            if let Some(harness) = facts["harness"].as_object_mut() {
                harness.remove("pieces");
            }
            Ok(facts)
        })
        .collect()
}

fn run<K: Keeping>(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let since = since(asked, hand)?;
    let sessions = Sessions::find(hand, &folders(asked))?.with_harness::<K>(hand)?;
    let listed = sessions.since(Some(since))?;
    let without_an_id = sessions.lane_sessions_without_an_id();
    let mut words = if listed.is_empty() {
        String::from("no sessions in this period: --since AGO looks further back")
    } else {
        let mut rows = vec![Facts::COLUMNS.map(String::from)];
        rows.extend(listed.iter().map(Facts::row));
        wf::table(&rows)
    };
    if without_an_id > 0 {
        words.push_str(&format!(
            "\n{without_an_id} sessions of lanes, of any time, are left out: the log has no id for them"
        ));
    }
    let left_out = sessions.left_out_on_request();
    if left_out > 0 {
        words.push_str(&format!(
            "\n{left_out} sessions, of any time, are left out: they were forgotten on request"
        ));
    }
    hand.show(
        &words,
        &json!({
            "sessions": without_each_piece(&listed)?,
            "lane_sessions_without_an_id": without_an_id,
            "left_out_on_request": left_out,
        }),
    )?;
    Ok(ExitCode::SUCCESS)
}

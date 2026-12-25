use std::process::ExitCode;

use anyhow::Context;
use clap::{Arg, ArgMatches, Command};
use jiff::SignedDuration;
use wf::{Hand, json};

use super::{folders, transcripts_arg};
use crate::facts::Facts;
use crate::sessions::Sessions;
use crate::view::View;

pub const VIEW: View = View {
    declare: command,
    run,
};

const SINCE: &str = "since";

fn command() -> Command {
    Command::new("list")
        .about("List sessions with the facts of each, the newest first")
        .arg(
            Arg::new(SINCE)
                .long(SINCE)
                .value_name("AGO")
                .default_value("7d")
                .value_parser(wf::parse_report_window)
                .help("Only sessions with an event this recent, such as 12h or 30d"),
        )
        .arg(transcripts_arg())
        .after_help("facts show ID says what each fact counts and shows the rest of them.")
}

fn run(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let since = asked
        .get_one::<SignedDuration>(SINCE)
        .map(|ago| {
            hand.now()
                .checked_sub(*ago)
                .with_context(|| format!("--since {ago} reaches before any time wf can name"))
        })
        .transpose()?;
    let sessions = Sessions::find(hand, &folders(asked))?;
    let listed = sessions.since(since)?;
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
            "sessions": listed,
            "lane_sessions_without_an_id": without_an_id,
            "left_out_on_request": left_out,
        }),
    )?;
    Ok(ExitCode::SUCCESS)
}

use std::process::ExitCode;

use clap::{ArgMatches, Command};
use serde_json::Value;
use wf::{Hand, json};

use super::{counted, derived_another_way, folders, since, since_arg, transcripts_arg};
use crate::facts::{Facts, Source};
use crate::formats::{Fact, Format, versions_not_read};
use crate::kept::Keeping;
use crate::sessions::{Listed, Sessions};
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
        .after_help("The sessions are those of Claude Code and of Codex in this checkout and its worktrees, and those of lanes. facts show ID says what each fact counts and shows the rest of them. --json has all of them but the fingerprint of each piece of the harness.\n\nThe facts are kept, so only transcripts that are new or changed are opened, and of one that grew only what was added is read, but a Codex history that changed is read whole. A session whose transcript the app deleted keeps the facts of the last time it was read, and READ FROM says so. One never read before it was deleted has none. A session once read from a folder given with --transcripts stays listed without it.")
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

fn is_missed_in_the_list(format: &Format) -> bool {
    format.unknown.iter().any(|fact| *fact != Fact::Tokens)
}

fn run<K: Keeping>(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let since = since(asked, hand)?;
    let sessions = Sessions::find(hand, &folders(asked))?.with_harness::<K>(hand)?;
    let Listed {
        sessions: listed,
        transcripts,
        derived_another_way: another_way,
    } = sessions.since(Some(since))?;
    let without_an_id = sessions.lane_sessions_without_an_id();
    let mut words = if listed.is_empty() {
        String::from("no sessions in this period: --since AGO looks further back")
    } else {
        let mut rows = vec![Facts::COLUMNS.iter().map(ToString::to_string).collect()];
        rows.extend(listed.iter().map(Facts::row));
        wf::table(&rows)
    };
    words.push_str(&format!(
        "\nopened {} of {} transcripts written in this period: only those that are new or changed since their facts were kept",
        transcripts.read, transcripts.known
    ));
    let deleted = listed
        .iter()
        .filter(|facts| facts.read_from == Source::DeletedTranscript)
        .count();
    if deleted > 0 {
        words.push_str(&format!(
            "\n{} with a transcript that was deleted: the facts kept from it can no longer be checked",
            counted(deleted)
        ));
    }
    words.extend(derived_another_way(another_way));
    if without_an_id > 0 {
        words.push_str(&format!(
            "\n{without_an_id} sessions of lanes, of any time, are left out: the log has no id for them"
        ));
    }
    let in_part: Vec<&Facts> = listed
        .iter()
        .filter(|facts| facts.formats().iter().any(is_missed_in_the_list))
        .collect();
    if !in_part.is_empty() {
        let formats = in_part.iter().flat_map(|facts| facts.formats());
        words.push_str(&format!(
            "\n{} sessions have facts that are unknown, as wf does not understand all that {} wrote: facts formats says what",
            in_part.len(),
            versions_not_read(formats.filter(|format| is_missed_in_the_list(format)))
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
            "transcripts": transcripts,
            "derived_another_way": another_way,
            "lane_sessions_without_an_id": without_an_id,
            "left_out_on_request": left_out,
        }),
    )?;
    Ok(ExitCode::SUCCESS)
}

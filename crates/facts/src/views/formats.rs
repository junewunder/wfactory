use std::collections::BTreeMap;
use std::process::ExitCode;

use clap::{ArgMatches, Command};
use wf::{Hand, json};

use super::{folders, since, since_arg, transcripts_arg};
use crate::facts::{Facts, Source};
use crate::formats::{Fact, Format};
use crate::sessions::Sessions;
use crate::view::View;

pub const fn view() -> View {
    View {
        declare: command,
        run,
    }
}

fn command() -> Command {
    Command::new("formats")
        .about("List each version of an agent app with what wf did not understand of its transcripts, and which facts are unknown for it")
        .arg(since_arg("30d", "Only sessions with an event this recent, such as 12h or 90d"))
        .arg(transcripts_arg())
        .after_help("An app may change its transcripts in any version. What wf does not understand is listed with the number of lines or blocks: a kind of line or block it has not met, a line of a known kind without a field it needs, and a line that is cut short, too long or no JSON. For a field, \"no assistant.timestamp\" is a line of the kind assistant without its timestamp, and known-shape stands for a field that holds another type than it did. \"no assistant.tool_use\" is a reply that stopped for a call without one, \"no user.tool_result\" a call in a session that went on with no result, and \"no user.tool_result.tool_use\" a result whose call was not read. Kinds known to hold no fact are not listed.\n\nA new kind beside lines that are understood makes no fact unknown. A fact is unknown when the lines it is read from are missing or lack a field: calls are unknown, not zero, when a reply stopped for a call or a result came back and no such call can be read. Edits and checks are unknown when a Bash call has no command. Each unknown fact has its cause listed beside it. The number behind a fact is that of sessions. Tokens are not shown by facts list or facts show, only here when they cannot be read.\n\nA session that ran on two versions is counted under both. Transcripts that subagents have of their own are not read here. The histories of Codex are not judged: what is unfamiliar in one is unknown, and facts show counts its items of a kind wf does not know. Names are cut to 40 characters, any but letters, digits, dots, dashes and underscores in them are shown as ?, and no other value of a line is printed.")
}

#[derive(Default)]
struct OfVersion {
    sessions: usize,
    not_understood: Format,
    unknown: BTreeMap<Fact, usize>,
}

fn by_version(listed: Vec<Facts>) -> BTreeMap<(String, Option<String>), OfVersion> {
    let mut versions: BTreeMap<(String, Option<String>), OfVersion> = BTreeMap::new();
    for facts in listed {
        for format in facts.formats.into_iter().flatten() {
            let of = versions
                .entry((facts.app.clone(), format.version.clone()))
                .or_default();
            of.sessions += 1;
            for fact in &format.unknown {
                *of.unknown.entry(*fact).or_default() += 1;
            }
            of.not_understood.add(format);
        }
    }
    versions
}

fn unknown_in_words(unknown: &BTreeMap<Fact, usize>) -> String {
    if unknown.is_empty() {
        return String::from("none");
    }
    unknown
        .iter()
        .map(|(fact, sessions)| format!("{fact} ({sessions})"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn run(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let since = since(asked, hand)?;
    let listed = Sessions::find(hand, &folders(asked))?
        .since(Some(since))?
        .sessions;
    let without_a_transcript = listed
        .iter()
        .filter(|facts| facts.read_from == Source::Log)
        .count();
    let versions = by_version(listed);
    let mut words = if versions.is_empty() {
        String::from("no transcripts of Claude Code in this period: --since AGO looks further back")
    } else {
        let mut rows = vec![
            [
                "APP",
                "VERSION",
                "SESSIONS",
                "UNKNOWN FACTS",
                "NOT UNDERSTOOD",
            ]
            .map(String::from),
        ];
        rows.extend(versions.iter().map(|((app, version), of)| {
            [
                app.clone(),
                version.clone().unwrap_or_else(|| String::from("unknown")),
                of.sessions.to_string(),
                unknown_in_words(&of.unknown),
                of.not_understood.in_words(),
            ]
        }));
        wf::table(&rows)
    };
    if without_a_transcript > 0 {
        words.push_str(&format!(
            "\n{without_a_transcript} sessions are left out: the log has them, but no transcript was found"
        ));
    }
    let formats: Vec<_> = versions
        .iter()
        .map(|((app, version), of)| {
            json!({
                "app": app,
                "version": version,
                "sessions": of.sessions,
                "new_kinds_of_line": of.not_understood.new_kinds_of_line,
                "new_kinds_of_block": of.not_understood.new_kinds_of_block,
                "lines_without_a_field": of.not_understood.lines_without_a_field,
                "unreadable_lines": of.not_understood.unreadable_lines,
                "unknown": of.unknown,
            })
        })
        .collect();
    hand.show(
        &words,
        &json!({
            "formats": formats,
            "sessions_without_a_transcript": without_a_transcript,
        }),
    )?;
    Ok(ExitCode::SUCCESS)
}

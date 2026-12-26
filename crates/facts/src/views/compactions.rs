use std::process::ExitCode;

use clap::{ArgMatches, Command};
use wf::{Hand, json};

use super::{LIMIT, and_more, counted, folders, limit_arg, since, since_arg, transcripts_arg};
use crate::compactions::{Compacted, Compactions, Size, Total};
use crate::sessions::Sessions;
use crate::view::View;

const UNKNOWN: &str = "unknown";

pub const fn view() -> View {
    View {
        declare: command,
        run,
    }
}

fn command() -> Command {
    Command::new("compactions")
        .about("Show which sessions had their conversation compacted, what they read and checked again since, and what had filled it")
        .arg(since_arg(
            "30d",
            "Only sessions with an event this recent, such as 12h or 90d. Each is counted whole, from its first event",
        ))
        .arg(limit_arg("How many sessions, files and tools to print. --json always has them all"))
        .arg(transcripts_arg())
        .after_help("When a conversation gets too long, the agent app replaces it with a summary: it is compacted. This counts every session, whoever started it. One that was not compacted counts only in the number of sessions.\n\nEach read after a compaction counts as read again if the session had read the same file before its latest compaction, and neither it nor a subagent of it wrote the file in between. Another part of the same file counts too. A read is a call of the Read tool, or a command that shows a file it names, such as cat, head or sed -n. A file one command shows twice is one read, and a search is none. What a subagent read is not counted.\n\nA check is one the factory names, asked for with its tool or run as its command in the shell. It counts as run again if the same one ran in the same folder before the latest compaction, and since then neither the session nor a subagent wrote a file of the checkout or ran a git command that changes files, such as merge.\n\nA change is not seen when a person or another program made it, or when a command does not name the file it writes, such as a formatter. What is read or checked after such a change counts as again.\n\nThe tokens are those the app wrote down before and after each compaction, added up. Where it wrote only one of the two, the other is unknown. Codex writes none. The bytes are the text of what tools answered from the start or the previous compaction up to a compaction, without images. A compaction copied into a fork of a session counts only for the session it happened in.\n\nFiles are named relative to their checkout or worktree, and those elsewhere are counted together without a name. Reads the transcripts anew each time and keeps nothing.")
}

fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut shown = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            shown.push(',');
        }
        shown.push(digit);
    }
    shown
}

fn times(count: u64) -> String {
    match count {
        1 => String::from("once"),
        count => format!("{} times", grouped(count)),
    }
}

fn tokens_of(session: &Compacted) -> [String; 2] {
    let sides: [fn(&Size) -> Option<u64>; 2] =
        [|size| size.tokens_before, |size| size.tokens_after];
    sides.map(|side| {
        let known: Option<u64> = session.compactions.iter().map(side).sum();
        known.map_or_else(|| UNKNOWN.to_owned(), grouped)
    })
}

fn sessions(compacted: &[Compacted], limit: usize) -> String {
    let mut rows = vec![
        [
            "SESSION",
            "COMPACTED",
            "TOKENS BEFORE",
            "TOKENS AFTER",
            "READS SINCE",
            "READ AGAIN",
            "CHECKS SINCE",
            "RUN AGAIN",
        ]
        .map(String::from),
    ];
    rows.extend(compacted.iter().take(limit).map(|session| {
        let [before, after] = tokens_of(session);
        [
            session.session.clone(),
            times(session.compactions.len() as u64),
            before,
            after,
            session.reads_since.to_string(),
            session.reads_again.to_string(),
            session.checks_since.to_string(),
            session.checks_again.to_string(),
        ]
    }));
    format!("{}{}", wf::table(&rows), and_more(compacted.len(), limit))
}

fn files(all: &Total, limit: usize) -> String {
    let mut rows = vec![["SESSIONS", "READS", "FILE"].map(String::from)];
    rows.extend(all.files.iter().take(limit).map(|read| {
        [
            read.sessions.to_string(),
            read.reads.to_string(),
            read.file.clone(),
        ]
    }));
    format!(
        "Files read again, those of the most sessions first\n{}{}",
        wf::table(&rows),
        and_more(all.files.len(), limit)
    )
}

fn answers(all: &Total, limit: usize) -> String {
    let mut rows = vec![["BYTES", "ANSWERS", "TOOL"].map(String::from)];
    rows.extend(all.answers_before.iter().take(limit).map(|of_one| {
        [
            grouped(of_one.bytes),
            grouped(of_one.answers),
            of_one.tool.clone(),
        ]
    }));
    format!(
        "Tool answers that filled the conversations before they were compacted\n{}{}",
        wf::table(&rows),
        and_more(all.answers_before.len(), limit)
    )
}

fn tokens_on_one_side(tokens: u64, unknown: u64, all: u64) -> String {
    match all - unknown {
        0 => UNKNOWN.to_owned(),
        known => format!(
            "{}, known for {} of {} compactions",
            grouped(tokens),
            grouped(known),
            grouped(all)
        ),
    }
}

fn tokens(found: &Compactions) -> String {
    let all = &found.all;
    let mut sizes = found.sessions.iter().flat_map(|one| &one.compactions);
    if sizes.any(Size::is_known_on_one_side_only) {
        let before = tokens_on_one_side(
            all.tokens_before,
            all.compactions_of_unknown_size_before,
            all.compactions,
        );
        let after = tokens_on_one_side(
            all.tokens_after,
            all.compactions_of_unknown_size_after,
            all.compactions,
        );
        return format!(
            "\nTokens before: {before}\nTokens after: {after}\nThese two do not cover the same compactions"
        );
    }
    let unknown = all.compactions_of_unknown_size_before;
    let mut words = String::new();
    if all.compactions > unknown {
        words.push_str(&format!(
            "\nTokens in the conversations: {} before, {} after",
            grouped(all.tokens_before),
            grouped(all.tokens_after)
        ));
    }
    if unknown > 0 {
        words.push_str(&format!(
            "\nThe tokens of {} of {} compactions are unknown",
            grouped(unknown),
            grouped(all.compactions)
        ));
    }
    words
}

fn total(found: &Compactions) -> String {
    let all = &found.all;
    let mut words = tokens(found);
    words.push_str(&format!(
        "\nReads since: {}, of which {} of a file read before\nChecks since: {}, of which {} again on unchanged files",
        grouped(all.reads_since),
        grouped(all.reads_again),
        grouped(all.checks_since),
        grouped(all.checks_again)
    ));
    words
}

fn in_words(found: &Compactions, since: &str, limit: usize) -> anyhow::Result<String> {
    let all = &found.all;
    if all.sessions == 0 {
        return Ok(format!(
            "no session has an event since {since}: --since AGO looks further back"
        ));
    }
    let seen = counted(usize::try_from(all.sessions)?);
    let mut words = match all.compacted {
        0 => format!("{seen} with an event since {since}, none of them compacted"),
        compacted => format!(
            "{seen} with an event since {since}, {} of them compacted, {} in all{}",
            grouped(compacted),
            times(all.compactions),
            total(found)
        ),
    };
    if all.broken_lines > 0 {
        words.push_str(&format!(
            "\nLines that could not be read: {}",
            grouped(all.broken_lines)
        ));
    }
    if all.compacted > 0 {
        words.push_str(&format!("\n\n{}", sessions(&found.sessions, limit)));
    }
    if !all.files.is_empty() {
        words.push_str(&format!("\n\n{}", files(all, limit)));
    }
    if !all.answers_before.is_empty() {
        words.push_str(&format!("\n\n{}", answers(all, limit)));
    }
    Ok(words)
}

fn run(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let since = since(asked, hand)?;
    let limit = usize::try_from(asked.get_one::<u32>(LIMIT).copied().unwrap_or_default())?;
    let found = Sessions::find(hand, &folders(asked))?.compactions_since(since)?;
    let words = in_words(&found, &format!("{since:.0}"), limit)?;
    hand.show(&words, &json!(found))?;
    Ok(ExitCode::SUCCESS)
}

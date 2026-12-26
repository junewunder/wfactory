use std::process::ExitCode;

use anyhow::Context;
use clap::{ArgMatches, Command};
use wf::Hand;

use super::{
    LIMIT, and_more, counted, folders, grouped, limit_arg, since, since_arg, transcripts_arg,
};
use crate::sessions::Sessions;
use crate::start::{Moved, Owner, Places, Started, Starts, about_tokens};
use crate::view::View;

const NOTHING_BEFORE: &str = "-";

pub const fn view() -> View {
    View {
        declare: command,
        run,
    }
}

fn command() -> Command {
    Command::new("start")
        .about("Show what sessions load before any work, by who controls it, and which part this repository adds")
        .arg(since_arg(
            "7d",
            "Only sessions that started this recently, such as 12h or 30d. They are compared with those of the same length of time before",
        ))
        .arg(limit_arg("How many of this repository's pieces to print. --json always has them all"))
        .arg(transcripts_arg())
        .after_help("The total is what the app counted for the first request the model answered: every token sent, from a cache or not. The parts are what the transcript recorded up to that answer, so a file or a tool that was loaded later is not in them. A session counts once, when it started: one that was resumed is no new start, and one that goes on from another, such as a fork, is left out. Sessions a lane started are not here.\n\nParts are in bytes. Their tokens are an estimate, one for each 2.8 bytes, which is close to the most seen where every part was recorded. What the total has beyond that is shown as not explained. The rows are averages, so that they add up. The median above them is of whole sessions.\n\nA skill or agent is this repository's if its file is in .claude here, or ever was in a commit, and a skill is the person's if it is in their own folder now, also when both have it. A skill found in neither is the app's. Plugins and servers are the person's unless this repository's .claude/settings.json or .mcp.json names them. An instruction file is this repository's when it lies in it and is not a local one, which is the person's own.\n\nSubagents are counted apart, each by its own first request. Codex sessions are not read: their histories do not record these parts. The app deletes old transcripts, so the period before may have lost some of its sessions.\n\nOnly sizes and names are shown, no text.")
}

fn percent(tokens: u64, of: u64) -> String {
    match tokens.saturating_mul(100).checked_div(of) {
        None => String::from(NOTHING_BEFORE),
        Some(0) if tokens > 0 => String::from("<1%"),
        Some(share) => format!("{share}%"),
    }
}

fn movement(moved: &Moved) -> String {
    let (now, before) = (&moved.now, &moved.before);
    let Some((tokens, then)) = now.median_tokens.zip(before.median_tokens) else {
        return String::from("nothing in the period before to compare it with");
    };
    let than = format!(
        "the {} of the {} in the period before",
        grouped(then),
        grouped(before.sessions - before.sessions_without_a_total)
    );
    match tokens.cmp(&then) {
        std::cmp::Ordering::Equal => format!("the same as {than}"),
        std::cmp::Ordering::Greater => format!("{} more than {than}", grouped(tokens - then)),
        std::cmp::Ordering::Less => format!("{} fewer than {than}", grouped(then - tokens)),
    }
}

struct Row {
    what: String,
    bytes: Option<u64>,
    tokens: u64,
    before: u64,
}

fn rows(moved: &Moved) -> Vec<Row> {
    let (now, before) = (&moved.now, &moved.before);
    let mut rows = Vec::new();
    for share in &now.shares {
        rows.push(Row {
            what: share.owner.in_words().to_owned(),
            bytes: Some(share.average_bytes),
            tokens: share.about_tokens,
            before: before.share_of(share.owner),
        });
        let before = before.shares.iter().find(|then| then.owner == share.owner);
        rows.extend(share.parts.iter().map(|size| {
            let then = before
                .and_then(|then| then.parts.iter().find(|then| then.part == size.part))
                .map_or(0, |then| then.average_bytes);
            Row {
                what: format!("  {}", size.part.in_words()),
                bytes: Some(size.average_bytes),
                tokens: about_tokens(size.average_bytes),
                before: about_tokens(then),
            }
        }));
    }
    rows.push(Row {
        what: String::from("the first message"),
        bytes: Some(now.first_message_average_bytes),
        tokens: about_tokens(now.first_message_average_bytes),
        before: about_tokens(before.first_message_average_bytes),
    });
    rows.push(Row {
        what: String::from("not explained"),
        bytes: None,
        tokens: now.not_explained_average_tokens,
        before: before.not_explained_average_tokens,
    });
    rows.push(Row {
        what: String::from("total"),
        bytes: None,
        tokens: now.average_tokens.unwrap_or_default(),
        before: before.average_tokens.unwrap_or_default(),
    });
    rows
}

fn table(moved: &Moved) -> String {
    let total = moved.now.average_tokens.unwrap_or_default();
    let mut shown = vec![
        [
            "ON AVERAGE",
            "BYTES",
            "ABOUT TOKENS",
            "SHARE",
            "TOKENS BEFORE",
        ]
        .map(String::from),
    ];
    shown.extend(rows(moved).into_iter().map(|row| {
        [
            row.what,
            row.bytes
                .map_or_else(|| String::from(NOTHING_BEFORE), grouped),
            grouped(row.tokens),
            percent(row.tokens, total),
            match moved.before.average_tokens {
                Some(_) => grouped(row.before),
                None => String::from(NOTHING_BEFORE),
            },
        ]
    }));
    wf::table(&shown)
}

fn pieces(now: &Started, limit: usize) -> String {
    let named = &now.pieces_of_the_repository;
    if named.is_empty() {
        return String::from("No piece of this repository was loaded");
    }
    let mut shown = vec![["BYTES", "SESSIONS", "PART", "NAME"].map(String::from)];
    shown.extend(named.iter().take(limit).map(|piece| {
        [
            grouped(piece.average_bytes_where_loaded),
            grouped(piece.sessions),
            piece.part.in_words().to_owned(),
            piece.name.clone(),
        ]
    }));
    format!(
        "This repository's pieces, the ones that add the most first\n{}{}",
        wf::table(&shown),
        and_more(named.len(), limit)
    )
}

fn subagents(moved: &Moved) -> String {
    let now = &moved.now;
    let Some(median) = now.median_tokens else {
        return match now.sessions {
            0 => String::from("subagents: none started"),
            started => format!(
                "subagents: {} started, none with a total for its first request",
                grouped(started)
            ),
        };
    };
    format!(
        "subagents: {} started, each with a first request of its own, a median of {} tokens, {}. About {} of them are this repository's, on average",
        grouped(now.sessions),
        grouped(median),
        movement(moved),
        grouped(now.share_of(Owner::Repository)),
    )
}

fn in_words(starts: &Starts, limit: usize) -> String {
    let now = &starts.sessions.now;
    let mut words = match now.median_tokens.zip(now.average_tokens) {
        Some((median, average)) => {
            let repository = now.share_of(Owner::Repository);
            format!(
                "this repository adds about {} tokens to the start of a session, {} of the average first request\n{} started since {:.0}, with a median first request of {} tokens, {}\n\n{}\n\n{}",
                grouped(repository),
                percent(repository, average),
                counted(usize::try_from(now.sessions).unwrap_or(usize::MAX)),
                starts.since,
                grouped(median),
                movement(&starts.sessions),
                table(&starts.sessions),
                pieces(now, limit)
            )
        }
        None => format!(
            "no session someone opened started since {:.0} with a known first request: --since AGO looks further back",
            starts.since
        ),
    };
    words.push_str(&format!("\n\n{}", subagents(&starts.subagents)));
    for (count, why) in [
        (
            now.sessions_without_a_total,
            "the app recorded no total for the first request",
        ),
        (
            starts.go_on_from_another_session,
            "they go on from another session, so they are no fresh start",
        ),
        (
            starts.codex_sessions_not_read as u64,
            "they are Codex's, whose histories do not record these parts",
        ),
        (
            starts.left_out_on_request as u64,
            "of any time, they were forgotten on request",
        ),
    ] {
        if count > 0 {
            words.push_str(&format!("\nsessions left out: {count}, {why}"));
        }
    }
    words
}

fn run(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let since = since(asked, hand)?;
    let before = since
        .checked_sub(hand.now().duration_since(since))
        .context("--since reaches so far back that no period of that length lies before it: give a shorter one")?;
    let sessions = Sessions::find(hand, &folders(asked))?;
    let of_the_person =
        lane::default_projects_dir().and_then(|projects| Some(projects.parent()?.to_path_buf()));
    let places = Places::of(hand.root()?, sessions.work_trees(), of_the_person)?;
    let starts = Starts::of(&sessions, &places, [before, since])?;
    let limit = usize::try_from(asked.get_one::<u32>(LIMIT).copied().unwrap_or_default())?;
    hand.show(&in_words(&starts, limit), &serde_json::to_value(&starts)?)?;
    Ok(ExitCode::SUCCESS)
}

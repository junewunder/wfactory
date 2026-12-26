mod changes;
mod compactions;
mod export;
mod find;
mod forget;
mod formats;
mod guards;
mod harness;
mod kept;
mod list;
mod picked_up;
mod rework;
mod show;
mod start;
mod time;
mod week;

use std::path::PathBuf;

use anyhow::Context;
use clap::{Arg, ArgAction, ArgMatches, value_parser};
use jiff::{SignedDuration, Timestamp};
use wf::Hand;

use crate::kept::Keeping;
use crate::sessions::Sessions;
use crate::view::View;

pub use self::forget::forget_the_old;

pub const fn views<K: Keeping>() -> [View; 16] {
    [
        list::view::<K>(),
        show::view::<K>(),
        week::view::<K>(),
        time::view(),
        start::view(),
        compactions::view(),
        find::view(),
        harness::view::<K>(),
        formats::view(),
        picked_up::view(),
        guards::view(),
        rework::view(),
        changes::view(),
        kept::view::<K>(),
        forget::view::<K>(),
        export::view::<K>(),
    ]
}

const SINCE: &str = "since";

pub fn since_arg(by_default: &'static str, help: &'static str) -> Arg {
    Arg::new(SINCE)
        .long(SINCE)
        .value_name("AGO")
        .default_value(by_default)
        .value_parser(wf::parse_report_window)
        .help(help)
}

pub fn since(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<Timestamp> {
    let ago = asked
        .get_one::<SignedDuration>(SINCE)
        .context("this view looks back over a period: give it as --since AGO")?;
    hand.now()
        .checked_sub(*ago)
        .with_context(|| format!("--since {ago} reaches before any time wf can name"))
}

fn refuse_the_forgotten(sessions: &Sessions, session: &str) -> anyhow::Result<()> {
    if let Some(since) = sessions.forgotten_since(session) {
        anyhow::bail!(
            "session {session} was forgotten on request at {since:.0}, so no facts of it are shown"
        );
    }
    Ok(())
}

pub fn grouped(number: u64) -> String {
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

const LIMIT: &str = "limit";

pub fn limit_arg(help: &'static str) -> Arg {
    Arg::new(LIMIT)
        .long(LIMIT)
        .value_name("COUNT")
        .default_value("20")
        .value_parser(value_parser!(u32).range(1..))
        .help(help)
}

pub fn limit(asked: &ArgMatches) -> anyhow::Result<usize> {
    let limit = asked.get_one::<u32>(LIMIT).copied().unwrap_or_default();
    Ok(usize::try_from(limit)?)
}

pub fn and_more(all: usize, limit: usize) -> String {
    match all.saturating_sub(limit) {
        0 => String::new(),
        more => format!("\nand {more} more: --limit {all} prints them"),
    }
}

const TRANSCRIPTS: &str = "transcripts";

pub fn transcripts_arg() -> Arg {
    Arg::new(TRANSCRIPTS)
        .long(TRANSCRIPTS)
        .value_name("DIR")
        .action(ArgAction::Append)
        .value_parser(value_parser!(PathBuf))
        .help("Also read the .jsonl transcripts in this folder and every folder below it, such as those of a removed worktree under ~/.claude/projects, or Codex histories. Give it again for more folders")
}

fn derived_another_way(sessions: usize) -> Option<String> {
    (sessions > 0).then(|| {
        format!(
            "\n{} with facts derived another way than the rest, by another version of wf or when the factory named other checks: the transcript was deleted since, so they cannot be derived again and may not compare",
            counted(sessions)
        )
    })
}

fn day(at: Timestamp) -> String {
    at.strftime("%Y-%m-%d").to_string()
}

fn how_many_changes(count: usize) -> String {
    match count {
        1 => String::from("1 change"),
        count => format!("{count} changes"),
    }
}

fn counted(sessions: usize) -> String {
    match sessions {
        1 => String::from("1 session"),
        sessions => format!("{sessions} sessions"),
    }
}

fn size_in_words(bytes: u64) -> String {
    const KIB: u64 = 1 << 10;
    const MIB: u64 = 1 << 20;
    if bytes < MIB {
        format!("{} KiB", bytes.div_ceil(KIB))
    } else {
        format!("{}.{} MiB", bytes / MIB, bytes % MIB * 10 / MIB)
    }
}

fn where_the_apps_keep_theirs() -> String {
    let claudes = lane::default_projects_dir().map_or_else(
        || String::from("its projects folder"),
        |projects| projects.display().to_string(),
    );
    let codexs = lane::Codex::new("").sessions.map_or_else(
        || String::from("its sessions folder"),
        |sessions| sessions.display().to_string(),
    );
    format!(
        "Claude Code keeps its own transcripts in {claudes}, Codex its histories in {codexs}, and T3 Code its threads in {} under its home. wf deletes none of those",
        lane::T3_STORE
    )
}

pub fn folders(asked: &ArgMatches) -> Vec<PathBuf> {
    asked
        .get_many::<PathBuf>(TRANSCRIPTS)
        .unwrap_or_default()
        .cloned()
        .collect()
}

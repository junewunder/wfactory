use std::process::ExitCode;

use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use globset::{Glob, GlobBuilder, GlobSetBuilder};
use jiff::{SignedDuration, Timestamp};
use wf::Hand;

use super::{since, since_arg};
use crate::harness::short;
use crate::rework::{Asked, Counted, Judged, Rework, rework};
use crate::view::View;

const WITHIN: &str = "within";
const LEAVE_OUT: &str = "leave-out";
const LIMIT: &str = "limit";
const REWRITING_CHANGES_SHOWN: usize = 3;
const HOURS_IN_A_DAY: i64 = 24;

pub const fn view() -> View {
    View {
        declare: command,
        run,
    }
}

fn glob(written: &str) -> Result<Glob, String> {
    GlobBuilder::new(written)
        .literal_separator(true)
        .build()
        .map_err(|error| format!("write a glob such as Cargo.lock or generated/**: {error}"))
}

fn command() -> Command {
    Command::new("rework")
        .about("Show how much of each change on the default branch was written over again soon after it landed, and by which changes")
        .arg(since_arg("60d", "Only changes that landed this recently, such as 90d"))
        .arg(
            Arg::new(WITHIN)
                .long(WITHIN)
                .value_name("PERIOD")
                .default_value("14d")
                .value_parser(wf::parse_report_window)
                .help("Count a line when a later change removes or replaces it this soon, such as 7d"),
        )
        .arg(
            Arg::new(LEAVE_OUT)
                .long(LEAVE_OUT)
                .value_name("GLOB")
                .action(ArgAction::Append)
                .value_parser(glob)
                .help("Leave out files that are planned to go or are generated, such as Cargo.lock or generated/**. The path is counted from the top of the repository, and * stops at a /. Give it again for more"),
        )
        .arg(
            Arg::new(LIMIT)
                .long(LIMIT)
                .value_name("COUNT")
                .default_value("20")
                .value_parser(value_parser!(u32).range(1..))
                .help("How many rows to print of each list. --json always has them all"),
        )
        .after_help("It says that lines were rewritten, not that anyone was at fault. It reads only git, in a few runs however long the history is, and no session.\n\nA change is one step of the default branch as this checkout last fetched it: a merge with all its branch brought, or a commit made on it directly. What a branch rewrote of its own before the merge is not seen. A branch that landed as several commits without a merge is counted commit by commit, since git does not say they belong together. The date is when the commit was made.\n\nA line counts as added unless the same change removed the same line elsewhere: a line that moved, or only changed the space around it, still belongs to the change that wrote it. Lines without a letter or digit, such as a lone bracket, are not counted. Where a change removes several equal lines and keeps some, the older ones are taken as kept.\n\nA line counts as rewritten when a later change removes or replaces it within the period, also when a third one brings it back. A line joined or split by a formatter is a new line.\n\nA change younger than the period is too early to say, and is in no share. A part is the first two folders of the path a line was added at.")
}

fn percent(counted: &Counted) -> String {
    let (added, rewritten) = (
        u64::from(counted.tally.added),
        u64::from(counted.tally.rewritten),
    );
    match (rewritten * 100).checked_div(added) {
        None => String::from("-"),
        Some(0) if rewritten > 0 => String::from("<1%"),
        Some(share) => format!("{share}%"),
    }
}

fn day(at: Timestamp) -> String {
    at.strftime("%Y-%m-%d").to_string()
}

fn period(seconds: i64) -> String {
    let period = SignedDuration::from_secs(seconds);
    let days = period.as_hours() / HOURS_IN_A_DAY;
    match days {
        1 if period == SignedDuration::from_hours(HOURS_IN_A_DAY) => String::from("1 day"),
        days if period == SignedDuration::from_hours(days * HOURS_IN_A_DAY) => {
            format!("{days} days")
        }
        _ => format!("{period:#}"),
    }
}

fn changes(count: usize) -> String {
    match count {
        1 => String::from("1 change"),
        count => format!("{count} changes"),
    }
}

fn and_more(all: usize, limit: usize) -> String {
    match all.saturating_sub(limit) {
        0 => String::new(),
        more => format!("\nand {more} more: --limit {all} prints them"),
    }
}

fn rows(judged: &Judged) -> Vec<[String; 6]> {
    let tally = judged.counted.tally;
    let mut rows = vec![[
        percent(&judged.counted),
        tally.rewritten.to_string(),
        tally.added.to_string(),
        day(judged.change.landed),
        short(&judged.change.commit).to_owned(),
        judged.change.title.clone(),
    ]];
    rows.extend(
        judged
            .rewritten_by
            .iter()
            .take(REWRITING_CHANGES_SHOWN)
            .map(|by| {
                [
                    String::new(),
                    by.lines.to_string(),
                    String::new(),
                    day(by.change.landed),
                    short(&by.change.commit).to_owned(),
                    format!("  by {}", by.change.title),
                ]
            }),
    );
    let more = judged
        .rewritten_by
        .iter()
        .skip(REWRITING_CHANGES_SHOWN)
        .map(|by| by.lines);
    if more.len() > 0 {
        let mut row = <[String; 6]>::default();
        row[5] = format!("  by {} more", more.len());
        row[1] = more.sum::<u32>().to_string();
        rows.push(row);
    }
    rows
}

fn most_reworked(rework: &Rework, limit: usize) -> String {
    let rewritten: Vec<&Judged> = rework
        .changes
        .iter()
        .filter(|judged| judged.counted.tally.rewritten > 0)
        .collect();
    let mut table =
        vec![["SHARE", "REWRITTEN", "ADDED", "LANDED", "COMMIT", "CHANGE"].map(String::from)];
    table.extend(rewritten.iter().take(limit).flat_map(|judged| rows(judged)));
    let untouched = rework.changes.len() - rewritten.len();
    format!(
        "Most reworked first\n{}{}\n{} had no line rewritten",
        wf::table(&table),
        and_more(rewritten.len(), limit),
        changes(untouched)
    )
}

fn parts(rework: &Rework, limit: usize) -> String {
    let rewritten = rework
        .parts
        .iter()
        .filter(|part| part.counted.tally.rewritten > 0);
    let mut table = vec![["SHARE", "REWRITTEN", "ADDED", "PART"].map(String::from)];
    table.extend(rewritten.clone().take(limit).map(|part| {
        [
            percent(&part.counted),
            part.counted.tally.rewritten.to_string(),
            part.counted.tally.added.to_string(),
            part.part.clone(),
        ]
    }));
    format!(
        "Parts of the repository, the highest share first\n{}{}",
        wf::table(&table),
        and_more(rewritten.count(), limit)
    )
}

fn too_early(rework: &Rework, limit: usize) -> String {
    let mut table = vec![["ADDED", "LANDED", "COMMIT", "CHANGE"].map(String::from)];
    table.extend(rework.too_early_to_say.iter().take(limit).map(|early| {
        [
            early.added.to_string(),
            day(early.change.landed),
            short(&early.change.commit).to_owned(),
            early.change.title.clone(),
        ]
    }));
    format!(
        "Too early to say, younger than {}\n{}{}",
        period(rework.within_seconds),
        wf::table(&table),
        and_more(rework.too_early_to_say.len(), limit)
    )
}

fn over(rework: &Rework, share: f64) -> usize {
    rework
        .changes
        .iter()
        .filter(|judged| judged.counted.share.is_some_and(|its| its > share))
        .count()
}

fn in_words(rework: &Rework, limit: usize) -> String {
    let within = period(rework.within_seconds);
    let mut words = format!(
        "{} on {} since {}",
        changes(rework.changes.len() + rework.too_early_to_say.len()),
        rework.of,
        day(rework.since)
    );
    if let Some(newest) = rework.newest_change_landed {
        words.push_str(&format!(", the newest of {}", day(newest)));
    }
    if rework.history_is_cut_short {
        words.push_str("\nthis clone is shallow, so the changes up to its first commit are left out: git fetch --unshallow gets them");
    }
    if rework.changes.is_empty() {
        words.push_str(&format!(
            "\nnone is {within} old yet: --since AGO looks further back, and --within PERIOD asks for a shorter period"
        ));
    } else {
        words.push_str(&format!(
            "\n{} of the {} lines added by the {} old enough to judge were rewritten within {within}: {}\nmore than a fifth was rewritten of {}, more than half of {}",
            rework.all.tally.rewritten,
            rework.all.tally.added,
            changes(rework.changes.len()),
            percent(&rework.all),
            changes(over(rework, 0.2)),
            over(rework, 0.5),
        ));
    }
    if rework.all.tally.rewritten > 0 {
        words.push_str(&format!(
            "\n\n{}\n\n{}",
            most_reworked(rework, limit),
            parts(rework, limit)
        ));
    }
    if !rework.too_early_to_say.is_empty() {
        words.push_str(&format!("\n\n{}", too_early(rework, limit)));
    }
    words.push_str("\n\nThis says that lines were rewritten, not that anyone was at fault.");
    words
}

fn run(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let mut left_out = GlobSetBuilder::new();
    for glob in asked.get_many::<Glob>(LEAVE_OUT).unwrap_or_default() {
        left_out.add(glob.clone());
    }
    let shown = rework(
        hand,
        &Asked {
            since: since(asked, hand)?,
            within: asked
                .get_one::<SignedDuration>(WITHIN)
                .copied()
                .unwrap_or_default(),
            left_out: left_out.build()?,
        },
    )?;
    let limit = asked.get_one::<u32>(LIMIT).copied().unwrap_or_default();
    hand.show(
        &in_words(&shown, usize::try_from(limit)?),
        &serde_json::to_value(&shown)?,
    )?;
    Ok(ExitCode::SUCCESS)
}

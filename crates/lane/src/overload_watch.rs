use std::cmp::Reverse;
use std::collections::BTreeMap;

use jiff::{SignedDuration, Timestamp};
use jobs::{Job, Jobs};
use os::{Cores, Os};
use rusqlite::{OptionalExtension, params};
use store::Store;
use tracker::{LOAD_READ_EVERY, Load, LoadReading, Overload, OverloadWatch, Run};

use crate::session_build::SessionBuildTag;
use crate::work::{CheckRunTag, SessionCopyTag, SessionJobTag, StepTag};
use crate::{BUILD_STEP, CHECK_STEP, Error, REVIEW_STEP, SESSION_STEP, STACK_GATE_TAG};

pub const LOAD_LIMIT_PER_THREAD: f64 = 1.5;
pub const OVERLOADED_AFTER: SignedDuration = SignedDuration::from_hours(1);
pub const EASED_AFTER: SignedDuration = SignedDuration::from_mins(30);
const LONGEST_GAP: SignedDuration = SignedDuration::from_mins(5);
const _: () = assert!(
    OVERLOADED_AFTER.as_secs() + LOAD_READ_EVERY.as_secs() < tracker::LOAD_READINGS_KEPT.as_secs(),
    "an hour above the limit is told from the readings kept: keep them for longer than OVERLOADED_AFTER"
);
const EASED: &str = "the load stayed below the machine's threads for half an hour";
const WHAT_TO_DO: &str = "Take lanes away (`resize`) or give checks fewer slots (`machine set slots.NAME NUMBER`): more work at once only makes each check slower.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum UsedBy {
    LaneChecks,
    SessionJobs,
    MergeCheck,
    Sessions,
    OtherJobs,
    Outside,
}

impl UsedBy {
    fn in_words(self) -> &'static str {
        match self {
            UsedBy::LaneChecks => "lanes' checks",
            UsedBy::SessionJobs => "sessions' jobs",
            UsedBy::MergeCheck => "the merge check",
            UsedBy::Sessions => "the sessions and reviews themselves",
            UsedBy::OtherJobs => "this factory's other jobs",
            UsedBy::Outside => "work outside this factory",
        }
    }
}

fn used_by(store: &Store, tag: Option<&str>) -> Result<UsedBy, Error> {
    let Some(tag) = tag else {
        return Ok(UsedBy::OtherJobs);
    };
    if tag.starts_with(STACK_GATE_TAG) {
        return Ok(UsedBy::MergeCheck);
    }
    if CheckRunTag::parse(tag).is_some()
        || SessionJobTag::parse(tag).is_some()
        || SessionBuildTag::parse(tag).is_some()
        || SessionCopyTag::parse(tag).is_some()
    {
        return Ok(UsedBy::SessionJobs);
    }
    let Some(step) = StepTag::parse(tag) else {
        return Ok(UsedBy::OtherJobs);
    };
    let kind: Option<String> = store
        .sql()?
        .query_row(
            "SELECT kind FROM effect WHERE unit = ?1 AND attempt = ?2 AND seq = ?3",
            params![step.unit.0, step.attempt, step.seq],
            |row| row.get(0),
        )
        .optional()?;
    Ok(match kind.as_deref() {
        Some(CHECK_STEP | BUILD_STEP) => UsedBy::LaneChecks,
        Some(SESSION_STEP | REVIEW_STEP) => UsedBy::Sessions,
        _ => UsedBy::OtherJobs,
    })
}

fn millis(at: Timestamp, since: Timestamp) -> u128 {
    at.duration_since(since).as_millis().try_into().unwrap_or(0)
}

fn cpu_ms_in(os: &dyn Os, job: &Job, from: Timestamp, until: Timestamp) -> Option<u64> {
    let used_ms = match job.ended_at {
        Some(_) => u128::from(job.ending.as_ref()?.cpu_ns?) / 1_000_000,
        None => os.cpu_used(&job.name).ok()??.as_millis(),
    };
    let ended = job.ended_at.unwrap_or(until);
    let inside = millis(ended.min(until), job.launched_at.max(from));
    let whole = millis(ended, job.launched_at);
    if whole == 0 {
        return Some(0);
    }
    u64::try_from(used_ms * inside / whole).ok()
}

fn cpu_used_by_all(readings: &[LoadReading], from: Timestamp) -> Option<u64> {
    let mut used =
        readings
            .iter()
            .filter(|reading| reading.at >= from)
            .map(|reading| match reading.load {
                Load::Known { cpu_used_ms, .. } => cpu_used_ms,
                Load::Unknown { .. } => None,
            });
    let first = used.next()??;
    used.next_back()??.checked_sub(first)
}

#[expect(
    clippy::cast_precision_loss,
    reason = "the milliseconds of an hour on any machine stay far below 2^52"
)]
fn percent(part: u64, whole: u64) -> String {
    let share = part as f64 * 100.0 / whole.max(1) as f64;
    if part > 0 && share < 1.0 {
        return String::from("under 1%");
    }
    format!("{share:.0}%")
}

fn what_used_the_processors(
    store: &mut Store,
    os: &dyn Os,
    readings: &[LoadReading],
    from: Timestamp,
    now: Timestamp,
) -> Result<String, Error> {
    let mut by: BTreeMap<UsedBy, u64> = BTreeMap::new();
    let mut unread = 0;
    for job in Jobs::new(store, os).list(None)? {
        if job.launched_at >= now || job.ended_at.is_some_and(|ended| ended <= from) {
            continue;
        }
        match cpu_ms_in(os, &job, from, now) {
            Some(used) => *by.entry(used_by(store, job.tag.as_deref())?).or_default() += used,
            None => unread += 1,
        }
    }
    let ours: u64 = by.values().sum();
    let all = cpu_used_by_all(readings, from);
    let (of, whole) = match all {
        Some(all) => {
            by.insert(UsedBy::Outside, all.saturating_sub(ours));
            ("the processor time used in that hour", all.max(ours))
        }
        None => ("the processor time this factory used in that hour", ours),
    };
    let mut most_first: Vec<(UsedBy, u64)> = by.into_iter().filter(|(_, used)| *used > 0).collect();
    most_first.sort_by_key(|(_, used)| Reverse(*used));
    let mut says = if most_first.is_empty() {
        String::from("What used the processors is not known.")
    } else {
        let shares: Vec<String> = most_first
            .into_iter()
            .map(|(by, used)| format!("{} {}", by.in_words(), percent(used, whole)))
            .collect();
        format!("Of {of}: {}.", shares.join(", "))
    };
    if all.is_none() {
        says.push_str(" How much work outside this factory used is not known.");
    }
    if unread > 0 {
        says.push_str(&format!(
            " The use of {unread} of its jobs could not be read{}.",
            if all.is_some() {
                " and counts as outside"
            } else {
                ""
            }
        ));
    }
    Ok(says)
}

#[expect(
    clippy::cast_precision_loss,
    reason = "a machine has far fewer than 2^52 threads"
)]
fn times_the_threads(threads: usize, times: f64) -> f64 {
    threads as f64 * times
}

fn held_since(
    readings: &[LoadReading],
    now: Timestamp,
    holds: impl Fn(f64, usize) -> bool,
) -> Option<Timestamp> {
    let mut since = None;
    for reading in readings.iter().rev() {
        let Load::Known { threads, load, .. } = reading.load else {
            break;
        };
        if since.unwrap_or(now).duration_since(reading.at) > LONGEST_GAP || !holds(load, threads) {
            break;
        }
        since = Some(reading.at);
    }
    since
}

fn overloaded_since(readings: &[LoadReading], now: Timestamp) -> Option<Timestamp> {
    held_since(readings, now, |load, threads| {
        load > times_the_threads(threads, LOAD_LIMIT_PER_THREAD)
    })
    .filter(|since| now.duration_since(*since) >= OVERLOADED_AFTER)
}

fn has_eased(readings: &[LoadReading], now: Timestamp) -> bool {
    held_since(readings, now, |load, threads| {
        load < times_the_threads(threads, 1.0)
    })
    .is_some_and(|since| now.duration_since(since) >= EASED_AFTER)
}

fn read_load(os: &dyn Os, at: Timestamp) -> LoadReading {
    let load = match os.cores() {
        Cores::Known {
            count,
            load_one_minute,
        } => Load::Known {
            threads: count,
            load: load_one_minute,
            cpu_used_ms: os
                .cpu_used_by_all()
                .ok()
                .and_then(|used| u64::try_from(used.as_millis()).ok()),
        },
        Cores::Unknown { why } => Load::Unknown { why },
    };
    LoadReading { at, load }
}

fn says(threads: usize, average: f64, what_used_them: &str) -> String {
    format!(
        "This machine's load has been above {LOAD_LIMIT_PER_THREAD} times its {threads} threads for an hour, {average:.1} on average. {what_used_them} {WHAT_TO_DO}"
    )
}

pub(crate) fn watch_load(
    store: &mut Store,
    os: &dyn Os,
    run: &Run,
    now: Timestamp,
) -> Result<(), Error> {
    let last = tracker::load_readings(store.sql()?)?.pop();
    if last.is_some_and(|last| last.at <= now && now.duration_since(last.at) < LOAD_READ_EVERY) {
        return Ok(());
    }
    let readings = OverloadWatch::new(store).read(read_load(os, now))?;
    if tracker::overload(store.sql()?, run.id)?.is_some() {
        if has_eased(&readings, now) {
            OverloadWatch::new(store).ease(run.id, EASED, now)?;
        }
        return Ok(());
    }
    let Some(since) = overloaded_since(&readings, now) else {
        return Ok(());
    };
    let Some(hour) = tracker::load_over(&readings, now) else {
        return Ok(());
    };
    let used = what_used_the_processors(store, os, &readings, since, now)?;
    let says = says(hour.threads, hour.average, &used);
    OverloadWatch::new(store).overload(run.id, &Overload { since, says }, now)?;
    Ok(())
}

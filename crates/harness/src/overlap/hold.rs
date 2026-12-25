use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use lane::IssueListing;
use store::Store;
use tracker::{QueuePlace, Tracker, UnderKey, UnitId};
use wf::anyhow::{self, Context};
use wf::{
    DATABASE_FILE, Hand, Issue, IssueHold, IssueQueue, ListedIssues, NOT_THE_FACTORYS_WORDS, Unit,
    issue_key, json,
};

use super::{Checkout, InFlight, Listed, UnitSeen, Unread, files_named_in, on_another_machine};

const HELD_FROM_SHARE: f64 = 0.5;
const SWITCH: &str = "hold-overlapping-issues";
const MOST_FILES_NAMED: usize = 10;
pub const SWITCHED_ON: &str = "Holding is on: lanes pass over an issue while at least half of the files it names are being changed in flight";
const SWITCHED_OFF: &str = "Holding is off: lanes take an issue whatever files it names";

fn switch_file(state_dir: &Path) -> PathBuf {
    state_dir.join(SWITCH)
}

pub fn is_on(state_dir: &Path) -> bool {
    switch_file(state_dir).exists()
}

pub fn switch(hand: &Hand<'_>, on: bool) -> anyhow::Result<()> {
    set(hand.state_dir(), on)?;
    let said = if on { SWITCHED_ON } else { SWITCHED_OFF };
    hand.show(said, &json!({"holding": on}))
}

fn set(state_dir: &Path, on: bool) -> anyhow::Result<()> {
    let file = switch_file(state_dir);
    let set = if on {
        std::fs::write(&file, "")
    } else {
        match std::fs::remove_file(&file) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            removed => removed,
        }
    };
    set.with_context(|| format!("cannot switch holding at {}", file.display()))?;
    tracing::info!(name: "overlap.hold_switched", on, "overlap.hold_switched");
    Ok(())
}

pub fn holds(listed: &ListedIssues<'_>) -> Result<BTreeMap<u64, IssueHold>, String> {
    if !is_on(listed.state_dir) || listed.takeable.is_empty() {
        return Ok(BTreeMap::new());
    }
    held(listed).map_err(|error| format!("{error:#}"))
}

fn held(listed: &ListedIssues<'_>) -> anyhow::Result<BTreeMap<u64, IssueHold>> {
    let mut store = Store::open_to_read(&listed.state_dir.join(DATABASE_FILE))?;
    let units = Tracker::new(&mut store).list(None)?;
    let checkout = Checkout::at(listed.checkout, listed.state_dir)?;
    let elsewhere = on_another_machine(&store, listed.repo, &units, listed.pull_requests)?;
    let in_flight = InFlight::read(&checkout, &store, &units, &elsewhere);
    for unread in &in_flight.unread {
        log_unread(unread);
    }
    let kept: BTreeMap<String, i64> = tracker::kept_priorities(store.sql()?)?
        .into_iter()
        .map(|kept| (kept.key, kept.priority))
        .collect();
    let place = |issue: &Issue| {
        let key = issue_key(listed.repo, issue.number);
        let of_its_unit = units
            .iter()
            .rev()
            .find(|unit| unit.key.as_deref() == Some(&key))
            .map(Unit::queue_place)
            .unwrap_or_default();
        QueuePlace {
            priority: kept.get(&key).copied().unwrap_or(of_its_unit.priority),
            ..of_its_unit
        }
    };
    let takeable: Vec<&Issue> = listed
        .open
        .iter()
        .filter(|issue| {
            listed.takeable.contains(&issue.number)
                && !elsewhere.iter().any(|taken| taken.issue == issue.number)
        })
        .collect();
    let exempt: BTreeSet<String> = tracker::exemptions(store.sql()?)?
        .into_iter()
        .map(|exemption| exemption.key)
        .collect();
    let at_tip = checkout.files_at_tip()?;
    let mut overlapping: Vec<(&Issue, Overlap)> = takeable
        .iter()
        .filter(|issue| !exempt.contains(&issue_key(listed.repo, issue.number)))
        .filter_map(|issue| {
            let overlap = Overlap::of(&issue.body, &at_tip, &in_flight.changed)?;
            (overlap.share() >= HELD_FROM_SHARE).then_some((*issue, overlap))
        })
        .collect();
    if overlapping.len() == takeable.len() {
        let smallest = overlapping
            .iter()
            .enumerate()
            .min_by(|(_, (one, first)), (_, (other, second))| {
                first
                    .share()
                    .total_cmp(&second.share())
                    .then_with(|| first.shared.cmp(&second.shared))
                    .then_with(|| {
                        lane::issue_order(place(one), one.number)
                            .cmp(&lane::issue_order(place(other), other.number))
                    })
            })
            .map(|(at, _)| at);
        if let Some(at) = smallest {
            overlapping.remove(at);
        }
    }
    Ok(overlapping
        .into_iter()
        .map(|(issue, overlap)| (issue.number, overlap.hold()))
        .collect())
}

pub fn watch(hand: &mut Hand<'_>) -> Result<(), String> {
    watch_held(hand).map_err(|error| format!("{error:#}"))
}

fn watch_held(hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let now = hand.now();
    if !is_on(hand.state_dir()) {
        return Ok(hand.tracker().watch_held(&BTreeMap::new(), None, now)?);
    }
    let only_this_hold = IssueQueue {
        holds: Some(holds),
        ..crate::QUEUE
    };
    let Listed {
        repo,
        store,
        listing,
        ..
    } = Listed::under(&only_this_hold, hand)?;
    look(&mut hand.tracker(), &store, &repo, &listing, now)
}

fn look(
    tracker: &mut Tracker<'_>,
    store: &Store,
    repo: &str,
    listing: &IssueListing,
    now: Timestamp,
) -> anyhow::Result<()> {
    if listing.holds_failed {
        return Ok(());
    }
    let units = tracker.list(None)?;
    let (first, held) = held_units(store, repo, listing, &units, now)?;
    Ok(tracker.watch_held(&held, first, now)?)
}

fn held_units(
    store: &Store,
    repo: &str,
    listing: &IssueListing,
    units: &[Unit],
    now: Timestamp,
) -> anyhow::Result<(Option<UnitId>, BTreeMap<UnitId, String>)> {
    let elsewhere = on_another_machine(store, repo, units, &listing.pull_requests)?;
    let mut in_line = Vec::new();
    let mut held = BTreeMap::new();
    for issue in &listing.open {
        let number = issue.number;
        let why = listing.factory_holds.get(&number).map(|hold| &hold.why);
        let waits_on_an_issue = listing.graph.get(&number).is_some_and(|on| !on.is_empty())
            || listing.holds.contains_key(&number);
        if waits_on_an_issue
            || why.is_some_and(|why| why == NOT_THE_FACTORYS_WORDS)
            || elsewhere.iter().any(|taken| taken.issue == number)
        {
            continue;
        }
        let UnderKey::Claimable(unit) =
            tracker::under_key(store.sql()?, &issue_key(repo, number), now)?
        else {
            continue;
        };
        in_line.push((lane::issue_order(unit.queue_place(), number), unit.id));
        if let Some(why) = why {
            held.insert(unit.id, why.clone());
        }
    }
    let first = in_line.into_iter().min().map(|(_, unit)| unit);
    Ok((first, held))
}

fn log_unread(unread: &Unread) {
    match &unread.unit {
        UnitSeen::Here(unit) => tracing::warn!(
            name: "overlap.unit_unread",
            unit = unit.unit.0,
            why = unread.why,
            "overlap.unit_unread"
        ),
        UnitSeen::Elsewhere(elsewhere) => tracing::warn!(
            name: "overlap.pull_request_unread",
            pull_request = elsewhere.pull_request,
            why = unread.why,
            "overlap.pull_request_unread"
        ),
    }
}

struct Overlap {
    named: usize,
    shared: usize,
    units: Vec<(UnitSeen, Vec<String>)>,
}

impl Overlap {
    fn of(
        body: &str,
        at_tip: &BTreeSet<String>,
        in_flight: &[(UnitSeen, BTreeSet<String>)],
    ) -> Option<Overlap> {
        let named = files_named_in(body, at_tip);
        let mut shared = BTreeSet::new();
        let mut units = Vec::new();
        for (unit, changed) in in_flight {
            let files: Vec<String> = named
                .iter()
                .filter(|file| changed.contains(**file))
                .map(|file| (*file).to_owned())
                .collect();
            if !files.is_empty() {
                shared.extend(files.iter().cloned());
                units.push((unit.clone(), files));
            }
        }
        (!shared.is_empty()).then_some(Overlap {
            named: named.len(),
            shared: shared.len(),
            units,
        })
    }

    fn share(&self) -> f64 {
        self.shared as f64 / self.named as f64
    }

    fn hold(&self) -> IssueHold {
        IssueHold {
            waits_on: self.units.iter().map(|(unit, _)| unit.human()).collect(),
            ..self.reason().into()
        }
    }

    fn reason(&self) -> String {
        let units: Vec<String> = self
            .units
            .iter()
            .map(|(unit, files)| {
                let shown = files[..files.len().min(MOST_FILES_NAMED)].join(", ");
                let more = match files.len().saturating_sub(MOST_FILES_NAMED) {
                    0 => String::new(),
                    more => format!(" and {more} more"),
                };
                format!("{}, which is changing {shown}{more}", unit.human())
            })
            .collect();
        units.join("; ")
    }
}

#[cfg(test)]
mod tests;

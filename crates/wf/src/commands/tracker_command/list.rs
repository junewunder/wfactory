use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use machines::Machine;
use machines::unit::State;
use serde::Serialize;
use store::Store;
use tracker::{Need, Needed, Standing, Tracker, Unit, UnitId, Waiting as UnitWait};

use super::units::labels_cell;
use crate::cli::ListArgs;
use crate::commands::{Call, FactoryKnows, open_store, table};
use crate::output::Render;

pub(super) fn list(args: &ListArgs, call: Call<'_>) -> anyhow::Result<()> {
    let now = call.now;
    let since = args
        .since
        .map(|since| since.at(now, &TimeZone::system()))
        .transpose()
        .map_err(anyhow::Error::msg)?;
    let store = &mut open_store(call.state_dir, now)?;
    let tracker = Tracker::new(store);
    let mut units = tracker.list_labelled(None, &args.labels)?;
    let needs = tracker.all_needs(now)?;
    let waits = tracker.waits(now)?;
    let left_running = tracker.left_running()?;
    let mut kept_for = tracker.kept_for_their_sessions()?;
    let ended_since = since.map(|since| tracker.ended_since(since)).transpose()?;
    units.retain(|unit| args.kinds.is_empty() || args.kinds.contains(&unit.kind));

    let ended_are_hidden = !call.out.json && !args.all && args.states.is_empty();
    let is_listed = |unit: &Unit| {
        let in_a_state_asked_for = args.states.is_empty() || args.states.contains(&unit.state);
        let is_recent = match &ended_since {
            Some(ended) => ended.contains(&unit.id),
            None => !ended_are_hidden,
        };
        in_a_state_asked_for && (!unit.state.is_final() || is_recent)
    };
    let (listed, others): (Vec<Unit>, Vec<Unit>) = units.into_iter().partition(is_listed);
    let left_out = args.states.is_empty().then(|| LeftOut {
        done: count_in(State::Done, &others),
        dropped: count_in(State::Dropped, &others),
        is_by_time: since.is_some(),
    });
    let listed = if call.out.json || args.all {
        lane::in_lane_order(listed, call.factory.issue_kinds)
    } else {
        by_what_happens_next(listed, &needs, store, call.factory, now)?
    };
    call.out.show(&UnitTable {
        units: listed
            .into_iter()
            .map(|unit| Listed {
                waits_on: waits_on(&unit, &needs),
                waiting: waits
                    .iter()
                    .find(|waiting| waiting.unit == unit.id)
                    .map(ListedWait::of),
                left_running: left_running
                    .iter()
                    .find(|left| left.unit == unit.id)
                    .cloned(),
                kept_for_session: kept_for
                    .remove(&unit.id)
                    .filter(|_| matches!(unit.state, State::Queued | State::Waiting)),
                unit,
            })
            .collect(),
        left_out,
        is_every_unit: args.all,
    })
}

fn count_in(state: State, units: &[Unit]) -> usize {
    units.iter().filter(|unit| unit.state == state).count()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Next {
    AtWork,
    Landing,
    Waiting,
    Stuck,
    Queued,
    Parked,
    Ended,
}

fn next(state: State) -> Next {
    match state {
        State::Claimed | State::Parking | State::Dropping | State::Requeueing => Next::AtWork,
        State::ReadyToLand | State::Landing | State::Recalling => Next::Landing,
        State::Waiting => Next::Waiting,
        State::Stuck => Next::Stuck,
        State::Queued => Next::Queued,
        State::Parked => Next::Parked,
        State::Done | State::Dropped => Next::Ended,
    }
}

fn by_what_happens_next(
    units: Vec<Unit>,
    needs: &[Need],
    store: &mut Store,
    factory: &FactoryKnows<'_>,
    now: Timestamp,
) -> anyhow::Result<Vec<Unit>> {
    let mut groups: BTreeMap<Next, Vec<Unit>> = BTreeMap::new();
    for unit in units {
        groups.entry(next(unit.state)).or_default().push(unit);
    }
    let mut ordered = Vec::new();
    for (group, units) in groups {
        let units = lane::in_lane_order(units, factory.issue_kinds);
        ordered.extend(match group {
            Next::Queued => in_claim_order(units, needs, store, factory, now)?,
            _ => units,
        });
    }
    Ok(ordered)
}

fn in_claim_order(
    queued: Vec<Unit>,
    needs: &[Need],
    store: &mut Store,
    factory: &FactoryKnows<'_>,
    now: Timestamp,
) -> anyhow::Result<Vec<Unit>> {
    let issue_waits = crate::issue_needs::issue_waits(store.state_dir())?;
    let held_back = crate::issue_needs::held_back(&issue_waits);
    let held_by_level = factory
        .levels
        .map(|levels| levels.held(store, now))
        .transpose()?
        .unwrap_or_default();
    let claimable = Tracker::new(store).claimable(now)?;
    let (mut ordered, waiting): (Vec<Unit>, Vec<Unit>) = queued.into_iter().partition(|unit| {
        let is_held_back = unit
            .key
            .as_ref()
            .is_some_and(|key| held_back.contains_key(key));
        claimable.contains(&unit.id)
            && !is_held_back
            && held_by_level.why(Some(unit.id), &unit.kind).is_none()
    });
    ordered.extend(each_after_what_it_needs(waiting, needs));
    Ok(ordered)
}

fn each_after_what_it_needs(mut units: Vec<Unit>, needs: &[Need]) -> Vec<Unit> {
    let mut needed: BTreeMap<UnitId, Vec<UnitId>> = BTreeMap::new();
    for need in needs.iter().filter(|need| !need.met) {
        if let Needed::Unit { id, .. } = &need.on {
            needed.entry(need.unit).or_default().push(*id);
        }
    }
    let mut to_place: BTreeSet<UnitId> = units.iter().map(|unit| unit.id).collect();
    let mut ordered = Vec::with_capacity(units.len());
    while !units.is_empty() {
        let next = units
            .iter()
            .position(|unit| {
                needed
                    .get(&unit.id)
                    .is_none_or(|on| on.iter().all(|id| !to_place.contains(id)))
            })
            .unwrap_or_default();
        let unit = units.remove(next);
        to_place.remove(&unit.id);
        ordered.push(unit);
    }
    ordered
}

fn waits_on(unit: &Unit, needs: &[Need]) -> Vec<Needed> {
    if unit.state != State::Queued {
        return Vec::new();
    }
    needs
        .iter()
        .filter(|need| need.unit == unit.id && !need.met)
        .map(|need| need.on.clone())
        .collect()
}

#[derive(Debug, Serialize)]
struct Listed {
    #[serde(flatten)]
    unit: Unit,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    waits_on: Vec<Needed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    waiting: Option<ListedWait>,
    #[serde(skip_serializing_if = "Option::is_none")]
    left_running: Option<tracker::LeftRunning>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kept_for_session: Option<String>,
}

impl Listed {
    fn kept_line(&self) -> Option<String> {
        let session = self.kept_for_session.as_deref()?;
        match &self.waiting {
            Some(waiting) if waiting.ready => Some(format!(
                "    wait over: {}",
                crate::wish::kept_after_its_wait(self.unit.id, session)
            )),
            Some(_) => None,
            None => Some(format!(
                "    {}",
                crate::wish::kept_in_the_queue(self.unit.id, session)
            )),
        }
    }
}

#[derive(Debug, Serialize)]
struct ListedWait {
    since: Timestamp,
    ready: bool,
    only_the_owner_moves: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    people: Vec<String>,
    #[serde(skip)]
    people_since: Option<Timestamp>,
    left: Vec<Standing>,
}

impl ListedWait {
    fn of(waiting: &UnitWait) -> ListedWait {
        let owner = waiting.only_the_operator_moves();
        let people = waiting.people();
        ListedWait {
            since: waiting.since,
            ready: waiting.over,
            only_the_owner_moves: owner.is_some(),
            people_since: (waiting.waits_on_others() || (owner.is_some() && !people.is_empty()))
                .then(|| waiting.people_since()),
            people,
            left: waiting
                .things
                .iter()
                .filter(|thing| !thing.stands.ended())
                .cloned()
                .collect(),
        }
    }

    fn line(&self) -> String {
        let left =
            |say: fn(&Standing) -> String| self.left.iter().map(say).collect::<Vec<_>>().join("; ");
        if self.ready {
            String::from("    wait over: a lane resumes it next")
        } else if let Some(since) = self.people_since {
            let on = left(|thing| {
                if thing.stands.stalled()
                    || (thing.waits_on_the_operator()
                        && !matches!(thing.stands, tracker::Stands::WaitsFor { .. }))
                {
                    format!("waits on you: {}", thing.for_the_operator())
                } else {
                    thing.for_the_operator()
                }
            });
            format!("    since {since}: {on}")
        } else if self.only_the_owner_moves {
            format!(
                "    only a person can move it: {}",
                left(Standing::for_the_operator)
            )
        } else {
            let left = left(ToString::to_string);
            format!("    waits since {} on {left}", self.since)
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct UnitTable {
    units: Vec<Listed>,
    #[serde(skip)]
    left_out: Option<LeftOut>,
    #[serde(skip)]
    is_every_unit: bool,
}

#[derive(Debug)]
struct LeftOut {
    done: usize,
    dropped: usize,
    is_by_time: bool,
}

impl LeftOut {
    fn line(&self) -> Option<String> {
        let counts: Vec<String> = [(self.done, State::Done), (self.dropped, State::Dropped)]
            .into_iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, state)| format!("{count} {state}"))
            .collect();
        let shown_by = if self.is_by_time {
            "--all without --since shows them"
        } else {
            "--all shows them"
        };
        (!counts.is_empty()).then(|| format!("not shown: {} ({shown_by})", counts.join(", ")))
    }
}

impl Render for UnitTable {
    fn human(&self) -> String {
        let left_out = self.left_out.as_ref().and_then(LeftOut::line);
        if self.units.is_empty() && self.left_out.is_some() && !self.is_every_unit {
            let none = String::from("no open units");
            return [Some(none), left_out]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join("; ");
        }
        let mut rows = vec![[
            String::from("ID"),
            String::from("STATE"),
            String::from("KIND"),
            String::from("PRIORITY"),
            String::from("LABELS"),
            String::from("ATTEMPT"),
            String::from("REFUSALS"),
            String::from("HOLDER"),
            String::from("CANDIDATE"),
            String::from("TITLE"),
        ]];
        for Listed { unit, .. } in &self.units {
            rows.push([
                unit.id.to_string(),
                unit.state.to_string(),
                unit.kind.clone(),
                unit.priority.to_string(),
                labels_cell(unit),
                unit.attempt.to_string(),
                unit.refusals.to_string(),
                unit.holder.clone().unwrap_or_else(|| String::from("-")),
                unit.candidate
                    .map_or_else(|| String::from("-"), |candidate| candidate.to_string()),
                unit.title.clone(),
            ]);
        }
        let rendered = table(&rows);
        let mut lines = rendered.lines();
        let mut shown: Vec<String> = lines.next().map(String::from).into_iter().collect();
        for (listed, line) in self.units.iter().zip(lines) {
            shown.push(line.to_owned());
            shown.extend(
                listed
                    .waits_on
                    .iter()
                    .map(|needed| format!("    waits on {needed}")),
            );
            let kept = listed.kept_line();
            let is_told = kept.is_some();
            shown.extend(kept);
            shown.extend(
                listed
                    .waiting
                    .as_ref()
                    .filter(|_| !is_told)
                    .map(ListedWait::line),
            );
            shown.extend(listed.left_running.as_ref().map(tracker::LeftRunning::line));
        }
        shown.extend(left_out);
        shown.join("\n")
    }
}

use std::collections::BTreeMap;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use machines::unit::State;
use serde::Serialize;
use store::Store;
use tracker::{ClaimRules, Foreseen, Runs, Tracker, UnitForeseen, UnitId, When};

use crate::commands::{Call, FactoryKnows, open_store};
use crate::output::Render;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Asked {
    Units(Vec<UnitId>),
    EverythingQueued,
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct WhenShown(When);

pub(super) fn when(asked: &Asked, call: Call<'_>) -> anyhow::Result<()> {
    let store = &mut open_store(call.state_dir, call.now)?;
    call.out
        .show(&foreseen(store, asked, call.factory, call.now)?)
}

fn foreseen(
    store: &mut Store,
    asked: &Asked,
    factory: &FactoryKnows<'_>,
    now: Timestamp,
) -> anyhow::Result<WhenShown> {
    let rules = claim_rules(store, factory, now)?;
    let asked = match asked {
        Asked::Units(ids) => {
            let mut once = Vec::new();
            for id in ids {
                if !once.contains(id) {
                    once.push(*id);
                }
            }
            once
        }
        Asked::EverythingQueued => rules
            .in_order
            .iter()
            .filter(|unit| unit.state == State::Queued)
            .map(|unit| unit.id)
            .collect(),
    };
    Ok(WhenShown(Tracker::new(store).when(&asked, &rules, now)?))
}

fn claim_rules(
    store: &mut Store,
    factory: &FactoryKnows<'_>,
    now: Timestamp,
) -> anyhow::Result<ClaimRules> {
    let none = BTreeMap::new();
    let expects = factory.expects.unwrap_or(&none);
    let mut expected = BTreeMap::new();
    for kind in tracker::queued_kinds(store.sql()?)? {
        let length = lane::expected_length_under(expects, store, &kind)?;
        expected.insert(kind, length);
    }
    let mut kinds_by_lane = BTreeMap::new();
    if let Some(run) = Runs::new(store).open_run()? {
        for lane in run.wanted_lanes() {
            let kind = match run.kind_of(lane) {
                None => factory.lane_kinds.first(),
                Some(name) => factory.lane_kinds.iter().find(|kind| kind.name() == name),
            };
            if let Some(kinds) = kind.and_then(lane::LaneKind::unit_kinds) {
                kinds_by_lane.insert(lane, kinds.to_vec());
            }
        }
    }
    let held_by_level = factory
        .levels
        .map(|of| of.held(store, now))
        .transpose()?
        .unwrap_or_default();
    Ok(ClaimRules {
        held_by_level,
        held_back: crate::issue_needs::held_back(&crate::issue_needs::issue_waits(
            store.state_dir(),
        )?),
        in_order: lane::in_lane_order(Tracker::new(store).list(None)?, factory.issue_kinds),
        kinds_by_lane,
        expected,
    })
}

fn local(at: Timestamp) -> String {
    at.to_zoned_datetime(TimeZone::system())
        .strftime("%a %-d %b %H:%M")
        .to_string()
}

fn stop(until: Option<Timestamp>) -> String {
    until.map_or_else(
        || String::from("the run stops"),
        |until| format!("the run stops claiming at {}", local(until)),
    )
}

fn counted(count: usize, one: &str) -> String {
    match count {
        1 => format!("1 {one}"),
        count => format!("{count} {one}s"),
    }
}

impl WhenShown {
    fn said(&self, foreseen: &Foreseen) -> String {
        match foreseen {
            Foreseen::By {
                half,
                nine_in_ten: Some(nine_in_ten),
            } => format!(
                "half would be done by {}, nine in ten by {}",
                local(*half),
                local(*nine_in_ten)
            ),
            Foreseen::By {
                half,
                nine_in_ten: None,
            } => format!(
                "half would be done by {}, but fewer than nine in ten would be claimed before {}",
                local(*half),
                stop(self.0.until)
            ),
            Foreseen::NotBeforeTheRunStops { until } => format!(
                "no time: fewer than half would be claimed before {}",
                stop(*until)
            ),
            Foreseen::TooLittleToGoBy { needed } => {
                format!("no time: too little to go by, since an estimate needs {needed} of them")
            }
            Foreseen::WaitsOn { on } => format!("no time: it waits on {}", on.join(" and ")),
            Foreseen::NoLaneTakesIt if self.0.lanes == 0 => {
                String::from("no time: no lane runs now")
            }
            Foreseen::NoLaneTakesIt => {
                String::from("no time: no lane running now takes its kind and labels")
            }
            Foreseen::AtRest { state: State::Done } => String::from("it is done"),
            Foreseen::AtRest {
                state: State::Dropped,
            } => String::from("it is dropped"),
            Foreseen::AtRest {
                state: State::Recalling,
            } => String::from("no time: it is being recalled"),
            Foreseen::AtRest {
                state: State::Parking | State::Dropping | State::Requeueing,
            } => String::from("no time: its attempt was called off and is being stopped"),
            Foreseen::AtRest { state } => {
                format!("no time: it is {state}, and waits on the operator to put it back")
            }
        }
    }

    fn line(&self, unit: &UnitForeseen) -> String {
        format!(
            "unit {} {:?}, by {} of kind {}: {}\n",
            unit.unit,
            unit.title,
            counted(unit.finished, "finished unit"),
            unit.kind,
            self.said(&unit.foreseen)
        )
    }
}

impl Render for WhenShown {
    fn human(&self) -> String {
        if self.0.units.is_empty() {
            return String::from("nothing is queued\n");
        }
        let mut text: String = self.0.units.iter().map(|unit| self.line(unit)).collect();
        if let Some(together) = &self.0.together {
            text.push_str(&format!(
                "all {} units with an estimate, taken together: {}\n",
                together.units,
                self.said(&together.foreseen)
            ));
        }
        if self
            .0
            .units
            .iter()
            .any(|unit| matches!(unit.foreseen, Foreseen::By { .. }))
        {
            if !self.0.played_at_every_kinds_length.is_empty() {
                text.push_str(&format!(
                    "too few units have finished of kind {}, so those in the queue are played at the lengths of every kind\n",
                    self.0.played_at_every_kinds_length.join(", ")
                ));
            }
            text.push_str(&format!(
                "These are estimates from how long earlier units took, over {} running now, not promises.\n",
                counted(self.0.lanes, "lane")
            ));
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};
    use store::Store;
    use tracker::{Runs, Tracker, Up};

    use super::{Asked, WhenShown, claim_rules, foreseen, local};
    use crate::commands::FactoryKnows;
    use crate::output::Render;

    fn at(minute: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + minute * 60).unwrap()
    }

    fn asked(store: &mut Store, asked: &Asked, lane_kinds: &[lane::LaneKind]) -> WhenShown {
        let factory = FactoryKnows {
            lane_kinds,
            ..FactoryKnows::default()
        };
        foreseen(store, asked, &factory, at(1000)).unwrap()
    }

    #[test]
    fn the_answer_states_its_sample_and_that_it_is_no_promise() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = crate::commands::open_a_store_of_a_test(
            &dir.path().join("state.db"),
            uuid::Uuid::from_u128(1),
        );
        for _ in 0..5 {
            let mut tracker = Tracker::new(&mut store);
            let id = tracker.add("done", "", "unit", at(0)).unwrap();
            let claim = tracker
                .claim("lane-1", SignedDuration::from_hours(1), at(0))
                .unwrap()
                .unwrap();
            tracker.finish(id, claim.attempt, "", at(30)).unwrap();
        }
        assert_eq!(
            asked(&mut store, &Asked::EverythingQueued, &[]).human(),
            "nothing is queued\n"
        );
        for kind in ["unit", "review"] {
            Tracker::new(&mut store)
                .add("next", "", kind, at(0))
                .unwrap();
        }
        let everything = asked(&mut store, &Asked::EverythingQueued, &[]).human();
        assert!(everything.contains("no lane runs now"), "{everything}");
        assert!(!everything.contains("promises"), "{everything}");
        Runs::new(&mut store)
            .up(
                &Up {
                    lanes: Some(1),
                    kinds: Some(vec![String::from("units")]),
                    ..Up::default()
                },
                at(1000),
            )
            .unwrap();
        let lane_kinds = [
            lane::LaneKind::queued("reviews", &["review"]),
            lane::LaneKind::queued("units", &["unit"]),
        ];
        let done_by = local(at(1030));
        assert_eq!(
            asked(&mut store, &Asked::EverythingQueued, &lane_kinds).human(),
            format!(
                "unit 6 \"next\", by 5 finished units of kind unit: half would be done by {done_by}, nine in ten by {done_by}\n\
                 unit 7 \"next\", by 0 finished units of kind review: no time: too little to go by, since an estimate needs 5 of them\n\
                 too few units have finished of kind review, so those in the queue are played at the lengths of every kind\n\
                 These are estimates from how long earlier units took, over 1 lane running now, not promises.\n"
            )
        );
        let reviews = [lane::LaneKind::queued("units", &["review"])];
        let unit = Asked::Units(vec![tracker::UnitId(6), tracker::UnitId(6)]);
        let shown = asked(&mut store, &unit, &reviews).human();
        assert_eq!(shown.lines().count(), 1, "{shown}");
        assert!(shown.contains("takes its kind and labels"), "{shown}");
    }

    #[test]
    fn the_levels_of_the_plan_reach_the_estimate() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = crate::commands::open_a_store_of_a_test(
            &dir.path().join("state.db"),
            uuid::Uuid::from_u128(1),
        );
        let slow = Tracker::new(&mut store)
            .add("next", "", "slow", at(0))
            .unwrap();
        let levels = crate::usage::Levels {
            plan: lane::Plan::Claude,
            usage_file: dir.path().join("usage.json"),
            pause_below: 8,
        };
        let window = lane::Window {
            used_percent: 80,
            resets_at: at(1200),
            refused: false,
        };
        let limits = lane::RateLimits {
            five_hour: Some(window),
            seven_day: None,
        };
        let now = at(1000);
        lane::take_reading(levels.plan, &levels.usage_file, &limits, now, now).unwrap();
        let level = tracker::NewSetting {
            worker: None,
            value: tracker::SettingValue::PauseBelow {
                percent: 50,
                provider: None,
            },
        };
        Runs::new(&mut store)
            .acting(&tracker::Acting::new("overseer-1", "a made-up reason").unwrap())
            .set(tracker::SetFor::Kind("slow"), &[level], now)
            .unwrap();
        let factory = FactoryKnows {
            levels: Some(&levels),
            ..FactoryKnows::default()
        };
        let held = claim_rules(&mut store, &factory, now)
            .unwrap()
            .held_by_level;
        assert_eq!(held.held_until(slow, "slow"), Some(at(1200)));
        assert_eq!(held.held_until(slow, "unit"), None);
    }
}

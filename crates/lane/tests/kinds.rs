#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::{Clock, Cx, LaneKind, Mode, Outcome, Programs, Stop, TakeFailed};
use support::Harness;
use tracker::{Outside, Runs, StopTime, Tracker, Unit, Up};

fn finishes(_: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::Finished {
        note: format!("finished {}", unit.title),
    })
}

fn one_item() -> LaneKind {
    LaneKind::new("items", |take| {
        take.claim_first([Outside::new(
            "elsewhere:1",
            "an item from elsewhere",
            "item",
        )])
    })
}

#[test]
fn a_kind_of_lane_claims_what_its_take_function_names_and_nothing_else() {
    let harness = Harness::new();
    Tracker::new(&mut harness.store())
        .add("a queued unit", "", "item", harness.clock.now())
        .unwrap();
    let programs = Programs::new().with("item", finishes);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.kind = Some(one_item());
    let settled = lane::work(&mut setup, &programs, Mode::UntilEmpty).unwrap();
    assert_eq!(settled.len(), 1, "{settled:?}");
    let units = Tracker::new(&mut harness.store()).list(None).unwrap();
    let keyed: Vec<(Option<&str>, String)> = units
        .iter()
        .map(|unit| (unit.key.as_deref(), unit.state.to_string()))
        .collect();
    assert_eq!(
        keyed,
        [
            (None, String::from("queued")),
            (Some("elsewhere:1"), String::from("done"))
        ]
    );
}

#[test]
fn an_outside_item_of_a_kind_not_expected_to_finish_before_the_stop_time_is_not_taken() {
    let harness = Harness::new();
    let run = Runs::new(&mut harness.store())
        .up(
            &Up {
                lanes: Some(1),
                until: StopTime::At(harness.clock.now() + SignedDuration::from_mins(30)),
                ..Up::default()
            },
            harness.clock.now(),
        )
        .unwrap()
        .run;
    let programs = Programs::new().with("item", finishes);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = String::from("lane-1");
    setup.settings.run = Some(run.id);
    setup.kind = Some(one_item());
    let settled = lane::work(&mut setup, &programs, Mode::UntilEmpty).unwrap();
    assert!(settled.is_empty(), "{settled:?}");
    assert!(
        Tracker::new(&mut harness.store())
            .list(None)
            .unwrap()
            .is_empty(),
        "an item that would not fit gets no row"
    );
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = String::from("lane-1");
    setup.settings.run = Some(run.id);
    setup
        .settings
        .expects
        .insert(String::from("item"), SignedDuration::from_mins(20));
    setup.kind = Some(one_item());
    let settled = lane::work(&mut setup, &programs, Mode::UntilEmpty).unwrap();
    assert_eq!(settled.len(), 1, "{settled:?}");
}

#[test]
fn a_take_that_fails_takes_nothing_and_a_lane_run_until_empty_stops() {
    let harness = Harness::new();
    let programs = Programs::new().with("item", finishes);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.kind = Some(LaneKind::new("unreachable", |_| {
        Err(TakeFailed::Tracker(String::from(
            "error connecting to the tracker",
        )))
    }));
    let settled = lane::work(&mut setup, &programs, Mode::UntilEmpty).unwrap();
    assert!(settled.is_empty(), "{settled:?}");
}

#[test]
fn an_item_the_lanes_labels_would_refuse_stops_the_lane_naming_the_fix() {
    let harness = Harness::new();
    let programs = Programs::new().with("item", finishes);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.labels = tracker::LabelFilter::only(["mine"]);
    setup.kind = Some(one_item());
    let stopped = lane::work(&mut setup, &programs, Mode::UntilEmpty).unwrap_err();
    assert!(
        stopped
            .to_string()
            .contains("give its Outside a label the lane takes"),
        "{stopped}"
    );
    assert!(
        Tracker::new(&mut harness.store())
            .list(None)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_kind_of_lane_for_some_kinds_of_queued_unit_leaves_every_other_kind_queued() {
    let harness = Harness::new();
    let now = harness.clock.now();
    for (title, kind) in [
        ("other work", "issue"),
        ("one", "item"),
        ("two", "item"),
        ("three", "sum of items"),
    ] {
        Tracker::new(&mut harness.store())
            .add(title, "", kind, now)
            .unwrap();
    }
    let programs = Programs::new()
        .with("item", finishes)
        .with("sum of items", finishes)
        .with("issue", finishes);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.kind = Some(LaneKind::queued("items", &["item", "sum of items"]));
    let settled = lane::work(&mut setup, &programs, Mode::UntilEmpty).unwrap();
    assert_eq!(settled.len(), 3, "{settled:?}");
    let units = Tracker::new(&mut harness.store()).list(None).unwrap();
    let states: Vec<(&str, String)> = units
        .iter()
        .map(|unit| (unit.title.as_str(), unit.state.to_string()))
        .collect();
    for left in [
        ("other work", "queued"),
        ("one", "done"),
        ("two", "done"),
        ("three", "done"),
    ] {
        assert!(
            states.contains(&(left.0, String::from(left.1))),
            "{states:?}"
        );
    }
}

#[test]
fn while_claims_are_held_a_kind_of_lane_that_takes_from_elsewhere_takes_nothing_new() {
    let harness = Harness::new();
    let mut store = harness.store();
    let now = harness.clock.now();
    let awaited = Tracker::new(&mut store)
        .add("fold the copies", "", "item", now)
        .unwrap();
    Tracker::new(&mut store)
        .add_unit(
            &tracker::NewUnit {
                title: "use the folded copies",
                kind: "waits",
                priority: 1,
                payload: Some(&serde_json::json!(awaited.0)),
                ..tracker::NewUnit::default()
            },
            now,
        )
        .unwrap();
    let programs = Programs::new()
        .with("item", finishes)
        .with("waits", |cx, unit| {
            let on = tracker::On::Unit(tracker::UnitId(unit.payload()?));
            cx.workspace()?;
            cx.wait_on(lane::Wait::on(vec![on]))?;
            finishes(cx, unit)
        });
    let mut setup = harness.setup(&mut store, &harness.worker);
    lane::work(&mut setup, &programs, Mode::Once).unwrap();
    let give_up_at = now + SignedDuration::from_hours(1);
    let hold =
        lane::ClaimHold::begin(&harness.state_dir, "a move", give_up_at, &*harness.clock).unwrap();
    setup.kind = Some(one_item());
    assert!(
        lane::work(&mut setup, &programs, Mode::Once)
            .unwrap()
            .is_empty(),
        "an item no unit in flight waits for is left where it is"
    );
    drop(hold);
    assert_eq!(
        lane::work(&mut setup, &programs, Mode::Once).unwrap().len(),
        1
    );
}

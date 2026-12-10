#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::atomic::{AtomicU32, Ordering};

use jiff::{SignedDuration, Timestamp};
use lane::{Clock, Cx, Mode, Outcome, Programs, Stop, Wait};
use machines::unit::State;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use store::Store;
use support::Harness;
use tracker::{NewUnit, On, Probe, ProbeFn, Probes, Tracker, UnitId};

const POLL: SignedDuration = SignedDuration::from_mins(1);
const EVERY: SignedDuration = SignedDuration::from_mins(2);

#[derive(Debug, Default, Serialize, Deserialize)]
struct Plan {
    on: Vec<On>,
}

fn waiter(cx: &mut Cx<'_>, unit: &tracker::Unit) -> Result<Outcome, Stop> {
    let plan: Plan = unit.payload()?;
    let woke = cx.wait_on(Wait::on(plan.on))?;
    Ok(Outcome::Finished {
        note: json!({ "woke": woke }).to_string(),
    })
}

fn files_a_child_needing_a_typo(cx: &mut Cx<'_>, _: &tracker::Unit) -> Result<Outcome, Stop> {
    cx.add_unit(
        "later",
        &NewUnit {
            title: "use the fix",
            kind: "finisher",
            needs: &[probe("upstream-fixd", "bug-12")],
            ..NewUnit::default()
        },
    )?;
    Ok(Outcome::Finished {
        note: String::from("filed"),
    })
}

fn finisher(_: &mut Cx<'_>, _: &tracker::Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::Finished {
        note: String::from("nothing to do"),
    })
}

fn add(harness: &Harness, title: &str, kind: &str, plan: &Plan, needs: &[On]) -> UnitId {
    let payload = serde_json::to_value(plan).unwrap();
    Tracker::new(&mut harness.store())
        .add_unit(
            &NewUnit {
                title,
                kind,
                needs,
                payload: Some(&payload),
                ..NewUnit::default()
            },
            harness.clock.now(),
        )
        .unwrap()
}

fn probe(name: &str, arg: &str) -> On {
    On::Probe {
        name: name.to_owned(),
        arg: arg.to_owned(),
    }
}

fn work(harness: &Harness, probes: &[Probe]) -> Vec<lane::Settled> {
    let clock = harness.clock.clone();
    let run_probes = |store: &mut Store| {
        Probes::new(store).run_due(probes, &|| clock.now()).unwrap();
    };
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.poll = POLL;
    setup.settings.probes = probes.iter().map(|probe| probe.name.clone()).collect();
    setup.between_polls = Some(&run_probes);
    lane::work(
        &mut setup,
        &Programs::new()
            .with("waiter", waiter)
            .with("finisher", finisher)
            .with("files", files_a_child_needing_a_typo),
        Mode::UntilEmpty,
    )
    .unwrap()
}

fn registered(name: &str, check: ProbeFn) -> Vec<Probe> {
    vec![Probe {
        name: name.to_owned(),
        every: EVERY,
        check,
    }]
}

fn unit(harness: &Harness, id: UnitId) -> tracker::Unit {
    Tracker::new(&mut harness.store()).show(id).unwrap().0
}

fn finished_note(harness: &Harness, id: UnitId) -> Value {
    let note: String = harness
        .sql()
        .query_row(
            "SELECT note FROM transition WHERE machine = 'unit' AND subject = ?1 AND event = 'finish'",
            [id.0],
            |row| row.get(0),
        )
        .unwrap();
    serde_json::from_str(note.strip_prefix("finished: ").unwrap()).unwrap()
}

fn event_at(harness: &Harness, id: UnitId, event: &str) -> Timestamp {
    let ms: i64 = harness
        .sql()
        .query_row(
            "SELECT at FROM transition WHERE machine = 'unit' AND subject = ?1 AND event = ?2 ORDER BY id LIMIT 1",
            rusqlite::params![id.0, event],
            |row| row.get(0),
        )
        .unwrap();
    Timestamp::from_millisecond(ms).unwrap()
}

static RELEASED_ASKED: AtomicU32 = AtomicU32::new(0);

fn released_on_the_third_look(_: &str) -> Result<Option<String>, String> {
    match RELEASED_ASKED.fetch_add(1, Ordering::SeqCst) {
        0 | 1 => Ok(None),
        _ => Ok(Some(String::from("2.0.1 is out"))),
    }
}

#[test]
fn one_lane_polls_a_unit_needing_a_probe_runs_the_probe_between_polls_and_claims_it_once_met() {
    let harness = Harness::new();
    let started = harness.clock.now();
    let blocked = add(
        &harness,
        "use foo 2",
        "finisher",
        &Plan::default(),
        &[probe("released", "foo@2.0")],
    );
    let settled = work(
        &harness,
        &registered("released", released_on_the_third_look),
    );
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert_eq!(unit(&harness, blocked).state, State::Done);
    assert_eq!(
        RELEASED_ASKED.load(Ordering::SeqCst),
        3,
        "a met probe is not run again"
    );
    assert_eq!(
        event_at(&harness, blocked, "claim").duration_since(started),
        EVERY * 2 + POLL,
        "the probe is asked every two minutes, says met on its third look, and the unit is claimed on the next poll"
    );
}

static FIXED_ASKED: AtomicU32 = AtomicU32::new(0);

fn fixed_upstream(arg: &str) -> Result<Option<String>, String> {
    assert_eq!(arg, "bug-12");
    match FIXED_ASKED.fetch_add(1, Ordering::SeqCst) {
        0 => Err(String::from("the tracker is down")),
        _ => Ok(Some(String::from("fixed in 3.1"))),
    }
}

#[test]
fn a_unit_waiting_mid_run_on_a_probe_lets_go_of_its_lane_and_resumes_once_the_probe_is_met() {
    let harness = Harness::new();
    let waiting = add(
        &harness,
        "move to the fixed release",
        "waiter",
        &Plan {
            on: vec![probe("upstream-fixed", "bug-12")],
        },
        &[],
    );
    let settled = work(&harness, &registered("upstream-fixed", fixed_upstream));
    assert_eq!(
        settled.len(),
        2,
        "suspended once, then resumed: {settled:?}"
    );
    let done = unit(&harness, waiting);
    assert_eq!((done.state, done.attempt), (State::Done, 1));
    let note = finished_note(&harness, waiting);
    assert_eq!(
        note["woke"]["things"][0]["on"],
        json!({"probe": {"name": "upstream-fixed", "arg": "bug-12"}})
    );
    assert_eq!(note["woke"]["things"][0]["stands"], "probe_met");
    assert_eq!(note["woke"]["things"][0]["detail"], "fixed in 3.1");
    assert_eq!(FIXED_ASKED.load(Ordering::SeqCst), 2);
}

#[test]
fn a_unit_waiting_mid_run_on_a_time_resumes_at_that_time() {
    let harness = Harness::new();
    let tonight = harness.clock.now() + SignedDuration::from_mins(10);
    let waiting = add(
        &harness,
        "score the nightly build",
        "waiter",
        &Plan {
            on: vec![On::Time(tonight)],
        },
        &[],
    );
    let settled = work(&harness, &[]);
    assert_eq!(settled.len(), 2, "{settled:?}");
    assert_eq!(unit(&harness, waiting).state, State::Done);
    assert_eq!(event_at(&harness, waiting, "resume"), tonight);
    assert_eq!(
        finished_note(&harness, waiting)["woke"]["things"][0]["stands"],
        "time_came"
    );
}

#[test]
fn a_unit_needing_a_time_is_claimed_at_that_time() {
    let harness = Harness::new();
    let tonight = harness.clock.now() + SignedDuration::from_mins(5);
    let later = add(
        &harness,
        "score the nightly build",
        "finisher",
        &Plan::default(),
        &[On::Time(tonight)],
    );
    let settled = work(&harness, &[]);
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert_eq!(event_at(&harness, later, "claim"), tonight);
}

fn never(_: &str) -> Result<Option<String>, String> {
    Ok(None)
}

#[test]
fn a_wait_on_a_probe_no_probe_is_registered_under_is_refused_naming_the_registered_ones() {
    let harness = Harness::new();
    let refused = add(
        &harness,
        "wait on a typo",
        "waiter",
        &Plan {
            on: vec![probe("upstream-fixd", "bug-12")],
        },
        &[],
    );
    work(&harness, &registered("upstream-fixed", never));
    let stuck = unit(&harness, refused);
    assert_eq!(stuck.state, State::Stuck);
    let note: String = harness
        .sql()
        .query_row(
            "SELECT note FROM transition WHERE machine = 'unit' AND subject = ?1 ORDER BY id DESC LIMIT 1",
            [refused.0],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        note.contains(
            "no probe is registered under the name upstream-fixd: this factory registers upstream-fixed"
        ),
        "{note}"
    );
}

#[test]
fn a_child_filed_needing_a_probe_no_probe_is_registered_under_is_refused() {
    let harness = Harness::new();
    let parent = add(
        &harness,
        "file the follow-up",
        "files",
        &Plan::default(),
        &[],
    );
    work(&harness, &registered("upstream-fixed", never));
    assert_eq!(unit(&harness, parent).state, State::Stuck);
    let filed: i64 = harness
        .sql()
        .query_row("SELECT count(*) FROM unit", [], |row| row.get(0))
        .unwrap();
    assert_eq!(filed, 1, "no child was filed");
}

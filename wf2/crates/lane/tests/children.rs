#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;

use jiff::SignedDuration;
use lane::{Clock, Cx, Mode, Outcome, Programs, Stop, Wait};
use machines::unit::State;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use support::{Harness, captured};
use tracker::{Ensured, NewUnit, On, Tracker, UnitId};

#[derive(Debug, Default, Serialize, Deserialize)]
struct Family {
    children: Vec<Kid>,
    #[serde(default)]
    stalled: bool,
    #[serde(default)]
    hand_back_after_the_first: bool,
    #[serde(default)]
    payload_by_attempt: bool,
    #[serde(default)]
    kind_by_attempt: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Kid {
    key: String,
    kind: String,
    #[serde(default)]
    after: Vec<String>,
    #[serde(default)]
    needs_its_parent: bool,
    #[serde(default)]
    priority: i64,
}

fn kid(key: &str, kind: &str) -> Kid {
    Kid {
        key: key.to_owned(),
        kind: kind.to_owned(),
        ..Kid::default()
    }
}

fn parent(cx: &mut Cx<'_>, unit: &tracker::Unit) -> Result<Outcome, Stop> {
    let family: Family = unit.payload()?;
    let mut filed: BTreeMap<String, UnitId> = BTreeMap::new();
    let mut order = Vec::new();
    for kid in &family.children {
        let mut needs: Vec<On> = kid.after.iter().map(|key| On::Unit(filed[key])).collect();
        if kid.needs_its_parent {
            needs.push(On::Unit(cx.unit()));
        }
        let payload = if family.payload_by_attempt {
            json!({ "attempt": cx.attempt() })
        } else {
            json!({ "part": kid.key })
        };
        let kind = if family.kind_by_attempt && cx.attempt() > 1 {
            "sticker"
        } else {
            kid.kind.as_str()
        };
        let id = cx.add_unit(
            &kid.key,
            &NewUnit {
                title: &format!("part {}", kid.key),
                kind,
                needs: &needs,
                payload: Some(&payload),
                priority: kid.priority,
                ..NewUnit::default()
            },
        )?;
        filed.insert(kid.key.clone(), id);
        order.push(On::Unit(id));
    }
    let woke = cx.wait_on(Wait {
        on: order.clone(),
        wake_on_stalled: family.stalled,
        give_up_after: None,
    })?;
    if family.hand_back_after_the_first && cx.attempt() == 1 {
        return Ok(Outcome::HandedBack {
            why: String::from("once more, from the top"),
        });
    }
    let all = cx.wait_for_all(order)?;
    Ok(Outcome::Finished {
        note: json!({ "woke": woke, "all": all, "filed": filed }).to_string(),
    })
}

fn finisher(_: &mut Cx<'_>, unit: &tracker::Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::Finished {
        note: format!("wrote {}", unit.title),
    })
}

fn sticker(_: &mut Cx<'_>, _: &tracker::Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::Cant {
        why: String::from("no api"),
    })
}

fn flaky(cx: &mut Cx<'_>, unit: &tracker::Unit) -> Result<Outcome, Stop> {
    if cx.attempt() == 1 {
        return sticker(cx, unit);
    }
    finisher(cx, unit)
}

fn programs() -> Programs {
    Programs::new()
        .with("parent", parent)
        .with("finisher", finisher)
        .with("sticker", sticker)
        .with("flaky", flaky)
}

fn add_parent(harness: &Harness, family: &Family) -> UnitId {
    let payload = serde_json::to_value(family).unwrap();
    Tracker::new(&mut harness.store())
        .add_unit(
            &NewUnit {
                title: "the whole",
                kind: "parent",
                payload: Some(&payload),
                ..NewUnit::default()
            },
            harness.clock.now(),
        )
        .unwrap()
}

fn work(harness: &Harness, mode: Mode) -> Vec<lane::Settled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.poll = SignedDuration::from_mins(1);
    lane::work(&mut setup, &programs(), mode).unwrap()
}

fn state(harness: &Harness, id: UnitId) -> (State, u32) {
    let unit = Tracker::new(&mut harness.store()).show(id).unwrap().0;
    (unit.state, unit.attempt)
}

fn units(harness: &Harness) -> i64 {
    harness
        .sql()
        .query_row("SELECT count(*) FROM unit", [], |row| row.get(0))
        .unwrap()
}

fn events(harness: &Harness) -> Vec<(i64, String)> {
    harness
        .sql()
        .prepare("SELECT subject, event FROM transition WHERE machine = 'unit' ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn finished(harness: &Harness, id: UnitId) -> Value {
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

fn last_note(harness: &Harness, id: UnitId) -> String {
    harness
        .sql()
        .query_row(
            "SELECT note FROM transition WHERE machine = 'unit' AND subject = ?1 ORDER BY id DESC LIMIT 1",
            [id.0],
            |row| row.get(0),
        )
        .unwrap()
}

fn child_rows(harness: &Harness) -> Vec<(i64, i64, String, i64)> {
    harness
        .sql()
        .prepare("SELECT parent, unit, key, attempt FROM child ORDER BY effect")
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn with_one_lane_a_parent_and_its_three_children_all_finish() {
    let harness = Harness::new();
    let whole = add_parent(
        &harness,
        &Family {
            children: vec![
                kid("a", "finisher"),
                kid("b", "finisher"),
                kid("c", "finisher"),
            ],
            ..Family::default()
        },
    );
    let settled = work(&harness, Mode::UntilEmpty);
    assert_eq!(units(&harness), 4);
    for id in 1..=4 {
        assert_eq!(state(&harness, UnitId(id)), (State::Done, 1), "unit {id}");
    }
    let names: Vec<&str> = settled.iter().map(lane::Settled::outcome_name).collect();
    assert_eq!(
        names,
        [
            "suspended",
            "finished",
            "suspended",
            "finished",
            "suspended",
            "finished",
            "finished"
        ],
        "the parent holds no lane while it waits: it lets go after filing, after the first child and after the second"
    );
    let note = finished(&harness, whole);
    assert_eq!(note["filed"], json!({ "a": 2, "b": 3, "c": 4 }));
    assert_eq!(note["all"].as_array().unwrap().len(), 3);
    assert_eq!(
        child_rows(&harness),
        [
            (1, 2, String::from("a"), 1),
            (1, 3, String::from("b"), 1),
            (1, 4, String::from("c"), 1),
        ]
    );
    let keys: Vec<Option<String>> = (2..=4)
        .map(|id| {
            Tracker::new(&mut harness.store())
                .show(UnitId(id))
                .unwrap()
                .0
                .key
        })
        .collect();
    assert_eq!(
        keys,
        [None, None, None],
        "a child's key lives in its parent's step row only"
    );
}

#[test]
fn a_replayed_add_unit_returns_the_same_child_and_files_none() {
    let harness = Harness::new();
    let whole = add_parent(
        &harness,
        &Family {
            children: vec![kid("a", "finisher"), kid("b", "finisher")],
            ..Family::default()
        },
    );
    let (_, logs) = captured(|| work(&harness, Mode::UntilEmpty));
    assert_eq!(units(&harness), 3);
    assert_eq!(state(&harness, whole), (State::Done, 1));
    let replayed = logs
        .named("step.replayed")
        .into_iter()
        .filter(|fields| fields["kind"] == "add_unit")
        .count();
    assert_eq!(
        replayed, 4,
        "each resume replays both add_unit steps from the journal"
    );
    assert_eq!(logs.named("unit.filed").len(), 2);
    assert_eq!(logs.named("unit.found_again").len(), 0);
    let kinds: Vec<(i64, String, bool)> = support::effects(&harness)
        .into_iter()
        .filter(|(_, _, kind, _)| kind != "wait")
        .map(|(attempt, _, kind, finished)| (attempt, kind, finished))
        .collect();
    assert_eq!(
        kinds,
        [
            (1, String::from("add_unit"), true),
            (1, String::from("add_unit"), true),
        ]
    );
}

#[test]
fn a_parents_second_attempt_is_handed_its_first_attempts_children_by_key_and_files_none() {
    let harness = Harness::new();
    let whole = add_parent(
        &harness,
        &Family {
            children: vec![kid("a", "finisher"), kid("b", "finisher")],
            hand_back_after_the_first: true,
            ..Family::default()
        },
    );
    let (_, logs) = captured(|| work(&harness, Mode::UntilEmpty));
    assert_eq!(units(&harness), 3, "no child was filed twice");
    assert_eq!(state(&harness, whole), (State::Done, 2));
    let found: Vec<(String, String)> = logs
        .named("unit.found_again")
        .into_iter()
        .map(|fields| (fields["key"].clone(), fields["state"].clone()))
        .collect();
    assert_eq!(
        found,
        [
            (String::from("a"), String::from("done")),
            (String::from("b"), String::from("queued")),
        ],
        "the second attempt is handed the child already done too"
    );
    assert_eq!(
        child_rows(&harness),
        [(1, 2, String::from("a"), 1), (1, 3, String::from("b"), 1)],
        "which unit filed which is read from the step that filed each child"
    );
    assert_eq!(
        finished(&harness, whole)["filed"],
        json!({ "a": 2, "b": 3 })
    );
}

#[test]
fn the_same_key_with_another_payload_stops_the_parent_and_names_the_key() {
    let harness = Harness::new();
    let whole = add_parent(
        &harness,
        &Family {
            children: vec![kid("a", "finisher")],
            hand_back_after_the_first: true,
            payload_by_attempt: true,
            ..Family::default()
        },
    );
    let settled = work(&harness, Mode::UntilEmpty);
    assert_eq!(state(&harness, whole).0, State::Stuck);
    assert_eq!(units(&harness), 2);
    assert_eq!(settled.last().unwrap().outcome_name(), "child_refused");
    assert_eq!(
        last_note(&harness, whole),
        "the child under key \"a\" was refused: unit 1 filed unit 2 \"part a\" under key \"a\" as kind finisher with payload {\"attempt\":1}, and now asks for kind finisher with payload {\"attempt\":2}: different work wants a new key"
    );
}

#[test]
fn the_same_key_with_another_kind_stops_the_parent_and_names_the_key() {
    let harness = Harness::new();
    let whole = add_parent(
        &harness,
        &Family {
            children: vec![kid("a", "finisher")],
            hand_back_after_the_first: true,
            kind_by_attempt: true,
            ..Family::default()
        },
    );
    work(&harness, Mode::UntilEmpty);
    assert_eq!(state(&harness, whole).0, State::Stuck);
    assert_eq!(units(&harness), 2);
    assert_eq!(
        last_note(&harness, whole),
        "the child under key \"a\" was refused: unit 1 filed unit 2 \"part a\" under key \"a\" as kind finisher with payload {\"part\":\"a\"}, and now asks for kind sticker with payload {\"part\":\"a\"}: different work wants a new key"
    );
}

#[test]
fn a_child_that_needs_a_sibling_is_claimed_only_after_it() {
    let harness = Harness::new();
    add_parent(
        &harness,
        &Family {
            children: vec![
                kid("first", "finisher"),
                Kid {
                    after: vec![String::from("first")],
                    priority: 9,
                    ..kid("then", "finisher")
                },
            ],
            ..Family::default()
        },
    );
    work(&harness, Mode::UntilEmpty);
    let claims: Vec<i64> = events(&harness)
        .into_iter()
        .filter(|(_, event)| event == "claim")
        .map(|(subject, _)| subject)
        .collect();
    assert_eq!(
        claims,
        [1, 2, 3],
        "the child of higher priority waits for the sibling it needs"
    );
    for id in 1..=3 {
        assert_eq!(state(&harness, UnitId(id)), (State::Done, 1));
    }
}

#[test]
fn a_child_that_needs_its_parent_is_refused_as_a_circle() {
    let harness = Harness::new();
    let whole = add_parent(
        &harness,
        &Family {
            children: vec![Kid {
                needs_its_parent: true,
                ..kid("a", "finisher")
            }],
            ..Family::default()
        },
    );
    work(&harness, Mode::UntilEmpty);
    assert_eq!(state(&harness, whole).0, State::Stuck);
    assert_eq!(units(&harness), 1, "the refused child was not filed");
    assert_eq!(
        last_note(&harness, whole),
        "the child under key \"a\" was refused: the child unit 1 files under key \"a\" cannot need unit 1: that reaches its parent (unit 1 \"the whole\"), and a parent waits on its children, so neither could ever end"
    );
}

#[test]
fn a_unit_that_needs_the_unit_that_filed_it_is_refused_as_a_circle() {
    let harness = Harness::new();
    add_parent(
        &harness,
        &Family {
            children: vec![kid("a", "sticker")],
            ..Family::default()
        },
    );
    work(&harness, Mode::UntilEmpty);
    let refused = Tracker::new(&mut harness.store())
        .need(UnitId(2), &On::Unit(UnitId(1)), harness.clock.now())
        .unwrap_err();
    assert_eq!(
        refused.to_string(),
        "unit 2 \"part a\" cannot need unit 1 \"the whole\": unit 1 already needs, waits on or filed unit 2, directly or through other units, so neither could ever start"
    );
    let now = harness.clock.now();
    let mut store = harness.store();
    let mut tracker = Tracker::new(&mut store);
    let grandchild = tracker.add("a later part", "", "finisher", now).unwrap();
    tracker.need(UnitId(2), &On::Unit(grandchild), now).unwrap();
    let refused = tracker
        .need(grandchild, &On::Unit(UnitId(1)), now)
        .unwrap_err();
    assert!(
        refused.to_string().contains("so neither could ever start"),
        "{refused}"
    );
}

#[test]
fn a_planners_ensure_under_a_childs_key_adds_its_own_unit() {
    let harness = Harness::new();
    add_parent(
        &harness,
        &Family {
            children: vec![kid("a", "sticker")],
            ..Family::default()
        },
    );
    work(&harness, Mode::UntilEmpty);
    let ensured = Tracker::new(&mut harness.store())
        .ensure(
            "a",
            &NewUnit {
                title: "the planner's own a",
                kind: "finisher",
                ..NewUnit::default()
            },
            harness.clock.now(),
        )
        .unwrap();
    assert_eq!(ensured, Ensured::Added(UnitId(3)));
}

#[test]
fn a_parent_that_asks_to_hear_of_a_stuck_child_is_told_which_and_why_then_carries_on_once_it_is_done()
 {
    let harness = Harness::new();
    let whole = add_parent(
        &harness,
        &Family {
            children: vec![kid("b", "flaky"), kid("a", "finisher")],
            stalled: true,
            ..Family::default()
        },
    );
    work(&harness, Mode::UntilEmpty);
    assert_eq!(state(&harness, UnitId(2)).0, State::Stuck);
    assert_eq!(
        state(&harness, whole),
        (State::Waiting, 1),
        "woken by the stuck child, it waits again without the flag"
    );
    let wait = Tracker::new(&mut harness.store())
        .wait_of(whole, harness.clock.now())
        .unwrap()
        .unwrap();
    assert!(!wait.wake_on_stalled);
    let owner: Vec<String> = wait
        .only_the_owner_moves()
        .unwrap()
        .iter()
        .map(|thing| thing.for_the_owner())
        .collect();
    assert_eq!(owner, ["unit 2 \"part b\" is stuck: can't: no api"]);
    Tracker::new(&mut harness.store())
        .requeue(UnitId(2), "try again", harness.clock.now())
        .unwrap();
    work(&harness, Mode::UntilEmpty);
    assert_eq!(state(&harness, UnitId(2)), (State::Done, 2));
    assert_eq!(state(&harness, whole), (State::Done, 1));
    let note = finished(&harness, whole);
    let woke: Vec<(&str, &str)> = note["woke"]["things"]
        .as_array()
        .unwrap()
        .iter()
        .map(|thing| {
            (
                thing["stands"].as_str().unwrap(),
                thing["note"].as_str().unwrap_or(""),
            )
        })
        .collect();
    let stalled: Vec<(Value, &str)> = note["woke"]["things"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|thing| thing["stands"] == "stalled")
        .map(|thing| (thing["on"].clone(), thing["note"].as_str().unwrap()))
        .collect();
    assert_eq!(
        stalled,
        [(json!({ "unit": 2 }), "can't: no api")],
        "the first wake says which child stalled and why: {woke:?}"
    );
    let all: Vec<(Value, &str)> = note["all"]
        .as_array()
        .unwrap()
        .iter()
        .map(|thing| (thing["on"].clone(), thing["stands"].as_str().unwrap()))
        .collect();
    assert_eq!(
        all,
        [
            (json!({ "unit": 3 }), "done"),
            (json!({ "unit": 2 }), "done")
        ]
    );
}

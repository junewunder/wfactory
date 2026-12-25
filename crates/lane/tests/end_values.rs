#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind, panic_any};

use lane::{
    Clock, Cx, DEEPEST_END_VALUE_LEVELS, EndValue, LARGEST_END_VALUE_BYTES, Mode, Outcome,
    Programs, Stop, ValueMisfit,
};
use machines::unit::State;
use serde::{Deserialize, Serialize};
use support::{CRASH, Harness, captured, journaled_without, quiet_crashes};
use tracker::{NewUnit, On, Stands, Tracker, UnitId, WAIT_STEP};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Finding {
    file: String,
    ratio: f64,
    grade: Grade,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
enum Grade {
    Clean,
    Broken { lines: Vec<u32> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Nested(Vec<Nested>);

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
enum Ends {
    Findings,
    Null,
    NoValue,
    GradesOfAnotherShape,
    TextOf { bytes: usize },
    NestedLists { levels: usize },
    FindingsOnlyOnTheFirstAttempt,
}

#[derive(Debug, Clone, PartialEq)]
enum Read {
    Findings(Vec<Finding>),
    Nested(Nested),
    Null,
    NoValue,
}

thread_local! {
    static READ: RefCell<Vec<Vec<Read>>> = const { RefCell::new(Vec::new()) };
    static KILLED_ONCE_IT_READ: Cell<bool> = const { Cell::new(false) };
}

fn findings() -> Vec<Finding> {
    vec![
        Finding {
            file: String::from("lamp.rs"),
            ratio: 0.1 + 0.2,
            grade: Grade::Clean,
        },
        Finding {
            file: String::from("desk.rs"),
            ratio: 1.0 / 3.0,
            grade: Grade::Broken { lines: vec![3, 7] },
        },
    ]
}

fn nested(levels: usize) -> Nested {
    (1..levels).fold(Nested(Vec::new()), |inside, _| Nested(vec![inside]))
}

fn child(cx: &mut Cx<'_>, unit: &tracker::Unit) -> Result<Outcome, Stop> {
    Ok(match unit.payload()? {
        Ends::Findings => Outcome::finished_with("looked", &findings())?,
        Ends::Null => Outcome::finished_with("looked", &None::<u32>)?,
        Ends::NoValue => Outcome::finished("looked"),
        Ends::GradesOfAnotherShape => Outcome::finished_with(
            "looked",
            &serde_json::json!([{ "file": "lamp.rs", "ratio": 1.0, "grade": 4 }]),
        )?,
        Ends::TextOf { bytes } => {
            Outcome::finished_with("looked", &"x".repeat(bytes - "\"\"".len()))?
        }
        Ends::NestedLists { levels } => Outcome::finished_with("looked", &nested(levels))?,
        Ends::FindingsOnlyOnTheFirstAttempt if cx.attempt() == 1 => {
            Outcome::finished_with("looked", &findings())?
        }
        Ends::FindingsOnlyOnTheFirstAttempt => Outcome::finished("looked"),
    })
}

fn read(stands: &Stands) -> Result<Read, ValueMisfit> {
    let Stands::Done { value, .. } = stands else {
        panic!("the child is done: {stands:?}");
    };
    let Some(value) = value else {
        return Ok(Read::NoValue);
    };
    Ok(match value.read::<Option<Vec<Finding>>>()? {
        Some(findings) => Read::Findings(findings),
        None => Read::Null,
    })
}

fn read_nested(stands: &Stands) -> Result<Read, ValueMisfit> {
    let Stands::Done {
        value: Some(value), ..
    } = stands
    else {
        panic!("the child is done with a value: {stands:?}");
    };
    value.read().map(Read::Nested)
}

fn parent(cx: &mut Cx<'_>, unit: &tracker::Unit) -> Result<Outcome, Stop> {
    read_children(cx, unit, read)
}

fn parent_of_nested(cx: &mut Cx<'_>, unit: &tracker::Unit) -> Result<Outcome, Stop> {
    read_children(cx, unit, read_nested)
}

fn read_children(
    cx: &mut Cx<'_>,
    unit: &tracker::Unit,
    read: fn(&Stands) -> Result<Read, ValueMisfit>,
) -> Result<Outcome, Stop> {
    let children: Vec<Ends> = unit.payload()?;
    let mut filed = Vec::new();
    for (place, ends) in children.iter().enumerate() {
        let payload = serde_json::to_value(ends).unwrap();
        filed.push(On::Unit(cx.add_unit(
            &format!("part {place}"),
            &NewUnit {
                title: &format!("part {place}"),
                kind: "child",
                payload: Some(&payload),
                ..NewUnit::default()
            },
        )?));
    }
    let heard = cx.wait_for_all(filed)?;
    let values = heard
        .iter()
        .map(|child| read(&child.stands))
        .collect::<Result<Vec<_>, _>>()?;
    READ.with_borrow_mut(|read| read.push(values));
    if KILLED_ONCE_IT_READ.take() {
        panic_any(CRASH);
    }
    Ok(Outcome::finished("read them all"))
}

fn add_parent(harness: &Harness, children: &[Ends]) -> UnitId {
    add(harness, "parent", &children)
}

fn add(harness: &Harness, kind: &str, payload: &impl Serialize) -> UnitId {
    let payload = serde_json::to_value(payload).unwrap();
    Tracker::new(&mut harness.store())
        .add_unit(
            &NewUnit {
                title: "the whole",
                kind,
                payload: Some(&payload),
                ..NewUnit::default()
            },
            harness.clock.now(),
        )
        .unwrap()
}

fn work(harness: &Harness) {
    lane::work(
        &mut harness.setup(&mut harness.store(), &harness.worker),
        &Programs::new()
            .with("parent", parent)
            .with("parent of nested", parent_of_nested)
            .with("child", child),
        Mode::UntilEmpty,
    )
    .unwrap();
}

fn killed_once_it_read(harness: &Harness) {
    quiet_crashes();
    KILLED_ONCE_IT_READ.set(true);
    catch_unwind(AssertUnwindSafe(|| work(harness))).unwrap_err();
}

fn stands(harness: &Harness, id: UnitId) -> (State, String) {
    let (unit, moves) = Tracker::new(&mut harness.store()).show(id).unwrap();
    (unit.state, moves.last().unwrap().note.clone())
}

fn attempt_that_ended(harness: &Harness, id: UnitId) -> u32 {
    let (_, moves) = Tracker::new(&mut harness.store()).show(id).unwrap();
    moves.last().unwrap().attempt
}

#[test]
fn a_parent_reads_each_childs_value_and_the_same_after_a_kill_and_replay() {
    let harness = Harness::new();
    let whole = add_parent(&harness, &[Ends::Findings, Ends::Null, Ends::NoValue]);
    killed_once_it_read(&harness);
    assert_eq!(stands(&harness, whole).0, State::Claimed);
    work(&harness);
    assert_eq!(stands(&harness, whole).0, State::Done);
    assert_eq!(attempt_that_ended(&harness, whole), 1);
    let each = vec![Read::Findings(findings()), Read::Null, Read::NoValue];
    assert_eq!(READ.take(), [each.clone(), each]);
}

#[test]
fn a_journal_from_before_values_replays_and_its_children_have_none() {
    let harness = Harness::new();
    let whole = add_parent(&harness, &[Ends::Findings]);
    killed_once_it_read(&harness);
    assert_eq!(
        journaled_without(&harness, WAIT_STEP, "$.things[0].value"),
        1
    );
    work(&harness);
    assert_eq!(stands(&harness, whole).0, State::Done);
    assert_eq!(
        READ.take(),
        [vec![Read::Findings(findings())], vec![Read::NoValue]]
    );
}

#[test]
fn a_value_from_an_attempt_that_did_not_finish_the_unit_is_never_handed_over() {
    let harness = Harness::new();
    let payload = serde_json::to_value(Ends::FindingsOnlyOnTheFirstAttempt).unwrap();
    let part = Tracker::new(&mut harness.store())
        .add_unit(
            &NewUnit {
                title: "part",
                kind: "child",
                payload: Some(&payload),
                ..NewUnit::default()
            },
            harness.clock.now(),
        )
        .unwrap();
    let lapsed = harness.claim_next("a lane that is gone");
    harness.clock.suspend(jiff::SignedDuration::from_hours(24));
    harness.expire();
    let too_late = Tracker::new(&mut harness.store()).finish_with(
        part,
        lapsed.attempt,
        "looked",
        Some(EndValue::of(&findings()).unwrap()),
        harness.clock.now(),
    );
    assert!(
        matches!(too_late, Err(tracker::Error::Stale { .. })),
        "{too_late:?}"
    );
    let with_a_newer_value_than_the_end = harness
        .sql()
        .execute(
            "UPDATE transition SET detail = json_set(detail, '$.value', json('[]'))
             WHERE machine = 'unit' AND subject = ?1 AND to_state <> 'done'",
            [part.0],
        )
        .unwrap();
    assert!(with_a_newer_value_than_the_end > 0);
    work(&harness);
    assert_eq!(stands(&harness, part).0, State::Done);

    Tracker::new(&mut harness.store())
        .add_unit(
            &NewUnit {
                title: "asks for the part",
                kind: "asker",
                ..NewUnit::default()
            },
            harness.clock.now(),
        )
        .unwrap();
    fn asker(cx: &mut Cx<'_>, _: &tracker::Unit) -> Result<Outcome, Stop> {
        let heard = cx.wait_for_all([On::Unit(UnitId(1))])?;
        READ.with_borrow_mut(|all| all.push(vec![read(&heard[0].stands).unwrap()]));
        Ok(Outcome::finished("asked"))
    }
    lane::work(
        &mut harness.setup(&mut harness.store(), &harness.worker),
        &Programs::new().with("asker", asker),
        Mode::UntilEmpty,
    )
    .unwrap();
    assert_eq!(READ.take(), [vec![Read::NoValue]]);
}

#[test]
fn a_value_over_the_limit_is_refused_and_told_to_land_a_file_and_one_at_it_is_kept() {
    let harness = Harness::new();
    for (bytes, state) in [
        (LARGEST_END_VALUE_BYTES, State::Done),
        (LARGEST_END_VALUE_BYTES + 1, State::Stuck),
    ] {
        let payload = serde_json::to_value(Ends::TextOf { bytes }).unwrap();
        let id = Tracker::new(&mut harness.store())
            .add_unit(
                &NewUnit {
                    title: "a long text",
                    kind: "child",
                    payload: Some(&payload),
                    ..NewUnit::default()
                },
                harness.clock.now(),
            )
            .unwrap();
        work(&harness);
        let (ended, note) = stands(&harness, id);
        assert_eq!(ended, state, "{note}");
        assert_eq!(
            note.contains("land a file"),
            state == State::Stuck,
            "{note}"
        );
    }
}

#[test]
fn a_value_at_the_deepest_nesting_reads_the_same_after_a_kill_and_replay() {
    let harness = Harness::new();
    let levels = DEEPEST_END_VALUE_LEVELS;
    let whole = add(
        &harness,
        "parent of nested",
        &[Ends::NestedLists { levels }],
    );
    killed_once_it_read(&harness);
    assert_eq!(stands(&harness, whole).0, State::Claimed);
    work(&harness);
    let (state, note) = stands(&harness, whole);
    assert_eq!(state, State::Done, "{note}");
    assert_eq!(attempt_that_ended(&harness, whole), 1);
    let each = vec![Read::Nested(nested(levels))];
    assert_eq!(READ.take(), [each.clone(), each]);
}

#[test]
fn a_value_nested_one_level_too_deep_is_refused_and_told_to_land_a_file() {
    let harness = Harness::new();
    let levels = DEEPEST_END_VALUE_LEVELS + 1;
    let part = add(&harness, "child", &Ends::NestedLists { levels });
    work(&harness);
    let (state, note) = stands(&harness, part);
    assert_eq!(state, State::Stuck, "{note}");
    assert!(note.contains(&format!("nests {levels} levels")), "{note}");
    assert!(note.contains("land a file"), "{note}");
}

#[test]
fn a_value_of_the_wrong_type_stops_the_parent_and_names_the_unit_and_the_field() {
    let harness = Harness::new();
    let whole = add_parent(&harness, &[Ends::GradesOfAnotherShape]);
    work(&harness);
    let (state, note) = stands(&harness, whole);
    assert_eq!(state, State::Stuck);
    assert!(note.contains("unit 2 \"part 0\""), "{note}");
    assert!(note.contains("at [0].grade"), "{note}");
}

#[test]
fn the_log_keeps_the_end_of_a_unit_without_its_value() {
    let harness = Harness::new();
    add_parent(&harness, &[Ends::Findings]);
    let (_, logs) = captured(|| work(&harness));
    let ends: Vec<_> = logs
        .named("transition")
        .into_iter()
        .filter(|fields| fields["event"] == "finish")
        .collect();
    assert_eq!(ends.len(), 2);
    for end in ends {
        assert!(!end["detail"].contains("lamp.rs"), "{end:?}");
    }
}

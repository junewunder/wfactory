#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier};

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracker::{On, PlanEntry, PlannedUnit, Tracker, UnitId};
use uuid::Uuid;

const TTL: SignedDuration = SignedDuration::from_secs(60);

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

struct Db {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
}

impl Db {
    fn new() -> Db {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        Db { _dir: dir, path }
    }

    fn store(&self) -> Store {
        Store::open(&self.path, Uuid::from_u128(1)).unwrap()
    }
}

fn plan(lines: &[&str]) -> Vec<PlanEntry> {
    (1..)
        .zip(lines)
        .map(|(line, text)| PlanEntry {
            line,
            ..serde_json::from_str(text).unwrap()
        })
        .collect()
}

fn titles(units: &[PlannedUnit]) -> Vec<&str> {
    units.iter().map(|unit| unit.title.as_str()).collect()
}

fn id_of(units: &[PlannedUnit], name: &str) -> UnitId {
    units
        .iter()
        .find(|unit| unit.name.as_deref() == Some(name))
        .and_then(|unit| unit.id)
        .unwrap()
}

fn needed_by(tracker: &Tracker<'_>, id: UnitId) -> Vec<On> {
    let needs = tracker.needs(id, at(1)).unwrap();
    needs.iter().map(|need| need.on.on()).collect()
}

fn queued(tracker: &Tracker<'_>) -> usize {
    tracker.list(None).unwrap().len()
}

const FIVE: [&str; 5] = [
    r#"{"name":"docs","title":"docs","needs":["calls","tests"]}"#,
    r#"{"name":"calls","title":"calls","needs":["api",1]}"#,
    r#"{"name":"tests","title":"tests","needs":["api"]}"#,
    r#"{"name":"api","title":"api"}"#,
    r#"{"name":"aside","title":"aside","priority":3}"#,
];

#[test]
fn five_units_that_need_one_another_in_any_order_get_the_right_needs() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let before = tracker.add("before", "", "unit", at(0)).unwrap();
    let added = tracker.add_plan(&plan(&FIVE), at(0)).unwrap();
    assert_eq!(titles(&added), ["aside", "api", "calls", "tests", "docs"]);
    let id = |name| id_of(&added, name);
    let on = |name| On::Unit(id(name));
    assert_eq!(needed_by(&tracker, id("docs")), [on("calls"), on("tests")]);
    assert_eq!(
        needed_by(&tracker, id("calls")),
        [on("api"), On::Unit(before)]
    );
    assert_eq!(needed_by(&tracker, id("tests")), [on("api")]);
    assert_eq!(needed_by(&tracker, id("api")), []);
    assert_eq!(needed_by(&tracker, id("aside")), []);
}

#[test]
fn the_order_of_a_preview_is_the_order_one_lane_claims_the_plan_in() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let entries = plan(&[
        r#"{"title":"last","needs":["low"]}"#,
        r#"{"name":"low","title":"low","priority":-4}"#,
        r#"{"title":"first of equals"}"#,
        r#"{"title":"urgent but held","priority":9,"needs":["gate"]}"#,
        r#"{"name":"gate","title":"gate"}"#,
    ]);
    let previewed = tracker.preview_plan(&entries, at(0)).unwrap();
    assert_eq!(queued(&tracker), 0);
    assert!(
        previewed
            .iter()
            .all(|unit| unit.id.is_none() && !unit.added),
        "{previewed:?}"
    );
    tracker.add_plan(&entries, at(0)).unwrap();
    let mut claimed = Vec::new();
    while let Ok(claim) = tracker.claim("lane", TTL, at(1)).unwrap() {
        tracker
            .finish(claim.unit.id, claim.unit.attempt, "done", at(1))
            .unwrap();
        claimed.push(claim.unit.title);
    }
    assert_eq!(titles(&previewed), claimed);
}

#[test]
fn a_lane_that_looks_all_the_while_finds_nothing_to_claim_before_the_whole_plan_is_written() {
    const UNITS: usize = 60;
    let db = Arc::new(Db::new());
    drop(db.store());
    let ready = Arc::new(Barrier::new(2));
    let written = Arc::new(AtomicBool::new(false));
    let lane = std::thread::spawn({
        let (db, ready, written) = (Arc::clone(&db), Arc::clone(&ready), Arc::clone(&written));
        move || {
            let mut store = db.store();
            let tracker = Tracker::new(&mut store);
            let claimable = || tracker.claimable(at(1)).unwrap().len();
            assert_eq!(claimable(), 0);
            ready.wait();
            while !written.load(Ordering::SeqCst) {
                let seen = claimable();
                if seen > 0 {
                    return seen;
                }
            }
            claimable()
        }
    });
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let lines: Vec<String> = (0..UNITS)
        .map(|n| format!(r#"{{"title":"unit {n}"}}"#))
        .collect();
    let entries = plan(&lines.iter().map(String::as_str).collect::<Vec<_>>());
    ready.wait();
    let added = tracker.add_plan(&entries, at(0));
    written.store(true, Ordering::SeqCst);
    assert_eq!(added.unwrap().len(), UNITS);
    assert_eq!(lane.join().unwrap(), UNITS);
}

#[test]
fn a_bad_entry_refuses_the_whole_plan_by_its_line_and_leaves_the_queue_as_it_was() {
    let good = r#"{"name":"api","title":"api","key":"k/api"}"#;
    let cases = [
        (
            r#"{"title":"b","needs":["apy"]}"#,
            "line 2: it needs \"apy\", which is no entry's name in this file (api)",
        ),
        (
            r#"{"title":"b","key":"k/api"}"#,
            "line 2: the key k/api is already the entry's on line 1",
        ),
        (
            r#"{"title":"b","name":"api"}"#,
            "line 2: the name api is already the entry's on line 1",
        ),
        (
            r#"{"title":"b","name":"b","needs":["api","b"]}"#,
            "line 2: the needs close a circle, so none of these could ever start: b (line 2) needs b (line 2)",
        ),
        (
            r#"{"title":"b","needs":["api","api"]}"#,
            "line 2: it needs api twice",
        ),
        (
            r#"{"title":"b","name":"12"}"#,
            "line 2: \"12\" is not a name for an entry",
        ),
        (
            r#"{"title":"b","needs":["api",99]}"#,
            "line 2: unit 99: no such unit",
        ),
        (
            r#"{"title":"b","needs":["q:unasked"]}"#,
            "line 2: no question q:unasked",
        ),
        (
            r#"{"title":"b","needs":["job:4"]}"#,
            "line 2: it needs job:4, and no unit can need a job",
        ),
        (r#"{"title":""}"#, "line 2: a unit needs a title"),
        (
            r#"{"title":"b","labels":["Big"]}"#,
            "line 2: \"Big\" is not a label name",
        ),
    ];
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    tracker.add("before", "", "unit", at(0)).unwrap();
    for (bad, says) in cases {
        let entries = plan(&[good, bad]);
        for refused in [
            tracker.add_plan(&entries, at(0)).unwrap_err(),
            tracker.preview_plan(&entries, at(0)).unwrap_err(),
        ] {
            let refused = refused.to_string();
            assert!(refused.contains(says), "{refused}, not {says}");
        }
        assert_eq!(queued(&tracker), 1, "{bad}");
    }
}

fn assert_refused(tracker: &mut Tracker<'_>, lines: &[&str], says: &str) {
    let entries = plan(lines);
    let before = (tracker.list(None).unwrap(), tracker.all_needs(at(1)));
    for refused in [
        tracker.preview_plan(&entries, at(1)),
        tracker.add_plan(&entries, at(1)),
    ] {
        let refused = refused.expect_err(says).to_string();
        assert!(refused.contains(says), "{refused}, not {says}");
    }
    let after = (tracker.list(None).unwrap(), tracker.all_needs(at(1)));
    assert_eq!(format!("{before:?}"), format!("{after:?}"));
}

#[test]
fn a_need_on_an_id_the_plan_itself_would_be_given_is_refused_as_no_such_unit() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    for next in 1..=3 {
        let first = format!(r#"{{"title":"b","needs":[{next}]}}"#);
        let own = format!(r#"{{"title":"b","needs":[{}]}}"#, next + 1);
        let (first_says, own_says) = (
            format!("unit {next}: no such unit"),
            format!("unit {}: no such unit", next + 1),
        );
        let good = r#"{"name":"a","title":"a"}"#;
        let urgent = r#"{"name":"a","title":"a","priority":5}"#;
        for (lines, says) in [
            ([good, &first], format!("line 2: {first_says}")),
            ([good, &own], format!("line 2: {own_says}")),
            ([&first, good], format!("line 1: {first_says}")),
            ([&first, urgent], format!("line 1: {first_says}")),
            ([&own, urgent], format!("line 1: {own_says}")),
        ] {
            assert_refused(&mut tracker, &lines, &says);
        }
        tracker.add("queued", "", "unit", at(0)).unwrap();
    }
}

#[test]
fn an_entry_whose_key_is_open_is_refused_for_a_need_that_could_not_be_added_to_its_unit() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    tracker
        .add_plan(
            &plan(&[
                r#"{"name":"api","title":"api","key":"k/api"}"#,
                r#"{"title":"docs","key":"k/docs","needs":["api"]}"#,
            ]),
            at(0),
        )
        .unwrap();
    let new = r#"{"name":"new","title":"new","needs":[2]}"#;
    for (needs, says) in [
        ("[99]", "line 2: unit 99: no such unit"),
        ("[3]", "line 2: unit 3: no such unit"),
        (r#"["q:unasked"]"#, "line 2: no question q:unasked"),
        (r#"["job:4"]"#, "line 2: it needs job:4"),
        ("[1]", "line 2: unit 1 \"api\" cannot need itself"),
        ("[2]", "line 2: unit 1 \"api\" cannot need unit 2 \"docs\""),
        (
            r#"["new"]"#,
            "line 2: unit 1 \"api\" cannot need unit 3 \"new\"",
        ),
    ] {
        let open = format!(r#"{{"title":"api","key":"k/api","needs":{needs}}}"#);
        assert_refused(&mut tracker, &[new, &open], says);
    }
}

#[test]
fn a_circle_names_only_the_entries_in_it() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let refused = tracker
        .add_plan(
            &plan(&[
                r#"{"title":"outside","needs":["a"]}"#,
                r#"{"name":"a","title":"a","needs":["b"]}"#,
                r#"{"name":"b","title":"b","needs":["c"]}"#,
                r#"{"name":"c","title":"c","needs":["a"]}"#,
            ]),
            at(0),
        )
        .unwrap_err()
        .to_string();
    assert_eq!(
        refused,
        "line 2: the needs close a circle, so none of these could ever start: a (line 2) needs b (line 3) needs c (line 4) needs a (line 2)"
    );
    assert_eq!(queued(&tracker), 0);
}

#[test]
fn an_entry_whose_key_is_open_stands_for_that_unit_and_tells_the_needs_it_lacks() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let first = [
        r#"{"name":"api","title":"api","key":"k/api"}"#,
        r#"{"name":"docs","title":"docs","key":"k/docs","needs":["api"]}"#,
    ];
    let added = tracker.add_plan(&plan(&first), at(0)).unwrap();
    let again = tracker.add_plan(&plan(&first), at(1)).unwrap();
    assert_eq!(queued(&tracker), 2);
    for (once, twice) in added.iter().zip(&again) {
        assert_eq!((once.id, once.added), (twice.id, true));
        assert!(!twice.added && twice.lacks.is_empty(), "{twice:?}");
    }
    let grown = tracker
        .add_plan(
            &plan(&[
                first[0],
                r#"{"name":"docs","title":"docs","key":"k/docs","needs":["api","tests"]}"#,
                r#"{"name":"tests","title":"tests","needs":["api"]}"#,
            ]),
            at(2),
        )
        .unwrap();
    let (api, docs, tests) = (
        id_of(&grown, "api"),
        id_of(&grown, "docs"),
        id_of(&grown, "tests"),
    );
    assert_eq!(needed_by(&tracker, tests), [On::Unit(api)]);
    assert_eq!(needed_by(&tracker, docs), [On::Unit(api)]);
    let lacks: Vec<String> = grown
        .iter()
        .find(|unit| unit.id == Some(docs))
        .unwrap()
        .lacks
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(lacks, [format!("tests (unit {tests})")]);
}

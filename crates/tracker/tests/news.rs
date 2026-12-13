#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use store::Store;
use tracker::{
    Above, Blocker, Claim, Cursor, Error, HandOff, NewQuestion, NewUnit, NewsKind, On, Only,
    QuestionRef, Runs, StopTime, Tier, Tracker, UnitId, Up, WaitGraph, WaitInput, WaitsBy, news,
    stuck_units,
};
use uuid::Uuid;

const TTL: SignedDuration = SignedDuration::from_hours(2);
const USAGE: &str = "the plan's usage limit ended its session";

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

fn add(tracker: &mut Tracker<'_>, title: &str, needs: &[On], second: i64) -> UnitId {
    tracker
        .add_unit(
            &NewUnit {
                title,
                body: "",
                kind: "unit",
                needs,
                starts_from: None,
                ..NewUnit::default()
            },
            at(second),
        )
        .unwrap()
}

fn claim(tracker: &mut Tracker<'_>, second: i64) -> Claim {
    match tracker.claim("lane-1", TTL, at(second)).unwrap() {
        Ok(claim) => claim,
        Err(wait) => panic!("nothing to claim: {wait}"),
    }
}

fn ask(tracker: &mut Tracker<'_>, name: &str, title: &str, second: i64) -> On {
    tracker
        .add_question(
            &NewQuestion {
                title,
                name: Some(name),
                ..NewQuestion::default()
            },
            at(second),
        )
        .unwrap();
    On::Question(QuestionRef::Name(name.to_owned()))
}

fn wait_in_session(store: &mut Store, claim: &Claim, on: Vec<On>, second: i64) {
    let on = tracker::resolve_wait(store.sql(), &on).unwrap();
    let input = serde_json::to_string(&WaitInput {
        on,
        wake_on_stalled: false,
        give_up_after: None,
    })
    .unwrap();
    store
        .sql()
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, 0, 'wait', ?3, ?4)",
            rusqlite::params![claim.unit.id.0, claim.attempt, input, at(second).as_millisecond()],
        )
        .unwrap();
    Tracker::new(store)
        .suspend(claim.unit.id, claim.attempt, "waits", at(second))
        .unwrap();
}

fn hand_off_of(commit: &str) -> HandOff {
    HandOff {
        commit: commit.to_owned(),
        base: String::from("base"),
        checked: json!({ "commit": commit, "checks": ["gate"] }),
        checks: json!([{ "name": "suite" }]),
    }
}

fn kinds(store: &Store, after: Cursor, second: i64) -> Vec<NewsKind> {
    news(store.sql(), after, at(second), USAGE)
        .unwrap()
        .items
        .iter()
        .map(|item| item.kind)
        .collect()
}

#[test]
fn a_stuck_unit_shows_every_unit_waiting_on_it_up_to_the_top() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let stuck = add(&mut tracker, "fix the parser", &[], 0);
    let first = claim(&mut tracker, 1);
    tracker
        .escalate(stuck, first.attempt, "the grammar is ambiguous", at(2))
        .unwrap();
    let needs = add(&mut tracker, "use the parser", &[On::Unit(stuck)], 3);
    let top = add(&mut tracker, "ship the release", &[], 4);
    let waiting = claim(&mut tracker, 5);
    assert_eq!(waiting.unit.id, top);
    wait_in_session(&mut store, &waiting, vec![On::Unit(needs)], 6);
    let found = stuck_units(store.sql()).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(
        (found[0].unit, found[0].why.as_str(), found[0].since),
        (stuck, "the grammar is ambiguous", at(2))
    );
    let graph = WaitGraph::read(store.sql()).unwrap();
    assert_eq!(
        graph.above(Blocker::Unit(stuck)),
        [Above {
            unit: needs,
            title: String::from("use the parser"),
            by: WaitsBy::Need,
            above: vec![Above {
                unit: top,
                title: String::from("ship the release"),
                by: WaitsBy::Session,
                above: Vec::new(),
            }],
        }]
    );
    assert_eq!(graph.count_above(Blocker::Unit(stuck)), 2);
    assert_eq!(
        Above::lines(&graph.above(Blocker::Unit(stuck)), 0),
        [
            "unit 2 \"use the parser\" needs it",
            "  unit 3 \"ship the release\" its session waits on it"
        ]
    );
}

#[test]
fn a_question_three_units_wait_on_is_told_once_and_counts_all_three() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let key = ask(&mut tracker, "deploy-key", "Which deploy key?", 0);
    add(
        &mut tracker,
        "deploy staging",
        std::slice::from_ref(&key),
        1,
    );
    add(
        &mut tracker,
        "deploy production",
        std::slice::from_ref(&key),
        2,
    );
    let session = add(&mut tracker, "rotate secrets", &[], 3);
    let claimed = claim(&mut tracker, 4);
    assert_eq!(claimed.unit.id, session);
    wait_in_session(&mut store, &claimed, vec![key], 5);
    let told = news(store.sql(), Cursor::START, at(6), USAGE).unwrap();
    let asked: Vec<_> = told
        .items
        .iter()
        .filter(|item| item.kind == NewsKind::QuestionAsked)
        .collect();
    assert_eq!(asked.len(), 1, "{:?}", told.items);
    assert_eq!(asked[0].waiting, Some(3));
    assert_eq!(
        asked[0].says,
        "q:deploy-key \"Which deploy key?\" is asked, and 3 units wait on it"
    );
    let again = news(store.sql(), told.cursor, at(7), USAGE).unwrap();
    assert!(again.items.is_empty(), "{:?}", again.items);
}

#[test]
fn the_same_cursor_twice_returns_the_same_news() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = add(&mut tracker, "fix the parser", &[], 0);
    let claimed = claim(&mut tracker, 1);
    let middle = Cursor::now(store.sql(), Cursor::START).unwrap();
    Tracker::new(&mut store)
        .escalate(id, claimed.attempt, "stuck", at(2))
        .unwrap();
    let mut tracker = Tracker::new(&mut store);
    ask(&mut tracker, "which", "Which way?", 3);
    let first = news(store.sql(), middle, at(4), USAGE).unwrap();
    let second = news(store.sql(), middle, at(4), USAGE).unwrap();
    assert_eq!(first, second);
    assert_eq!(
        first.items.iter().map(|item| item.kind).collect::<Vec<_>>(),
        [
            NewsKind::UnitStuck,
            NewsKind::AllWaitOnTheOwner,
            NewsKind::QuestionAsked
        ]
    );
    let parsed: Cursor = first.cursor.to_string().parse().unwrap();
    assert_eq!(parsed, first.cursor);
}

#[test]
fn a_cursor_that_is_not_three_numbers_is_refused_with_its_shape() {
    for wrong in ["", "4812", "1.2", "1.2.x", "1.-2.3", "1.2.3.4"] {
        let error = wrong.parse::<Cursor>().unwrap_err();
        assert!(matches!(error, Error::NotACursor(_)), "{wrong}");
        assert!(
            error.to_string().contains("three numbers joined by dots"),
            "{error}"
        );
    }
}

#[test]
fn every_kind_of_news_is_read_from_the_state_in_its_tier() {
    let db = Db::new();
    let mut store = db.store();
    let opened = Runs::new(&mut store)
        .up(
            &Up {
                lanes: Some(2),
                until: StopTime::Keep,
                only: Only::Keep,
                kinds: None,
                grace: None,
            },
            at(0),
        )
        .unwrap();
    let run = opened.run;
    let mut tracker = Tracker::new(&mut store);
    let landed = add(&mut tracker, "land me", &[], 1);
    let refused = add(&mut tracker, "refuse me", &[], 1);
    let broken = add(&mut tracker, "meet a broken branch", &[], 1);
    let handed_back = add(&mut tracker, "hand me back", &[], 1);
    let finished = add(&mut tracker, "finish me", &[], 1);
    let stuck = add(&mut tracker, "get stuck", &[], 1);
    let mut candidates = Vec::new();
    for id in [landed, refused, broken] {
        let claimed = claim(&mut tracker, 2);
        assert_eq!(claimed.unit.id, id);
        let (_, candidate) = tracker
            .hand_off(
                id,
                claimed.attempt,
                &hand_off_of(&format!("c{}", id.0)),
                at(2),
            )
            .unwrap();
        candidates.push(candidate);
    }
    let claimed = claim(&mut tracker, 3);
    tracker
        .release(
            handed_back,
            claimed.attempt,
            "the session gave it back",
            at(3),
        )
        .unwrap();
    let claimed = claim(&mut tracker, 3);
    assert_eq!(claimed.unit.id, handed_back);
    let claimed = claim(&mut tracker, 3);
    tracker
        .finish(finished, claimed.attempt, "nothing to change", at(3))
        .unwrap();
    let claimed = claim(&mut tracker, 4);
    tracker
        .escalate(stuck, claimed.attempt, "the grammar is ambiguous", at(4))
        .unwrap();
    let taken = tracker.take(at(5), None).unwrap().unwrap();
    assert_eq!(taken.unit.id, landed);
    let taken = tracker.take(at(5), None).unwrap().unwrap();
    assert_eq!(taken.unit.id, refused);
    let taken = tracker.take(at(5), None).unwrap().unwrap();
    assert_eq!(taken.unit.id, broken);
    tracker
        .put_back_on_broken_base(broken, candidates[2], "t1", "the branch is broken", at(6))
        .unwrap();
    tracker
        .land(landed, candidates[0], "abc123", at(8))
        .unwrap();
    let waits = add(&mut tracker, "wait a long time", &[], 9);
    let claimed = claim(&mut tracker, 9);
    assert_eq!(claimed.unit.id, waits);
    wait_in_session(&mut store, &claimed, vec![On::Time(at(1800))], 9);
    Tracker::new(&mut store)
        .resume("lane-1", TTL, at(2000))
        .unwrap();
    Tracker::new(&mut store)
        .refuse(refused, candidates[1], &json!({}), "the tests fail", at(7))
        .unwrap();
    Runs::new(&mut store)
        .do_not_count(waits, claimed.attempt, &format!("{USAGE}: 429"), at(2001))
        .unwrap();
    Runs::new(&mut store)
        .leave_down(run.id, 2, "it died twice in ten minutes", at(2002))
        .unwrap();
    let mut tracker = Tracker::new(&mut store);
    ask(&mut tracker, "which", "Which way?", 2003);
    let down = Runs::new(&mut store).down(true, at(2004)).unwrap();
    assert!(Runs::new(&mut store).close(&down, at(2005)).unwrap());
    let told = news(store.sql(), Cursor::START, at(2006), USAGE).unwrap();
    let seen: Vec<(NewsKind, Tier)> = told
        .items
        .iter()
        .map(|item| (item.kind, item.kind.tier()))
        .collect();
    assert_eq!(
        seen,
        [
            (NewsKind::HandedBack, Tier::Summary),
            (NewsKind::Finished, Tier::Summary),
            (NewsKind::UnitStuck, Tier::Wake),
            (NewsKind::BranchBroken, Tier::Wake),
            (NewsKind::Refused, Tier::Summary),
            (NewsKind::Landed, Tier::Summary),
            (NewsKind::BranchMended, Tier::Summary),
            (NewsKind::LongWait, Tier::Summary),
            (NewsKind::UsageLimit, Tier::Summary),
            (NewsKind::LaneLeftDown, Tier::Wake),
            (NewsKind::QuestionAsked, Tier::Wake),
            (NewsKind::RunEnded, Tier::Wake),
        ]
    );
    let broken_item = &told.items[3];
    assert_eq!(
        (broken_item.unit, broken_item.commit.as_deref()),
        (Some(broken), Some("t1"))
    );
    assert_eq!(told.items[5].commit.as_deref(), Some("abc123"));
    assert_eq!(told.items[9].lane.as_deref(), Some("lane-2"));
    assert_eq!(told.items[11].run, Some(run.id));
    assert!(
        kinds(&store, told.cursor, 2007).is_empty(),
        "news after the cursor it returned is empty"
    );
}

#[test]
fn every_unit_left_waiting_on_the_owner_is_told_once_something_moved() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let key = ask(&mut tracker, "deploy-key", "Which deploy key?", 0);
    add(&mut tracker, "deploy staging", &[key], 1);
    let free = add(&mut tracker, "rename the module", &[], 2);
    let claimed = claim(&mut tracker, 3);
    assert_eq!(claimed.unit.id, free);
    let before = Cursor::now(store.sql(), Cursor::START).unwrap();
    assert!(!kinds(&store, Cursor::START, 4).contains(&NewsKind::AllWaitOnTheOwner));
    Tracker::new(&mut store)
        .finish(free, claimed.attempt, "", at(5))
        .unwrap();
    assert_eq!(
        kinds(&store, before, 6),
        [NewsKind::Finished, NewsKind::AllWaitOnTheOwner]
    );
    let after = Cursor::now(store.sql(), before).unwrap();
    assert!(
        kinds(&store, after, 7).is_empty(),
        "with nothing new it is not told again"
    );
}

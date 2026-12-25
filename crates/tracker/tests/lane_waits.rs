#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracker::{
    Cursor, LaneWaits, NewUnit, NewsKind, RoomWait, Tracker, UnitId, WaitsOn, news, open_lane_waits,
};
use uuid::Uuid;

const USAGE: &str = "the plan's usage limit ended its session";
const LOW: &str = "5% of the 5-hour window is left, under the 8% the lanes keep";

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
    (dir, store)
}

fn claimed_unit(store: &mut Store) -> (UnitId, u32) {
    let mut tracker = Tracker::new(store);
    tracker
        .add_unit(
            &NewUnit {
                title: "build the release",
                body: "",
                kind: "unit",
                ..NewUnit::default()
            },
            at(0),
        )
        .unwrap();
    let claim = tracker
        .claim("lane-1", SignedDuration::from_hours(2), at(0))
        .unwrap()
        .unwrap();
    (claim.unit.id, claim.attempt)
}

fn room_wait(unit: UnitId, attempt: u32) -> RoomWait {
    RoomWait {
        unit,
        attempt,
        memory: Some(10 << 30),
        slots: Vec::new(),
        why: String::from("no room: it needs 10.0 GiB free"),
    }
}

#[test]
fn a_room_wait_is_open_until_the_lane_ends_it_and_keeps_only_what_it_waits_for_now() {
    let (_dir, mut store) = store();
    let (unit, attempt) = claimed_unit(&mut store);
    let mut waits = LaneWaits::new(&mut store);
    let id = waits
        .waits_for_room("lane-1", &room_wait(unit, attempt), || at(1))
        .unwrap();
    waits
        .still_waits_for_room(
            id,
            &RoomWait {
                memory: None,
                slots: vec![String::from("heavy")],
                why: String::from("no room: the slot heavy is full"),
                ..room_wait(unit, attempt)
            },
        )
        .unwrap();
    let open = open_lane_waits(store.sql().unwrap()).unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(
        (
            open[0].waits_on,
            open[0].unit,
            open[0].attempt,
            open[0].memory
        ),
        (WaitsOn::Room, Some(unit), Some(attempt), None)
    );
    assert_eq!(
        open[0].slots,
        ["heavy"],
        "a wait says what it waits for now"
    );
    assert_eq!(open[0].why, "no room: the slot heavy is full");
    assert_eq!(open[0].started_at, at(1));
    assert!(
        LaneWaits::new(&mut store)
            .end("lane-1", WaitsOn::Room, || at(5))
            .unwrap()
    );
    assert!(open_lane_waits(store.sql().unwrap()).unwrap().is_empty());
    assert!(
        !LaneWaits::new(&mut store)
            .end("lane-1", WaitsOn::Room, || at(6))
            .unwrap(),
        "ending what is not open changes nothing"
    );
}

#[test]
fn a_pause_is_one_row_until_its_end_moves() {
    let (_dir, mut store) = store();
    let mut waits = LaneWaits::new(&mut store);
    assert!(
        waits
            .paused_for_usage("lane-1", at(600), LOW, || at(1))
            .unwrap()
    );
    assert!(
        !waits
            .paused_for_usage("lane-1", at(600), LOW, || at(61))
            .unwrap(),
        "the same pause read again each minute is not a new row"
    );
    assert!(
        waits
            .paused_for_usage("lane-1", at(900), LOW, || at(121))
            .unwrap()
    );
    let open = open_lane_waits(store.sql().unwrap()).unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(
        (open[0].until, open[0].started_at),
        (Some(at(900)), at(121))
    );
    let all: i64 = store
        .sql()
        .unwrap()
        .query_row("SELECT count(*) FROM lane_wait", [], |row| row.get(0))
        .unwrap();
    assert_eq!(all, 2);
}

#[test]
fn a_lane_ends_every_wait_it_left_open_and_no_other_lanes() {
    let (_dir, mut store) = store();
    let (unit, attempt) = claimed_unit(&mut store);
    let mut waits = LaneWaits::new(&mut store);
    waits
        .waits_for_room("lane-1", &room_wait(unit, attempt), || at(1))
        .unwrap();
    waits
        .paused_for_usage("lane-1", at(600), LOW, || at(2))
        .unwrap();
    waits
        .paused_for_usage("lane-2", at(600), LOW, || at(2))
        .unwrap();
    waits.end_all("lane-1", || at(3)).unwrap();
    let open = open_lane_waits(store.sql().unwrap()).unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].holder, "lane-2");
}

#[test]
fn an_ended_wait_and_what_a_wait_is_for_are_never_changed() {
    let (_dir, mut store) = store();
    LaneWaits::new(&mut store)
        .paused_for_usage("lane-1", at(600), LOW, || at(1))
        .unwrap();
    let refused = |store: &Store, sql: &str| {
        let error = store
            .sql()
            .unwrap()
            .execute(sql, [])
            .unwrap_err()
            .to_string();
        assert!(error.contains("new row"), "{sql}: {error}");
    };
    refused(&store, "UPDATE lane_wait SET until = 0");
    refused(&store, "UPDATE lane_wait SET why = 'other'");
    LaneWaits::new(&mut store)
        .end_all("lane-1", || at(2))
        .unwrap();
    refused(&store, "UPDATE lane_wait SET ended_at = 5");
}

#[test]
fn news_tells_a_pause_once_as_summary_news_with_every_lane_paused_alike() {
    let (_dir, mut store) = store();
    let mut waits = LaneWaits::new(&mut store);
    for lane in ["lane-1", "lane-2", "lander"] {
        waits
            .paused_for_usage(lane, at(600), LOW, || at(10))
            .unwrap();
    }
    waits
        .paused_for_usage("lane-3", at(900), LOW, || at(11))
        .unwrap();
    let told = news(store.sql().unwrap(), Cursor::START, at(20), USAGE).unwrap();
    let pauses: Vec<_> = told
        .items
        .iter()
        .filter(|item| item.kind == NewsKind::UsagePause)
        .collect();
    assert_eq!(pauses.len(), 2, "{pauses:?}");
    assert_eq!(pauses[0].kind.tier(), tracker::Tier::Summary);
    assert_eq!(
        pauses[0].lanes.as_deref(),
        Some(&["lane-1", "lane-2", "lander"].map(String::from)[..])
    );
    assert_eq!(pauses[0].until, Some(at(600)));
    assert_eq!(
        pauses[1].lanes.as_deref(),
        Some(&[String::from("lane-3")][..])
    );
    LaneWaits::new(&mut store)
        .end_all("lane-1", || at(30))
        .unwrap();
    let again = news(store.sql().unwrap(), told.cursor, at(40), USAGE).unwrap();
    assert!(
        again
            .items
            .iter()
            .all(|item| item.kind != NewsKind::UsagePause),
        "a pause is told at its start, once: {:?}",
        again.items
    );
    let whole = news(store.sql().unwrap(), Cursor::START, at(40), USAGE).unwrap();
    assert_eq!(
        whole
            .items
            .iter()
            .filter(|item| item.kind == NewsKind::UsagePause)
            .count(),
        2,
        "ending a pause does not change how it is told"
    );
}

#[test]
fn news_tells_a_missing_program_once_however_often_it_is_tried_and_again_when_it_goes_missing_anew()
{
    let (_dir, mut store) = store();
    let missing = |since: &str| {
        format!(
            "{}: agent, missing since {since}",
            tracker::PROGRAM_MISSING_ENDED
        )
    };
    let pause = |store: &mut Store, lane: &str, until: i64, why: &str, now: i64| {
        LaneWaits::new(store)
            .paused_for_usage(lane, at(until), why, || at(now))
            .unwrap();
    };
    let pauses = |store: &Store, after: Cursor, now: i64| {
        let told = news(store.sql().unwrap(), after, at(now), USAGE).unwrap();
        let pauses: Vec<_> = told
            .items
            .into_iter()
            .filter(|item| item.kind == NewsKind::UsagePause)
            .collect();
        (pauses, told.cursor)
    };
    let first = missing("noon");
    pause(&mut store, "lane-1", 70, &first, 10);
    let (told, cursor) = pauses(&store, Cursor::START, 20);
    assert_eq!(told.len(), 1);
    pause(&mut store, "lane-2", 200, &first, 80);
    pause(&mut store, "lane-1", 200, &first, 80);
    assert!(pauses(&store, cursor, 90).0.is_empty());
    let (whole, _) = pauses(&store, Cursor::START, 90);
    assert_eq!(whole.len(), 1, "{whole:?}");
    assert_eq!(whole[0].until, Some(at(200)));
    assert_eq!(
        whole[0].lanes.as_deref(),
        Some(&["lane-1", "lane-2"].map(String::from)[..])
    );
    pause(&mut store, "lane-1", 400, &missing("one"), 300);
    assert_eq!(pauses(&store, cursor, 310).0.len(), 1);
}

#[test]
fn a_pause_whose_level_changed_says_so_though_it_ends_when_it_did() {
    let (_dir, mut store) = store();
    let mut waits = LaneWaits::new(&mut store);
    let set = "7% of the 5-hour window is left, under the 30% the lanes keep";
    let less_left = "3% of the 5-hour window is left, under the 30% the lanes keep";
    let refused = "the plan refused sessions for the 5-hour window";
    let new_rows: Vec<bool> = [LOW, set, less_left, refused, refused]
        .into_iter()
        .zip(1..)
        .map(|(why, second)| {
            waits
                .paused_for_usage("lane-1", at(600), why, || at(second))
                .unwrap()
        })
        .collect();
    assert_eq!(new_rows, [true, true, false, true, false]);
    let open = open_lane_waits(store.sql().unwrap()).unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].why, refused);
}

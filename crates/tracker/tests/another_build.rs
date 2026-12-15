#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use machines::unit::State;
use store::Store;
use tracker::{Error, On, Probes, Resume, Tracker, UNREAD_WAIT, UnitId, WaitGraph};
use uuid::Uuid;

const TTL: SignedDuration = SignedDuration::from_secs(600);
const UNREAD: &str = r#"{"on": [{"a shape": "this build does not read"}]}"#;

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

fn this() -> os::Build {
    os::Build::of(b"this build")
}

fn other() -> os::Build {
    os::Build::of(b"another build")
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

fn waiting_in_a_row_of(db: &Db, build: &os::Build) -> UnitId {
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let readable = tracker.add("waits readably", "", "unit", at(0)).unwrap();
    let id = tracker.add("waits unread", "", "unit", at(0)).unwrap();
    for (unit, input) in [
        (
            readable,
            String::from(r#"{"on": [], "wake_on_stalled": false}"#),
        ),
        (id, String::from(UNREAD)),
    ] {
        let claim = Tracker::new(&mut store)
            .take_unit(unit, "lane", TTL, at(1))
            .unwrap()
            .unwrap();
        store
            .sql()
            .unwrap()
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at, build) VALUES (?1, ?2, 0, 'wait', ?3, ?4, ?5)",
                rusqlite::params![unit.0, claim.attempt, input, at(1).as_millisecond(), build.hex()],
            )
            .unwrap();
        Tracker::new(&mut store)
            .suspend(unit, claim.attempt, "waits", at(1))
            .unwrap();
    }
    id
}

fn every_reader(store: &mut Store, id: UnitId) -> Vec<Result<(), Error>> {
    vec![
        Tracker::new(store).wait_of(id, at(2)).map(|_| ()),
        Tracker::new(store).waits(at(2)).map(|_| ()),
        WaitGraph::read(store.sql().unwrap()).map(|_| ()),
        Probes::new(store).wanted().map(|_| ()),
        tracker::refuse_wait_cycle(store.sql().unwrap(), id, &[On::Unit(UnitId(1))]).map(|_| ()),
    ]
}

#[test]
fn a_wait_row_another_build_wrote_is_skipped_by_every_reader_and_its_unit_resumes_to_be_handed_back()
 {
    let db = Db::new();
    let id = waiting_in_a_row_of(&db, &other());
    let mut store = db.store();
    store.tell_build(&this()).unwrap();
    for read in every_reader(&mut store, id) {
        read.unwrap();
    }
    let waiting = Tracker::new(&mut store)
        .wait_of(id, at(2))
        .unwrap()
        .unwrap();
    assert!(
        waiting.over && waiting.unread_from_another_build,
        "{waiting:?}"
    );
    let Resume::Resumed(claim) = Tracker::new(&mut store).resume("lane", TTL, at(2)).unwrap()
    else {
        panic!("the unread wait resumes");
    };
    assert_eq!((claim.unit.id, claim.unit.state), (id, State::Claimed));
    let (_, transitions) = Tracker::new(&mut store).show(id).unwrap();
    assert_eq!(transitions.last().unwrap().note, UNREAD_WAIT);
}

#[test]
fn a_wait_row_this_build_wrote_or_one_no_build_was_told_for_stays_an_error() {
    let db = Db::new();
    let id = waiting_in_a_row_of(&db, &this());
    let mut store = db.store();
    store.tell_build(&this()).unwrap();
    for read in every_reader(&mut store, id) {
        assert!(matches!(read, Err(Error::Corrupt { .. })), "{read:?}");
    }
    let untold = Db::new();
    let id = waiting_in_a_row_of(&untold, &other());
    let mut store = untold.store();
    for read in every_reader(&mut store, id) {
        assert!(matches!(read, Err(Error::Corrupt { .. })), "{read:?}");
    }
}

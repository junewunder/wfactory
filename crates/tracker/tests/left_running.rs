#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use jobs::JobId;
use store::Store;
use tracker::{LeftRunning, NotTaken, Tracker, UnitId, Wait};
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

    fn job(&self, id: i64, tag: &str, state: &str) {
        rusqlite::Connection::open(&self.path)
            .unwrap()
            .execute(
                "INSERT INTO job (id, name, tag, state, spec, launched_at) VALUES (?1, ?2, ?3, ?4, '{}', 0)",
                rusqlite::params![id, format!("job-{id}"), tag, state],
            )
            .unwrap();
    }

    fn job_ends(&self, id: i64) {
        rusqlite::Connection::open(&self.path)
            .unwrap()
            .execute("UPDATE job SET state = 'stopped' WHERE id = ?1", [id])
            .unwrap();
    }
}

fn released_with_a_job_left(db: &Db, state: &str) -> UnitId {
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add("left running", "", "unit", at(0)).unwrap();
    let claim = tracker.claim("lane", TTL, at(1)).unwrap().unwrap();
    tracker
        .release(id, claim.attempt, "stopped with a job left", at(2))
        .unwrap();
    db.job(7, &format!("t{id}.a{}.s3", claim.attempt), state);
    id
}

#[test]
fn a_released_unit_waits_for_the_job_its_attempt_left_running_and_is_claimed_once_it_ends() {
    let db = Db::new();
    let id = released_with_a_job_left(&db, "stopping");
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let refused = tracker.claim("lane", TTL, at(3)).unwrap();
    let Err(Wait::LeftRunning { waits }) = &refused else {
        panic!("expected the claim to wait for job 7, got {refused:?}");
    };
    assert_eq!(
        waits,
        &[format!(
            "unit {id} \"left running\" waits for job 7, which its attempt 1 left running"
        )]
    );
    assert_eq!(
        tracker.left_running().unwrap(),
        [LeftRunning {
            unit: id,
            title: String::from("left running"),
            attempt: 1,
            job: JobId(7),
        }]
    );
    db.job_ends(7);
    let claim = tracker.claim("lane", TTL, at(4)).unwrap().unwrap();
    assert_eq!((claim.unit.id, claim.attempt), (id, 2));
    assert!(tracker.left_running().unwrap().is_empty());
}

#[test]
fn a_job_of_another_unit_or_an_earlier_attempt_holds_nothing_back() {
    let db = Db::new();
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let id = tracker.add("one", "", "unit", at(0)).unwrap();
    let claim = tracker.claim("lane", TTL, at(1)).unwrap().unwrap();
    tracker.release(id, claim.attempt, "", at(2)).unwrap();
    db.job(1, &format!("t{id}0.a1.s1"), "running");
    db.job(2, &format!("t{id}.a0.s1"), "running");
    db.job(3, &format!("t{id}.a1.s1"), "exited");
    let claim = tracker.claim("lane", TTL, at(3)).unwrap().unwrap();
    assert_eq!((claim.unit.id, claim.attempt), (id, 2));
}

#[test]
fn the_owner_cannot_take_a_unit_whose_last_attempt_left_a_job_running() {
    let db = Db::new();
    let id = released_with_a_job_left(&db, "running");
    let mut store = db.store();
    let mut tracker = Tracker::new(&mut store);
    let refused = tracker
        .take_unit(id, "t3-thread-a1", TTL, at(3))
        .unwrap()
        .unwrap_err();
    assert_eq!(
        refused,
        NotTaken::LeftRunning {
            job: JobId(7),
            attempt: 1,
        }
    );
    assert!(refused.to_string().contains("job stop 7"), "{refused}");
}

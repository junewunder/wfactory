#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::mpsc;
use std::time::Duration;

use jiff::SignedDuration;
use lane::{Clock, Keeper, LOOKS_FOR_MERGES_EVERY, Repo};
use machines::unit::{Event, State};
use serde_json::json;
use support::fake_gh::FakeGh;
use support::{Harness, git};
use tracker::{NewsKind, On, Runs, Tracker, UnitId, Up};

const LOOKS_AT_MOST: usize = 600;

struct World {
    harness: Harness,
    gh: FakeGh,
}

impl World {
    fn new() -> World {
        let harness = Harness::new();
        World {
            gh: FakeGh::new(&harness),
            harness,
        }
    }

    fn tracks<T>(&self, act: impl FnOnce(&mut Tracker<'_>) -> T) -> T {
        act(&mut Tracker::new(&mut self.harness.store()))
    }

    fn a_minute_passes(&self) {
        self.harness.clock.advance(SignedDuration::from_mins(1));
        self.gh.now(self.harness.clock.now());
    }

    fn records(&self, unit: UnitId, pull_request: u64) {
        let sql = self.harness.sql();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             VALUES (?1, 1, 0, ?2, '{}', 0)",
            rusqlite::params![unit.0, tracker::PULL_REQUEST_STEP],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = ?1, ended_at = 0 WHERE id = last_insert_rowid()",
            [json!({"number": pull_request, "url": "u", "head": "h"}).to_string()],
        )
        .unwrap();
    }

    fn claimed_with_a_pull_request(&self, title: &str) -> (UnitId, u64) {
        let unit = self.harness.claim(title).unit.id;
        let (root, branch) = (&self.harness.root, self.harness.branch(unit.0));
        git(root, &["checkout", "-q", "-b", &branch, "main"]);
        std::fs::write(root.join(title), title).unwrap();
        git(root, &["add", title]);
        git(root, &["commit", "-q", "-m", title]);
        git(root, &["push", "-q", "origin", &branch]);
        git(root, &["checkout", "-q", "main"]);
        let pull_request = self.gh.opened(&branch, title);
        self.records(unit, pull_request);
        (unit, pull_request)
    }

    fn gets_stuck(&self, unit: UnitId) {
        let now = self.harness.clock.now();
        self.tracks(|tracker| {
            let attempt = tracker.show(unit).unwrap().0.attempt;
            tracker.escalate(unit, attempt, "the lane failed", now)
        })
        .unwrap();
    }

    fn stuck_with_a_pull_request(&self, title: &str) -> (UnitId, u64) {
        let (unit, pull_request) = self.claimed_with_a_pull_request(title);
        self.gets_stuck(unit);
        (unit, pull_request)
    }

    fn looks(&self) -> Vec<UnitId> {
        lane::settle_merged(
            &mut self.harness.store(),
            &self.gh.gh(),
            &Repo::new(&self.harness.root),
            &*self.harness.clock,
        )
        .unwrap()
    }

    fn stands(&self, unit: UnitId) -> State {
        self.tracks(|tracker| tracker.show(unit).unwrap().0.state)
    }

    fn landed_in_the_news(&self) -> Vec<(Option<UnitId>, Option<String>)> {
        let store = self.harness.store();
        let news = tracker::news(
            store.sql().unwrap(),
            tracker::Cursor::START,
            self.harness.clock.now(),
            tracker::USAGE_LIMIT_ENDED,
        )
        .unwrap();
        news.items
            .into_iter()
            .filter(|item| item.kind == NewsKind::Landed)
            .map(|item| (item.unit, item.commit))
            .collect()
    }
}

#[test]
fn a_stuck_unit_whose_pull_request_someone_merged_is_done_by_wf_told_once_and_frees_what_needs_it()
{
    let world = World::new();
    let (unit, pull_request) = world.stuck_with_a_pull_request("map");
    let now = world.harness.clock.now();
    let needs_it = world.tracks(|tracker| {
        let needs_it = tracker.add("pack the map", "", "unit", now).unwrap();
        tracker.need(needs_it, &On::Unit(unit), now).unwrap();
        needs_it
    });
    assert_eq!(world.looks(), []);
    world.gh.owner_merges(pull_request, "--squash");
    assert_eq!(world.looks(), [unit]);

    let merged = world.gh.merge_commit(pull_request);
    let moves = world.tracks(|tracker| tracker.show(unit).unwrap().1);
    let last = moves.last().unwrap();
    assert_eq!((last.event, last.to), (Event::Settle, State::Done));
    assert_eq!(last.actor, tracker::KEEPER_ACTOR);
    let store = world.harness.store();
    let landed = tracker::landed_commit(store.sql().unwrap(), unit).unwrap();
    assert_eq!(landed, Some(merged.clone()));
    assert_eq!(world.harness.claim_next("lane-2").unit.id, needs_it);
    assert_eq!(world.looks(), []);
    assert_eq!(world.landed_in_the_news(), [(Some(unit), Some(merged))]);
}

#[test]
fn a_pull_request_open_closed_or_merged_into_another_branch_changes_nothing() {
    let world = World::new();
    let (open, _) = world.stuck_with_a_pull_request("open");
    let (closed, its) = world.stuck_with_a_pull_request("closed");
    world.gh.run(&["pr", "close", &its.to_string()]);
    let (elsewhere, its) = world.stuck_with_a_pull_request("elsewhere");
    std::fs::write(world.gh.pr(its).join("base"), "release\n").unwrap();
    world.gh.owner_merges(its, "--squash");
    assert_eq!(world.looks(), []);
    for unit in [open, closed, elsewhere] {
        assert_eq!(world.stands(unit), State::Stuck);
    }
}

#[test]
fn github_is_asked_once_for_all_units_set_aside_and_not_when_there_are_none() {
    let world = World::new();
    let never_opened = world.harness.claim("never opened one").unit.id;
    world.gets_stuck(never_opened);
    let (claimed, of_the_claimed) = world.claimed_with_a_pull_request("claimed");
    world.gh.owner_merges(of_the_claimed, "--squash");
    let asked = world.gh.calls().len();
    assert_eq!(world.looks(), []);
    assert_eq!(world.gh.calls().len(), asked);
    assert_eq!(world.stands(claimed), State::Claimed);

    let (stuck, first) = world.stuck_with_a_pull_request("stuck");
    let (parked, second) = world.stuck_with_a_pull_request("parked");
    let now = world.harness.clock.now();
    world.tracks(|tracker| tracker.park(parked, "", now).unwrap());
    for number in [first, second] {
        world.gh.owner_merges(number, "--squash");
    }
    let asked = world.gh.calls().len();
    assert_eq!(world.looks(), [stuck, parked]);
    assert_eq!(world.gh.calls().len(), asked + 1);
}

#[test]
fn a_pull_request_github_does_not_know_holds_up_no_other() {
    let world = World::new();
    let unknown = world.harness.claim("unknown").unit.id;
    world.records(unknown, 99);
    world.gets_stuck(unknown);
    let (unit, pull_request) = world.stuck_with_a_pull_request("map");
    world.gh.owner_merges(pull_request, "--squash");
    assert_eq!(world.looks(), [unit]);
    assert_eq!(world.stands(unknown), State::Stuck);
}

#[test]
fn a_unit_requeued_while_github_was_asked_is_left_to_its_program() {
    let world = World::new();
    let (unit, _) = world.stuck_with_a_pull_request("map");
    let mut store = world.harness.store();
    let seen = tracker::set_aside_opened(store.sql().unwrap()).unwrap();
    let now = world.harness.clock.now();
    let mut settles = || {
        Tracker::new(&mut store)
            .settle_merged(&seen[0], "c", now)
            .unwrap()
    };
    world.tracks(|tracker| tracker.requeue(unit, "again", now).unwrap());
    assert_eq!(settles(), None);
    assert_eq!(world.stands(unit), State::Queued);
    world.harness.claim_next("lane-2");
    world.gets_stuck(unit);
    assert_eq!(settles(), None);
    assert_eq!(world.stands(unit), State::Stuck);
}

#[test]
fn a_merge_from_before_a_person_sent_the_unit_back_does_not_finish_it() {
    let world = World::new();
    let (unit, pull_request) = world.stuck_with_a_pull_request("map");
    world.gh.owner_merges(pull_request, "--squash");
    world.a_minute_passes();
    let now = world.harness.clock.now();
    world.tracks(|tracker| tracker.requeue(unit, "half is missing", now).unwrap());
    world.harness.claim_next("lane-2");
    world.gets_stuck(unit);
    assert_eq!(world.looks(), []);
    assert_eq!(world.stands(unit), State::Stuck);
}

#[test]
fn the_keeper_looks_at_once_and_then_every_five_minutes_also_after_a_look_that_failed() {
    let harness = Harness::new();
    let up = Up {
        lanes: Some(1),
        ..Up::default()
    };
    Runs::new(&mut harness.store())
        .up(&up, harness.clock.now())
        .unwrap();
    for member in ["member lane-1", "member lander"] {
        harness.check_ends(
            member,
            vec![os::Observed::Running {
                pid: 7,
                memory_in_use: None,
            }],
        );
    }
    let mut store = harness.store();
    let launch = |member: lane::Member, _: &tracker::Run| jobs::Request {
        merge_check: false,
        sandbox: None,
        command: vec![String::from("member"), member.to_string()],
        dir: harness.root.clone(),
        env: Default::default(),
        output_dir: harness.state_dir.join(lane::JOBS_DIR),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: Duration::from_secs(1),
        time_limit: None,
        tag: None,
    };
    let (looked, looks) = mpsc::channel();
    let mut keeper = Keeper::new(
        &mut store,
        &*harness.os,
        &*harness.clock,
        &launch,
        support::first_build(),
        &support::installed_first_build,
    )
    .looking_for_merges(move || {
        looked.send(()).unwrap();
        Err(String::from("GitHub gave no answer"))
    });
    let mut looks_within = |keeps: usize| {
        (0..keeps).any(|_| {
            keeper.keep(&mut || Ok(())).unwrap();
            looks.recv_timeout(Duration::from_millis(50)).is_ok()
        })
    };
    for _ in 0..3 {
        assert!(looks_within(LOOKS_AT_MOST));
        harness
            .clock
            .advance(LOOKS_FOR_MERGES_EVERY - SignedDuration::from_secs(1));
        assert!(!looks_within(2));
        harness.clock.advance(SignedDuration::from_secs(1));
    }
}

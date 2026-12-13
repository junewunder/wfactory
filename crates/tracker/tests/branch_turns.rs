#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use store::Store;
use tracker::{BranchTurns, CandidateId, Error, HandOff, Tracker, TurnAsked, TurnId, UnitId};
use uuid::Uuid;

const MAIN: &str = "main";

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
    (dir, store)
}

fn handed(store: &mut Store, title: &str) -> (UnitId, CandidateId) {
    let mut tracker = Tracker::new(store);
    let id = tracker.add(title, "", "unit", at(0)).unwrap();
    let claim = tracker
        .claim("lane", SignedDuration::from_secs(60), at(0))
        .unwrap()
        .unwrap();
    let (_, candidate) = tracker
        .hand_off(
            id,
            claim.attempt,
            &HandOff {
                commit: format!("{title}-1"),
                base: String::from("base"),
                checked: json!({}),
                checks: json!([]),
                scope: None,
            },
            at(0),
        )
        .unwrap();
    (id, candidate)
}

struct Queue {
    _dir: tempfile::TempDir,
    store: Store,
    unit: UnitId,
    candidate: CandidateId,
    second: i64,
}

impl Queue {
    fn new() -> Queue {
        let (dir, mut store) = store();
        let (unit, candidate) = handed(&mut store, "a");
        Queue {
            _dir: dir,
            store,
            unit,
            candidate,
            second: 0,
        }
    }

    fn ask_on(&mut self, branch: &str, lander: Option<&str>, alone: bool) -> TurnId {
        self.second += 1;
        let second = self.second;
        BranchTurns::new(&mut self.store)
            .ask(
                &TurnAsked {
                    branch,
                    lander,
                    alone,
                    unit: self.unit,
                    candidate: self.candidate,
                },
                || at(second),
            )
            .unwrap()
    }

    fn ask(&mut self, lander: &str) -> TurnId {
        self.ask_on(MAIN, Some(lander), lander == "shared")
    }

    fn may_go(&mut self, turn: TurnId) -> bool {
        BranchTurns::new(&mut self.store).may_go(turn).unwrap()
    }

    fn give_back(&mut self, turn: TurnId) -> bool {
        BranchTurns::new(&mut self.store).give_back(turn).unwrap()
    }

    fn order(&mut self, branch: &str) -> Vec<(Option<String>, bool)> {
        BranchTurns::new(&mut self.store)
            .on_branch(branch)
            .unwrap()
            .into_iter()
            .map(|turn| (turn.lander, turn.may_go))
            .collect()
    }
}

fn lander(name: &str, may_go: bool) -> (Option<String>, bool) {
    (Some(String::from(name)), may_go)
}

#[test]
fn turns_of_unit_scopes_go_side_by_side() {
    let mut queue = Queue::new();
    let zelda = queue.ask("zelda");
    let link = queue.ask("link");
    assert!(queue.may_go(zelda));
    assert!(queue.may_go(link));
    assert_eq!(
        queue.order(MAIN),
        [lander("zelda", true), lander("link", true)]
    );
}

#[test]
fn a_turn_alone_waits_for_every_turn_ahead_of_it() {
    let mut queue = Queue::new();
    let zelda = queue.ask("zelda");
    let link = queue.ask("link");
    let shared = queue.ask("shared");
    assert!(!queue.may_go(shared));
    assert!(queue.give_back(zelda));
    assert!(!queue.may_go(shared));
    assert!(queue.give_back(link));
    assert!(queue.may_go(shared));
    assert!(!queue.give_back(link));
}

#[test]
fn turns_behind_a_turn_alone_wait_for_it_so_neither_side_starves_the_other() {
    let mut queue = Queue::new();
    let zelda = queue.ask("zelda");
    let shared = queue.ask("shared");
    let link = queue.ask("link");
    let unscoped_alone = queue.ask_on(MAIN, None, true);
    assert_eq!(
        queue.order(MAIN),
        [
            lander("zelda", true),
            lander("shared", false),
            lander("link", false),
            (None, false)
        ]
    );
    let ganon = queue.ask("ganon");
    assert!(!queue.may_go(ganon));
    assert!(queue.give_back(zelda));
    assert!(queue.may_go(shared));
    assert!(!queue.may_go(link));
    assert!(queue.give_back(shared));
    assert!(queue.may_go(link));
    assert!(!queue.may_go(unscoped_alone));
    assert!(!queue.may_go(ganon));
    assert!(queue.give_back(link));
    assert!(queue.may_go(unscoped_alone));
    assert!(queue.give_back(unscoped_alone));
    assert!(queue.may_go(ganon));
}

#[test]
fn asking_again_replaces_the_landers_old_turn_and_goes_to_the_back() {
    let mut queue = Queue::new();
    let first = queue.ask("zelda");
    queue.ask("shared");
    let again = queue.ask("zelda");
    assert!(again > first);
    assert_eq!(
        queue.order(MAIN),
        [lander("shared", true), lander("zelda", false)]
    );
    let gone = BranchTurns::new(&mut queue.store).may_go(first);
    assert!(matches!(gone, Err(Error::TurnGone { id }) if id == first));
    assert_eq!(
        gone.unwrap_err().to_string(),
        format!(
            "turn {first} on the branch is no longer in its queue: it was given back, or removed when its lander's lock was found free; ask for a new turn"
        )
    );
    let unscoped = queue.ask_on(MAIN, None, true);
    let unscoped_again = queue.ask_on(MAIN, None, true);
    assert!(unscoped_again > unscoped);
    assert_eq!(queue.order(MAIN).len(), 3);
}

#[test]
fn a_dead_landers_turn_is_removed_and_the_turns_behind_it_may_go() {
    let mut queue = Queue::new();
    let zelda = queue.ask("zelda");
    let shared = queue.ask("shared");
    let link = queue.ask("link");
    let other_branch = queue.ask_on("release", Some("zelda"), false);
    assert!(!queue.may_go(shared));
    let removed = BranchTurns::new(&mut queue.store)
        .remove_dead(MAIN, &|lander| lander == Some("zelda"))
        .unwrap();
    assert_eq!(
        removed.iter().map(|turn| turn.id).collect::<Vec<_>>(),
        [zelda]
    );
    assert_eq!(removed[0].branch, MAIN);
    assert!(queue.may_go(shared));
    assert!(!queue.may_go(link));
    assert!(queue.may_go(other_branch));
    let none = BranchTurns::new(&mut queue.store)
        .remove_dead(MAIN, &|lander| lander == Some("zelda"))
        .unwrap();
    assert!(none.is_empty());
}

#[test]
fn branches_do_not_affect_each_others_turns() {
    let mut queue = Queue::new();
    let shared_on_main = queue.ask_on(MAIN, Some("shared"), true);
    let zelda_on_release = queue.ask_on("release", Some("zelda"), false);
    let shared_on_release = queue.ask_on("release", Some("shared"), true);
    let zelda_on_main = queue.ask_on(MAIN, Some("zelda"), false);
    assert!(queue.may_go(shared_on_main));
    assert!(queue.may_go(zelda_on_release));
    assert!(!queue.may_go(shared_on_release));
    assert!(!queue.may_go(zelda_on_main));
    assert!(queue.give_back(zelda_on_release));
    assert!(queue.may_go(shared_on_release));
    assert!(!queue.may_go(zelda_on_main));
    assert_eq!(queue.order("release"), [lander("shared", true)]);
}

#[test]
fn a_turn_keeps_who_asked_it_and_when() {
    let mut queue = Queue::new();
    let id = queue.ask("zelda");
    let turns = BranchTurns::new(&mut queue.store).on_branch(MAIN).unwrap();
    let turn = &turns[0];
    assert_eq!(
        (
            turn.id,
            turn.lander.as_deref(),
            turn.alone,
            turn.unit,
            turn.candidate,
            turn.asked_at
        ),
        (id, Some("zelda"), false, queue.unit, queue.candidate, at(1))
    );
}

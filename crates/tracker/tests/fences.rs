#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use machines::unit::State;
use serde_json::json;
use store::Store;
use tracker::{Claim, Error, FencePullRequest, NewFence, Outside, Tracker, Wait, fence_of};
use uuid::Uuid;

const TTL: SignedDuration = SignedDuration::from_mins(30);
const CLAIM: &str = "0123456789abcdef0123456789abcdef01234567";
const LATER_CLAIM: &str = "89abcdef0123456789abcdef0123456789abcdef";

fn at(minute: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + minute * 60).unwrap()
}

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
    (dir, store)
}

fn issue(number: u64) -> Outside {
    Outside {
        payload: Some(json!({ "repo": "owner/repo", "number": number })),
        ..Outside::new(
            &format!("github:owner/repo#{number}"),
            &format!("issue {number}"),
            "issue",
        )
    }
}

fn fence(number: u64, claim: &str) -> NewFence {
    NewFence {
        repo: String::from("owner/repo"),
        issue: number,
        claim: claim.to_owned(),
    }
}

fn claimed(outcome: Result<Claim, Wait>) -> Claim {
    match outcome {
        Ok(claim) => claim,
        Err(wait) => panic!("expected a claim, got {wait}"),
    }
}

fn opened(number: u64) -> FencePullRequest {
    FencePullRequest {
        number,
        url: format!("https://github.test/owner/repo/pull/{number}"),
    }
}

#[test]
fn a_fenced_claim_records_its_claim_commit_with_the_unit_in_the_same_transaction() {
    let (_dir, mut store) = store();
    let claim = claimed(
        Tracker::new(&mut store)
            .claim_outside_fenced("lane-1", TTL, at(0), &issue(5), &fence(5, CLAIM))
            .unwrap(),
    );
    let held = fence_of(store.sql().unwrap(), claim.unit.id)
        .unwrap()
        .unwrap();
    assert_eq!(held.branch, "wf/github-owner-repo-5");
    assert_eq!(held.claim, CLAIM);
    assert_eq!(held.issue, 5);
    assert_eq!(held.pull_request, None);
    Tracker::new(&mut store)
        .fence_opened(claim.unit.id, claim.attempt, &opened(9))
        .unwrap();
    let held = fence_of(store.sql().unwrap(), claim.unit.id)
        .unwrap()
        .unwrap();
    assert_eq!(held.pull_request, Some(opened(9)));
}

#[test]
fn a_unit_taken_again_keeps_the_claim_commit_its_branch_was_pushed_with() {
    let (_dir, mut store) = store();
    let first = claimed(
        Tracker::new(&mut store)
            .claim_outside_fenced("lane-1", TTL, at(0), &issue(5), &fence(5, CLAIM))
            .unwrap(),
    );
    Tracker::new(&mut store)
        .let_go(first.unit.id, first.attempt, "later", at(1))
        .unwrap();
    let again = claimed(
        Tracker::new(&mut store)
            .claim_outside_fenced("lane-2", TTL, at(2), &issue(5), &fence(5, LATER_CLAIM))
            .unwrap(),
    );
    assert_eq!(again.unit.id, first.unit.id);
    let held = fence_of(store.sql().unwrap(), again.unit.id)
        .unwrap()
        .unwrap();
    assert_eq!(held.claim, CLAIM);
    Tracker::new(&mut store)
        .fence_opened(
            again.unit.id,
            again.attempt,
            &FencePullRequest {
                number: 3,
                url: String::from("https://github.test/owner/repo/pull/3"),
            },
        )
        .unwrap();
    let refused = store
        .sql()
        .unwrap()
        .execute(
            "UPDATE fence SET claim = ?1 WHERE unit = ?2",
            rusqlite::params![LATER_CLAIM, again.unit.id.0],
        )
        .unwrap_err()
        .to_string();
    assert!(refused.contains("keeps the claim commit"), "{refused}");
}

#[test]
fn a_takeover_before_the_draft_opens_dates_the_claim_again_and_never_its_issue() {
    let (_dir, mut store) = store();
    let claim = claimed(
        Tracker::new(&mut store)
            .claim_outside_fenced("lane-1", TTL, at(0), &issue(6), &fence(6, CLAIM))
            .unwrap(),
    );
    Tracker::new(&mut store)
        .fence_reclaimed(claim.unit.id, claim.attempt, LATER_CLAIM)
        .unwrap();
    let held = fence_of(store.sql().unwrap(), claim.unit.id)
        .unwrap()
        .unwrap();
    assert_eq!(held.claim, LATER_CLAIM);
    let refused = store
        .sql()
        .unwrap()
        .execute(
            "UPDATE fence SET issue = 7 WHERE unit = ?1",
            rusqlite::params![claim.unit.id.0],
        )
        .unwrap_err()
        .to_string();
    assert!(refused.contains("keeps the issue"), "{refused}");
}

#[test]
fn a_fence_lost_at_rest_drops_its_unit_only_while_no_lane_works_it_and_the_claim_is_the_same() {
    let (_dir, mut store) = store();
    let claim = claimed(
        Tracker::new(&mut store)
            .claim_outside_fenced("lane-1", TTL, at(0), &issue(5), &fence(5, CLAIM))
            .unwrap(),
    );
    let id = claim.unit.id;
    let held = fence_of(store.sql().unwrap(), id).unwrap().unwrap();
    let mut tracker = Tracker::new(&mut store);
    assert_eq!(tracker.lose_at_rest(&held, "taken", at(1)).unwrap(), None);
    tracker.release(id, claim.attempt, "later", at(2)).unwrap();
    let earlier = tracker::Fence {
        claim: LATER_CLAIM.to_owned(),
        ..held.clone()
    };
    assert_eq!(
        tracker.lose_at_rest(&earlier, "taken", at(3)).unwrap(),
        None
    );
    let lost = tracker
        .lose_at_rest(&held, "taken", at(4))
        .unwrap()
        .unwrap();
    assert_eq!(lost.state, State::Dropped);
    assert_eq!(tracker.show(id).unwrap().1.last().unwrap().note, "taken");
    assert_eq!(tracker.lose_at_rest(&held, "again", at(5)).unwrap(), None);
}

#[test]
fn a_lost_fence_lets_go_and_drops_in_one_transaction_and_frees_the_key() {
    let (_dir, mut store) = store();
    let claim = claimed(
        Tracker::new(&mut store)
            .claim_outside_fenced("lane-1", TTL, at(0), &issue(5), &fence(5, CLAIM))
            .unwrap(),
    );
    let lost = Tracker::new(&mut store)
        .lose(
            claim.unit.id,
            claim.attempt,
            "another machine holds wf/github-owner-repo-5",
            at(1),
        )
        .unwrap();
    assert_eq!(lost.state, State::Dropped);
    assert_eq!(lost.holder, None);
    let history = Tracker::new(&mut store).show(claim.unit.id).unwrap().1;
    let events: Vec<String> = history.iter().map(|row| row.event.to_string()).collect();
    assert_eq!(events, ["claim", "release", "drop"]);
    assert_eq!(history[1].at, history[2].at);
    let stale = Tracker::new(&mut store)
        .lose(claim.unit.id, claim.attempt, "again", at(2))
        .unwrap_err();
    assert!(matches!(stale, Error::Stale { .. }), "{stale}");
    let fresh = claimed(
        Tracker::new(&mut store)
            .claim_outside_fenced("lane-1", TTL, at(3), &issue(5), &fence(5, LATER_CLAIM))
            .unwrap(),
    );
    assert_ne!(fresh.unit.id, claim.unit.id);
}

#[test]
fn setting_a_fenced_unit_aside_forgets_its_pull_request_so_unparking_opens_one_again() {
    let (_dir, mut store) = store();
    let claim = claimed(
        Tracker::new(&mut store)
            .claim_outside_fenced("lane-1", TTL, at(0), &issue(5), &fence(5, CLAIM))
            .unwrap(),
    );
    Tracker::new(&mut store)
        .fence_opened_beside(
            claim.unit.id,
            claim.attempt,
            &opened(9),
            &[opened(7), opened(8)],
        )
        .unwrap();
    let beside = |store: &Store| {
        tracker::pull_requests_beside_claim(store.sql().unwrap(), claim.unit.id).unwrap()
    };
    assert_eq!(beside(&store), [opened(7), opened(8)]);
    Tracker::new(&mut store)
        .set_aside(claim.unit.id, claim.attempt, "the owner closed it", at(1))
        .unwrap();
    let held = fence_of(store.sql().unwrap(), claim.unit.id)
        .unwrap()
        .unwrap();
    assert_eq!(held.pull_request, None);
    assert!(
        beside(&store).is_empty(),
        "forget the other pull requests with the draft"
    );
    assert_eq!(held.claim, CLAIM);
}

#[test]
fn a_pull_request_is_recorded_only_by_the_attempt_that_holds_the_unit() {
    let (_dir, mut store) = store();
    let claim = claimed(
        Tracker::new(&mut store)
            .claim_outside_fenced("lane-1", TTL, at(0), &issue(5), &fence(5, CLAIM))
            .unwrap(),
    );
    Tracker::new(&mut store)
        .let_go(claim.unit.id, claim.attempt, "later", at(1))
        .unwrap();
    let stale = Tracker::new(&mut store)
        .fence_opened(claim.unit.id, claim.attempt, &opened(9))
        .unwrap_err();
    assert!(matches!(stale, Error::Stale { .. }), "{stale}");
    let plain = claimed(
        Tracker::new(&mut store)
            .claim_outside("lane-1", TTL, at(2), &[issue(6)])
            .unwrap(),
    );
    let none = Tracker::new(&mut store)
        .fence_opened(plain.unit.id, plain.attempt, &opened(10))
        .unwrap_err();
    assert!(none.to_string().contains("Issues::take_first"), "{none}");
}

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use jiff::{SignedDuration, Timestamp};
use machines::unit::State;
use serde_json::json;
use store::Store;
use tracker::{Claim, Error, LabelFilter, NewUnit, Outside, Runs, Tracker, Up, Wait};
use uuid::Uuid;

const TTL: SignedDuration = SignedDuration::from_mins(30);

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
        body: format!("the body of issue {number}"),
        payload: Some(json!({ "repo": "owner/repo", "number": number })),
        ..Outside::new(
            &format!("github:owner/repo#{number}"),
            &format!("issue {number}"),
            "issue",
        )
    }
}

fn claimed(outcome: Result<Claim, Wait>) -> Claim {
    match outcome {
        Ok(claim) => claim,
        Err(wait) => panic!("expected a claim, got {wait}"),
    }
}

#[test]
fn an_outside_item_is_added_and_claimed_in_one_go_under_its_key() {
    let (_dir, mut store) = store();
    let claim = claimed(
        Tracker::new(&mut store)
            .claim_outside("lane-1", TTL, at(0), &[issue(28)])
            .unwrap(),
    );
    assert_eq!(claim.attempt, 1);
    assert_eq!(claim.unit.state, State::Claimed);
    assert_eq!(claim.unit.holder.as_deref(), Some("lane-1"));
    assert_eq!(claim.unit.key.as_deref(), Some("github:owner/repo#28"));
    assert_eq!(claim.unit.kind, "issue");
    assert_eq!(claim.unit.body, "the body of issue 28");
    assert_eq!(claim.unit.payload["number"], 28);
    let history = Tracker::new(&mut store).show(claim.unit.id).unwrap().1;
    let events: Vec<String> = history.iter().map(|row| row.event.to_string()).collect();
    assert_eq!(events, ["claim"]);
}

#[test]
fn an_item_another_lane_holds_is_passed_over_for_the_next() {
    let (_dir, mut store) = store();
    let first = claimed(
        Tracker::new(&mut store)
            .claim_outside("lane-1", TTL, at(0), &[issue(28), issue(29)])
            .unwrap(),
    );
    let second = claimed(
        Tracker::new(&mut store)
            .claim_outside("lane-2", TTL, at(1), &[issue(28), issue(29)])
            .unwrap(),
    );
    assert_eq!(first.unit.key.as_deref(), Some("github:owner/repo#28"));
    assert_eq!(second.unit.key.as_deref(), Some("github:owner/repo#29"));
    let third = Tracker::new(&mut store)
        .claim_outside("lane-3", TTL, at(2), &[issue(28), issue(29)])
        .unwrap();
    assert_eq!(third, Err(Wait::Empty));
    let units = Tracker::new(&mut store).list(None).unwrap();
    assert_eq!(units.len(), 2, "no item gets a second unit");
}

#[test]
fn an_item_handed_back_is_claimed_again_as_the_same_unit() {
    let (_dir, mut store) = store();
    let first = claimed(
        Tracker::new(&mut store)
            .claim_outside("lane-1", TTL, at(0), &[issue(28)])
            .unwrap(),
    );
    Tracker::new(&mut store)
        .release(first.unit.id, 1, "try again", at(1))
        .unwrap();
    let again = claimed(
        Tracker::new(&mut store)
            .claim_outside("lane-2", TTL, at(2), &[issue(28)])
            .unwrap(),
    );
    assert_eq!(again.unit.id, first.unit.id);
    assert_eq!(again.attempt, 2);
}

#[test]
fn an_item_still_listed_after_its_unit_finished_is_not_taken_again_until_that_unit_is_dropped() {
    let (_dir, mut store) = store();
    let first = claimed(
        Tracker::new(&mut store)
            .claim_outside("lane-1", TTL, at(0), &[issue(28)])
            .unwrap(),
    );
    Tracker::new(&mut store)
        .finish(first.unit.id, 1, "did it", at(1))
        .unwrap();
    let again = Tracker::new(&mut store)
        .claim_outside("lane-1", TTL, at(2), &[issue(28)])
        .unwrap();
    assert_eq!(again, Err(Wait::Empty));
}

#[test]
fn a_dropped_unit_lets_its_item_be_taken_again_as_a_new_unit() {
    let (_dir, mut store) = store();
    let first = claimed(
        Tracker::new(&mut store)
            .claim_outside("lane-1", TTL, at(0), &[issue(28)])
            .unwrap(),
    );
    Tracker::new(&mut store)
        .release(first.unit.id, 1, "later", at(1))
        .unwrap();
    Tracker::new(&mut store)
        .drop_unit(first.unit.id, "start over", at(2))
        .unwrap();
    let again = claimed(
        Tracker::new(&mut store)
            .claim_outside("lane-1", TTL, at(3), &[issue(28)])
            .unwrap(),
    );
    assert_ne!(again.unit.id, first.unit.id);
    assert_eq!(again.attempt, 1);
}

#[test]
fn an_item_the_lanes_labels_would_hand_back_is_refused_naming_the_fix() {
    let (_dir, mut store) = store();
    let refused = Tracker::new(&mut store)
        .with_labels(LabelFilter::only(["github"]))
        .claim_outside("lane-1", TTL, at(0), &[issue(28)])
        .unwrap_err();
    assert!(
        matches!(refused, Error::OutsideLabels { ref key, .. } if key == "github:owner/repo#28")
    );
    assert!(refused.to_string().contains("give its Outside a label"));
    let labelled = Outside {
        labels: vec![String::from("github")],
        ..issue(28)
    };
    claimed(
        Tracker::new(&mut store)
            .with_labels(LabelFilter::only(["github"]))
            .claim_outside("lane-1", TTL, at(0), &[labelled])
            .unwrap(),
    );
}

#[test]
fn an_item_of_a_kind_that_wont_fit_is_passed_over() {
    let (_dir, mut store) = store();
    let mut quick = issue(30);
    quick.kind = String::from("quick");
    let wont_fit = Tracker::new(&mut store)
        .with_too_long(vec![String::from("issue")])
        .claim_outside("lane-1", TTL, at(0), &[issue(28)])
        .unwrap();
    assert_eq!(wont_fit, Err(Wait::NothingFits { queued: 1 }));
    let claim = claimed(
        Tracker::new(&mut store)
            .with_too_long(vec![String::from("issue")])
            .claim_outside("lane-1", TTL, at(0), &[issue(28), quick])
            .unwrap(),
    );
    assert_eq!(claim.unit.kind, "quick");
}

#[test]
fn an_outside_claim_waits_while_the_landing_queue_is_full() {
    let (_dir, mut store) = store();
    let first = claimed(
        Tracker::new(&mut store)
            .claim_outside("lane-1", TTL, at(0), &[issue(28)])
            .unwrap(),
    );
    Tracker::new(&mut store)
        .hand_off(
            first.unit.id,
            1,
            &tracker::HandOff {
                commit: "a".repeat(40),
                base: "b".repeat(40),
                checked: json!([]),
                checks: json!([]),
                scope: None,
            },
            at(1),
        )
        .unwrap();
    let full = Tracker::new(&mut store)
        .with_queue_cap(1)
        .claim_outside("lane-1", TTL, at(2), &[issue(29)])
        .unwrap();
    assert!(matches!(full, Err(Wait::QueueFull { .. })), "{full:?}");
    assert_eq!(Tracker::new(&mut store).list(None).unwrap().len(), 1);
}

#[test]
fn a_queued_store_unit_and_an_outside_item_never_share_a_claim() {
    let (_dir, mut store) = store();
    Tracker::new(&mut store)
        .add_unit(
            &NewUnit {
                title: "grind one",
                kind: "grind",
                ..NewUnit::default()
            },
            at(0),
        )
        .unwrap();
    let outside = claimed(
        Tracker::new(&mut store)
            .claim_outside("lane-1", TTL, at(0), &[issue(28)])
            .unwrap(),
    );
    let queued = claimed(
        Tracker::new(&mut store)
            .claim("lane-2", TTL, at(0))
            .unwrap(),
    );
    assert_eq!(outside.unit.kind, "issue");
    assert_eq!(queued.unit.kind, "grind");
}

#[test]
fn a_kinds_labels_narrow_the_lanes_and_name_nothing_when_they_share_none() {
    let lane = LabelFilter {
        only: vec![String::from("a"), String::from("b")],
        not: vec![String::from("x")],
    };
    assert_eq!(
        lane.narrowed_by(&LabelFilter::not(["github"])),
        Some(LabelFilter {
            only: vec![String::from("a"), String::from("b")],
            not: vec![String::from("x"), String::from("github")],
        })
    );
    assert_eq!(
        lane.narrowed_by(&LabelFilter::only(["b", "c"])),
        Some(LabelFilter {
            only: vec![String::from("b")],
            not: vec![String::from("x")],
        })
    );
    assert_eq!(lane.narrowed_by(&LabelFilter::only(["c"])), None);
    assert_eq!(
        LabelFilter::default().narrowed_by(&LabelFilter::only(["c"])),
        Some(LabelFilter::only(["c"]))
    );
}

#[test]
fn a_run_names_the_kind_of_each_lane_and_keeps_it_through_a_change() {
    let (_dir, mut store) = store();
    let kinds = vec![
        String::from("grind"),
        String::from("grind"),
        String::from("issues"),
    ];
    let opened = Runs::new(&mut store)
        .up(
            &Up {
                lanes: Some(3),
                kinds: Some(kinds.clone()),
                ..Up::default()
            },
            at(0),
        )
        .unwrap();
    assert_eq!(opened.run.kinds, kinds);
    assert_eq!(opened.run.kind_of(1), Some("grind"));
    assert_eq!(opened.run.kind_of(3), Some("issues"));
    assert_eq!(opened.run.kind_of(4), None);
    assert_eq!(opened.run.kind_of(0), None);
    let changed = Runs::new(&mut store)
        .up(
            &Up {
                lanes: Some(4),
                ..Up::default()
            },
            at(1),
        )
        .unwrap();
    assert_eq!(changed.run.lanes, 4);
    assert_eq!(changed.run.kinds, kinds, "--lanes alone keeps the kinds");
    assert_eq!(changed.run.kind_of(4), None);
}

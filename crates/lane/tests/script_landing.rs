#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/script_landing.rs"]
mod driver;
mod support;

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::mpsc::channel;
use std::time::Duration;

use driver::{Landing, land, land_with, works_its_change};
use synthetic::{ChangeId, Plan, Script};

fn independent(changes: usize) -> Script {
    Script::generate(&Plan {
        seed: 415,
        independent: changes,
        ..Plan::default()
    })
}

fn assert_landed_independently(landing: &Landing) {
    landing.assert_every_change_landed_once();
    landing.assert_the_check_passes_at_every_commit();
    assert_eq!(landing.merged_as_another_change(), []);
    for change in landing.script.changes() {
        assert_eq!(
            landing.times_asked_to_merge(&change.id),
            1,
            "{}: {:?}",
            change.id,
            landing.asked
        );
    }
}

#[test]
fn six_independent_changes_on_two_lanes_each_land_once_as_their_own_units_change() {
    assert_landed_independently(&land(independent(6), 2));
}

#[test]
#[ignore = "lands fifty changes: start the job land_fifty"]
fn fifty_independent_changes_on_four_lanes_each_land_once_as_their_own_units_change() {
    assert_landed_independently(&land(independent(50), 4));
}

#[test]
fn a_session_settles_the_conflict_its_script_makes_and_both_changes_land() {
    let landing = land(
        Script::generate(&Plan {
            seed: 415,
            conflicting_pairs: 1,
            ..Plan::default()
        }),
        2,
    );
    landing.assert_every_change_landed_once();
    landing.assert_the_check_passes_at_every_commit();
    assert_eq!(landing.merged_as_another_change(), []);
}

#[test]
fn sessions_that_take_changes_in_queue_order_are_caught_merging_another_units_change() {
    let script = independent(2);
    let ids: Vec<ChangeId> = script.changes().iter().map(|one| one.id.clone()).collect();
    let first = ids[0].clone();
    let queue = Mutex::new(VecDeque::from(script.changes().to_vec()));
    let (took, other_took) = channel();
    let other_took = Mutex::new(other_took);
    let landing = land_with(script, 2, move |script, own, tree| {
        let next = || queue.lock().unwrap().pop_front().unwrap();
        let taken = if own.id == first {
            other_took
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(60))
                .expect("the second lane starts its session while the first one's is open");
            next()
        } else {
            let taken = next();
            took.send(()).unwrap();
            taken
        };
        works_its_change(script, &taken, tree)
    });
    landing.assert_every_change_landed_once();
    assert_eq!(landing.merged_as_another_change(), ids);
}

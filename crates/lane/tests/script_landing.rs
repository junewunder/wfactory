#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/script_landing.rs"]
mod driver;
mod support;

use std::collections::{BTreeSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::mpsc::channel;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use driver::{
    LANDS_WITHIN_BOUNDS, Landing, STOPS_AT_THE_FIRST_CONFLICT, keeps_only_its_own_side, land,
    land_as, land_with, works_its_change,
};
use lane::Program;
use machines::unit::State;
use support::SessionPlan;
use synthetic::{Change, ChangeId, Edit, Plan, Script};
use tracker::Cause;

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

fn crowded(crowds: &[usize]) -> Script {
    Script::generate(&Plan {
        seed: 428,
        crowds: crowds.to_vec(),
        ..Plan::default()
    })
}

fn once_every_lane_has_a_session_open(
    lanes: usize,
    session: impl Fn(&Script, &Change, &Path) -> SessionPlan + Send + Sync + 'static,
) -> impl Fn(&Script, &Change, &Path) -> SessionPlan + Send + Sync + 'static {
    let opened = Mutex::new(0);
    let another = Condvar::new();
    move |script, change, tree| {
        let mut count = opened.lock().unwrap();
        *count += 1;
        another.notify_all();
        let (count, waited) = another
            .wait_timeout_while(count, Duration::from_secs(60), |count| *count < lanes)
            .unwrap();
        assert!(
            !waited.timed_out(),
            "{lanes} lanes never had a session open each"
        );
        drop(count);
        session(script, change, tree)
    }
}

fn two_that_start_together_edit_one_file(script: &Script, lanes: usize) -> bool {
    let first = &script.changes()[..lanes];
    let files: BTreeSet<&str> = first
        .iter()
        .flat_map(|change| &change.edits)
        .map(Edit::path)
        .collect();
    files.len() < first.len()
}

fn land_crowded(
    program: Program,
    crowds: &[usize],
    lanes: usize,
    session: impl Fn(&Script, &Change, &Path) -> SessionPlan + Send + Sync + 'static,
) -> Landing {
    let script = crowded(crowds);
    assert!(
        two_that_start_together_edit_one_file(&script, lanes),
        "no conflict is certain: pick a seed whose first {lanes} changes include two of one crowd"
    );
    let session = once_every_lane_has_a_session_open(lanes, session);
    let landing = land_as(program, script, lanes, session);
    println!("{}", landing.told_by_change());
    landing
}

fn assert_none_is_lost(landing: &Landing) {
    landing.assert_every_change_landed_or_stopped_with_its_reason();
    landing.assert_the_check_passes_at_every_commit();
    let conflicts: usize = landing
        .script
        .changes()
        .iter()
        .map(|change| landing.rounds_of(&change.id).conflicts)
        .sum();
    assert!(conflicts > 0, "no two changes met in a file");
}

fn refusal_of(landing: &Landing) -> String {
    let refused = catch_unwind(AssertUnwindSafe(|| {
        landing.assert_every_change_landed_or_stopped_with_its_reason();
    }));
    *refused.unwrap_err().downcast::<String>().unwrap()
}

#[test]
fn eight_changes_to_the_same_three_files_on_two_lanes_all_land_or_stop_with_a_reason() {
    assert_none_is_lost(&land_crowded(
        LANDS_WITHIN_BOUNDS,
        &[3, 3, 2],
        2,
        works_its_change,
    ));
}

#[test]
#[ignore = "lands thirty changes to the same files: start the job land_thirty"]
fn thirty_changes_to_the_same_three_files_on_four_lanes_all_land_or_stop_with_a_reason() {
    assert_none_is_lost(&land_crowded(
        LANDS_WITHIN_BOUNDS,
        &[10, 10, 10],
        4,
        works_its_change,
    ));
}

#[test]
fn resolutions_that_keep_only_their_own_side_are_caught_with_the_change_they_lost_named() {
    let landing = land_crowded(LANDS_WITHIN_BOUNDS, &[3], 2, keeps_only_its_own_side);
    landing.assert_every_change_landed_once();
    landing.assert_the_check_passes_at_every_commit();
    let refusal = refusal_of(&landing);
    let tip = |file: &str| support::remote_file(&landing.harness, file);
    let (kept, lost): (Vec<&Change>, Vec<&Change>) =
        landing.script.changes().iter().partition(|change| {
            change.edits.iter().all(|edit| match edit {
                Edit::AppendLine { path, line } => tip(path).lines().any(|held| held == line),
                other => panic!("a crowd only appends lines: {other:?}"),
            })
        });
    assert!(!lost.is_empty());
    let named =
        |change: &Change| refusal.contains(&format!("{} ({}) ended done", change.title, change.id));
    assert!(lost.into_iter().all(named), "{refusal}");
    assert!(!kept.into_iter().any(named), "{refusal}");
}

#[test]
fn a_change_that_runs_out_of_conflict_rounds_is_stuck_with_its_work_on_its_branch() {
    let landing = land_crowded(STOPS_AT_THE_FIRST_CONFLICT, &[2], 2, works_its_change);
    landing.assert_every_change_landed_or_stopped_with_its_reason();
    let [stuck] = landing.in_state(State::Stuck)[..] else {
        panic!("{:?}", landing.ended);
    };
    let ended = &landing.ended[&stuck.id];
    assert_eq!(ended.cause, Some(Cause::ConflictRounds));
    let branch = landing.harness.store_branch(ended.unit.0);
    support::git(&landing.harness.origin, &["branch", "-q", "-D", &branch]);
    let refusal = refusal_of(&landing);
    assert!(
        refusal.contains(&format!("{} ({}) ended stuck", stuck.title, stuck.id)),
        "{refusal}"
    );
}

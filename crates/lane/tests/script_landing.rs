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
    GATE, LANDS_BY_STACKS, LANDS_WITHIN_BOUNDS, Landing, MERGES_AS_CHECKED, Race,
    STOPS_AT_THE_FIRST_CONFLICT, keeps_only_its_own_side, land, land_as, land_in, land_with,
    pairs_of, repairs_what_is_sent_back, works_its_change,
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

fn breaking(pairs: usize, independent: usize) -> Script {
    Script::generate(&Plan {
        seed: 454,
        breaking_pairs: pairs,
        independent,
        ..Plan::default()
    })
}

fn every_other_pair_has_no_repair(script: &Script) -> Vec<ChangeId> {
    pairs_of(script)
        .into_iter()
        .skip(1)
        .step_by(2)
        .flatten()
        .collect()
}

fn assert_the_second_of_each_pair_is_refused(script: Script, lanes: usize) {
    let unrepaired = every_other_pair_has_no_repair(&script);
    let race = Race {
        program: LANDS_BY_STACKS,
        lands_stacks: true,
        lanes,
        shown_together: pairs_of(&script).into_iter().map(Vec::from).collect(),
    };
    let landing = land_in(script, &race, repairs_what_is_sent_back(unrepaired.clone()));
    landing.assert_both_of_each_pair_passed_before_either_landed();
    landing.assert_the_check_passes_at_every_commit();
    landing.assert_one_merge_per_done_change();

    let number = |change: &Change| landing.pull_requests_of(&change.id)[0];
    let pairs = landing.breaking_pairs();
    for pair in &pairs {
        let [first, second] = pair.map(number);
        let together: Vec<bool> = landing
            .stacks
            .gates
            .iter()
            .filter(|gate| {
                [first, second]
                    .iter()
                    .all(|one| gate.pull_requests.contains(one))
            })
            .map(|gate| gate.passed)
            .collect();
        assert!(
            !together.is_empty() && !together.contains(&true),
            "#{first} and #{second} break each other: {:?}",
            landing.stacks.gates
        );
    }
    let mut sent_back = landing.stacks.sent_back.clone();
    sent_back.sort_unstable();
    let mut seconds: Vec<u64> = pairs.iter().map(|[_, second]| number(second)).collect();
    seconds.sort_unstable();
    assert_eq!(sent_back, seconds);

    let refused: BTreeSet<&ChangeId> = pairs
        .iter()
        .map(|[_, second]| &second.id)
        .filter(|second| unrepaired.contains(second))
        .collect();
    assert!(!refused.is_empty() && refused.len() < pairs.len());
    for (change, ended) in &landing.ended {
        if refused.contains(change) {
            assert_eq!(ended.state, State::Stuck, "{change}: {ended:?}");
            assert!(
                ended.note.contains(&format!("({GATE}: exit status: 1)")),
                "{change} does not name the check: {}",
                ended.note
            );
        } else {
            assert_eq!(ended.state, State::Done, "{change}: {ended:?}");
        }
    }
}

#[test]
fn of_each_breaking_pair_on_two_lanes_the_first_lands_and_the_second_is_repaired_or_stuck() {
    assert_the_second_of_each_pair_is_refused(breaking(2, 2), 2);
}

#[test]
#[ignore = "lands four breaking pairs among eight other changes: start the job land_pairs"]
fn four_breaking_pairs_among_eight_changes_on_four_lanes_never_turn_the_default_branch_red() {
    assert_the_second_of_each_pair_is_refused(breaking(4, 8), 4);
}

#[test]
fn lanes_that_merge_as_checked_turn_the_default_branch_red_at_the_second_of_a_pair() {
    let script = breaking(2, 2);
    let everything = script.changes().iter().map(|one| one.id.clone()).collect();
    let race = Race {
        program: MERGES_AS_CHECKED,
        lands_stacks: false,
        lanes: 2,
        shown_together: vec![everything],
    };
    let landing = land_in(script, &race, repairs_what_is_sent_back(Vec::new()));
    landing.assert_every_change_landed_once();
    landing.assert_both_of_each_pair_passed_before_either_landed();
    let commits = landing.commits_on_the_default_branch();
    let place = |change: &Change| {
        let merged = landing.merge_commit_of(&change.id);
        commits.iter().position(|commit| *commit == merged).unwrap()
    };
    let first_red = landing
        .breaking_pairs()
        .into_iter()
        .map(|[one, other]| place(one).max(place(other)))
        .min()
        .unwrap();
    let (red, said): (Vec<String>, Vec<String>) =
        landing.commits_the_check_fails_at().into_iter().unzip();
    assert_eq!(red, commits[first_red..], "{said:?}");
    assert!(
        said[0].contains("which no file in terms/ defines"),
        "{said:?}"
    );
}

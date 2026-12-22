#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/script_landing.rs"]
mod driver;
mod support;

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::mpsc::channel;
use std::time::Duration;

use driver::{Landing, land, land_meeting, land_with, works_its_change};
use machines::unit::State;
use support::fake_gh::FakeGh;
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
    let landing = land_with(script, 2, move |script, own, spec| {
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
        works_its_change(script, &taken, spec)
    });
    landing.assert_every_change_landed_once();
    assert_eq!(landing.merged_as_another_change(), ids);
}

fn chain_of(links: usize) -> Script {
    Script::generate(&Plan {
        seed: 441,
        chain_lengths: vec![links],
        ..Plan::default()
    })
}

fn assert_landed_in_chain_order(landing: &Landing) {
    landing.assert_every_change_landed_once();
    landing.assert_the_check_passes_at_every_commit();
    let in_chain_order: Vec<String> = landing
        .script
        .changes()
        .iter()
        .map(|link| landing.merge_commit_of(&link.id))
        .collect();
    assert_eq!(
        landing.commits_on_the_default_branch().split_off(1),
        in_chain_order
    );
}

#[test]
fn a_chain_of_four_changes_on_four_lanes_lands_in_chain_order() {
    assert_landed_in_chain_order(&land(chain_of(4), 4));
}

#[test]
#[ignore = "takes over ten seconds: start the job land_fifty, which runs every ignored test here"]
fn a_chain_of_ten_changes_on_four_lanes_lands_in_chain_order() {
    assert_landed_in_chain_order(&land(chain_of(10), 4));
}

const REVERTED: &str = "reverted";

fn reverts_the_tip_once_a_pull_request_is_looked_at(gh: &FakeGh, number: u64) {
    gh.hook_before(
        "pr-view",
        &format!(
            r#"set -e
cd "$FAKE_GH_STATE"
if [ ! -d pr/{number} ]; then
    cp "$0" "hook.$$"
    mv "hook.$$" "${{0%.ran}}"
    exit 0
fi
head=$(git --git-dir="$FAKE_GH_ORIGIN" rev-parse "refs/heads/$(cat pr/{number}/branch)")
git clone -q "$FAKE_GH_ORIGIN" reverter
git -C reverter -c user.name=test -c user.email=test@localhost -c commit.gpgsign=false revert --no-edit -m 1 HEAD
git -C reverter push -q origin HEAD:main
echo "$head $(git -C reverter rev-parse HEAD)" > {REVERTED}"#
        ),
    );
}

#[test]
fn a_link_reverted_after_the_next_ones_gate_passed_leaves_that_one_stuck_and_the_rest_unclaimed() {
    let landing = land_meeting(
        chain_of(10),
        4,
        |gh| reverts_the_tip_once_a_pull_request_is_looked_at(gh, 4),
        works_its_change,
    );
    let links = landing.script.changes();
    let (third, fourth) = (&links[2], &links[3]);
    let reverted = std::fs::read_to_string(landing.gh.state.join(REVERTED)).unwrap();
    let (gated, revert) = reverted.trim().split_once(' ').unwrap();
    let third_merged = landing.merge_commit_of(&third.id);

    assert!(
        landing
            .checks
            .iter()
            .any(|ran| ran.head == gated && ran.passed && ran.default_branch_after == third_merged),
        "no gate of {} passed on {gated} before the revert {revert}: {:?}",
        fourth.id,
        landing.checks
    );
    assert!(
        landing
            .checks
            .iter()
            .any(|ran| ran.head != gated && !ran.passed && ran.default_branch_after == revert),
        "no gate failed after the revert {revert}: {:?}",
        landing.checks
    );

    let stuck = &landing.ended[&fourth.id];
    assert_eq!(stuck.state, State::Stuck, "{stuck:?}");
    let missing = format!("needs a missing change: {} ({})", third.title, third.id);
    assert!(stuck.note.contains("fails the check check "), "{stuck:?}");
    assert!(stuck.note.contains(&missing), "{stuck:?}");
    assert_eq!(landing.pull_requests_of(&fourth.id), [4]);
    assert_eq!(landing.times_asked_to_merge(&fourth.id), 0);

    for later in &links[4..] {
        let ended = &landing.ended[&later.id];
        assert_eq!(ended.state, State::Queued, "{}: {ended:?}", later.id);
        assert_eq!(support::claimed_at(&landing.harness, ended.unit), []);
    }

    let mut on_the_default_branch: Vec<String> = links[..3]
        .iter()
        .map(|link| landing.merge_commit_of(&link.id))
        .collect();
    on_the_default_branch.push(revert.to_owned());
    assert_eq!(
        landing.commits_on_the_default_branch().split_off(1),
        on_the_default_branch
    );
    landing.assert_the_check_passes_at_every_commit();
}

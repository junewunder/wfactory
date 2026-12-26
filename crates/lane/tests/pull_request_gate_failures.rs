#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/pull_requests.rs"]
mod pull_requests;
mod support;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::AtomicU32;

use jiff::SignedDuration;
use lane::{Clock, Cx, MergedFiles, Mode, Outcome, PR_PROBE, Settled, Stop, Submitted};
use machines::unit::State;
use pull_requests::{
    EVERY, EXPECTED, EXPECTS, FAILED_TEST, Lane, NO_BREAKS, PASSED_TEST, RECHECKS, SUITE, add,
    effects, ends_with_the_verdict_of, expects_check, fails_first_beside, gated,
    gated_by_a_suite_red_at_the_base, gated_by_chance_and_reviewed, heads_in, holds_the_base,
    landed_alone, landed_files, leaves_it_be, merges_called, on_pull_request, records_pushed_heads,
    reviewed_commits, says_conflicting, steps, stuck_on, suite_gate, tells_apart,
    the_owner_commits_on_the_branch, unit, waits_on,
};
use support::fake_gh::FakeGh;
use support::{GREETING, Harness, SessionPlan, prompt_of, starts_of};
use tracker::{Cause, Tracker, Unit, UnitId};

const FAILING: &str = "failing.txt";

fn killed_once_its_gate_is_judged(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    ends_with_the_verdict_of(cx, unit, &suite_gate())?;
    panic!("{}", support::CRASH);
}

fn suite_fails_the_tests_named_in_failing(harness: &Harness) {
    harness.check_does(SUITE, |spec| {
        let failing = std::fs::read_to_string(spec.dir.join(FAILING)).unwrap_or_default();
        let mut output = String::from("running tests\n");
        for name in failing.lines() {
            output.push_str(&format!("test {name} ... FAILED\n"));
        }
        std::fs::write(&spec.output, output).unwrap();
        vec![support::exited(if failing.trim().is_empty() {
            0
        } else {
            101
        })]
    });
}

fn suite_fails_naming_nothing(harness: &Harness) {
    harness.check_does(SUITE, |spec| {
        std::fs::write(&spec.output, "error: this does not compile\n").unwrap();
        vec![support::exited(101)]
    });
}

fn suite_runs_at(harness: &Harness, commit: &str) -> i64 {
    harness
        .sql()
        .query_row(
            "SELECT count(*) FROM check_run WHERE check_name = ?1 AND commit_id = ?2 AND reused_from IS NULL",
            rusqlite::params![SUITE, commit],
            |row| row.get(0),
        )
        .unwrap()
}

const FROM_MAIN: &str = "other.txt";

#[test]
fn a_pushed_merge_of_the_base_the_gate_failed_by_chance_lands_when_the_session_leaves_it_be() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let pushed = records_pushed_heads(&harness, &gh);
    let id = add(&harness, "factory-gated");
    fails_first_beside(&harness, &gh, NO_BREAKS, FROM_MAIN, 1);
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let opened = gh.head_of(1);
    support::push_elsewhere(&harness.origin, FROM_MAIN, "from main");
    says_conflicting(&gh, 1);
    harness.plan(leaves_it_be());
    harness.clock.advance(EVERY);
    let capture = support::Capture::default();
    support::captured_by(&capture, || lane.work(Mode::Once));
    let head = gh.head_of(1);
    holds_the_base(&harness, &head);
    assert_eq!(heads_in(&pushed), [opened, head.clone()]);
    assert_eq!(gated(&harness, NO_BREAKS), [head.clone(), head.clone()]);
    assert_eq!(
        waits_on(&harness, id),
        on_pull_request(&harness, id, PR_PROBE, 1, &head)
    );
    gh.checks_on_head(1, PASSED_TEST);
    harness.clock.advance(EVERY);
    let settled = support::captured_by(&capture, || lane.work(Mode::UntilEmpty));
    landed_alone(&harness, &gh, id, &settled);
    assert_eq!(landed_files(&settled), Some(MergedFiles::SameAsGated));
    assert_eq!(starts_of(&harness, "claude").len(), 2);
    tells_apart(&capture, &[&head], &[]);
}

#[test]
fn a_resolved_conflict_the_gate_failed_by_chance_is_reviewed_and_pushed_when_the_session_leaves_it_be()
 {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane {
        owner_program: gated_by_chance_and_reviewed,
        ..Lane::new(&harness, &gh)
    };
    let pushed = records_pushed_heads(&harness, &gh);
    fails_first_beside(&harness, &gh, NO_BREAKS, FROM_MAIN, 1);
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let opened = gh.head_of(1);
    support::push_elsewhere(&harness.origin, FROM_MAIN, "from main");
    support::push_elsewhere(&harness.origin, GREETING, "hi");
    let base = support::remote_head(&harness);
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan(leaves_it_be());
    harness.plan(SessionPlan::says(Submitted::Pass, "both sides are kept"));
    harness.clock.advance(EVERY);
    let (settled, capture) = support::captured(|| lane.work(Mode::UntilEmpty));
    landed_alone(&harness, &gh, id, &settled);
    let reviewed = reviewed_commits(&harness);
    let [merge] = &reviewed[..] else {
        panic!("{reviewed:?}");
    };
    assert_eq!(heads_in(&pushed), [opened, merge.clone()]);
    support::git(
        &harness.origin,
        &["merge-base", "--is-ancestor", &base, merge],
    );
    assert_eq!(support::remote_file(&harness, GREETING), "hello, world");
    assert_eq!(effects(&harness, "pull_request_sync"), 1);
    tells_apart(&capture, &[merge], &[]);
}

#[test]
fn a_session_that_changes_nothing_while_the_gate_still_fails_leaves_the_unit_stuck() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory-gated");
    fails_first_beside(&harness, &gh, NO_BREAKS, FROM_MAIN, u32::MAX);
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    support::push_elsewhere(&harness.origin, FROM_MAIN, "from main");
    says_conflicting(&gh, 1);
    for _ in 1..=3 {
        harness.plan(leaves_it_be());
    }
    harness.clock.advance(EVERY);
    let (settled, capture) = support::captured(|| lane.work(Mode::Once));
    assert!(
        why_it_cannot(&settled).contains("still needs fixing after 3 rounds"),
        "{settled:?}"
    );
    assert_eq!(stuck_on(&harness, id), Cause::FixRounds);
    tells_apart(&capture, &[], &[]);
}

fn asks_for_changes(gh: &FakeGh) {
    let head = gh.head_of(1);
    std::fs::write(
        gh.pr(1).join("reviews"),
        format!(
            r#"[{{"author":{{"login":"owner"}},"body":"add notes","state":"CHANGES_REQUESTED","commit":{{"oid":"{head}"}}}}]"#
        ),
    )
    .unwrap();
}

#[test]
fn a_gate_that_failed_by_chance_does_not_lift_what_the_host_says_against_the_head() {
    let fails_its_check = |gh: &FakeGh| gh.checks_on_head(1, FAILED_TEST);
    let stands: [&dyn Fn(&FakeGh); 2] = [&asks_for_changes, &fails_its_check];
    for stands_against in stands {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let lane = Lane::new(&harness, &gh);
        let id = add(&harness, "factory-gated");
        fails_first_beside(&harness, &gh, NO_BREAKS, GREETING, 1);
        harness.plan(SessionPlan::done("hello, world"));
        lane.work(Mode::Once);
        let opened = gh.head_of(1);
        stands_against(&gh);
        harness.plan(leaves_it_be());
        harness.plan(leaves_it_be());
        harness.clock.advance(EVERY);
        let (settled, capture) = support::captured(|| lane.work(Mode::Once));
        assert!(
            why_it_cannot(&settled).contains("changed nothing, so GitHub would say the same again"),
            "{settled:?}"
        );
        assert_eq!(gated(&harness, NO_BREAKS), [opened.clone(), opened.clone()]);
        assert_eq!(unit(&harness, id).state, State::Stuck);
        assert_eq!(gh.head_of(1), opened);
        tells_apart(&capture, &[], &[&opened]);
    }
}

const NOTES: &str = "notes.txt";

fn the_owner_commits_other_notes(harness: &Harness, gh: &FakeGh) -> PathBuf {
    let owners = the_owner_commits_on_the_branch(harness, gh);
    std::fs::write(owners.join(NOTES), "the owner's notes").unwrap();
    support::git(&owners, &["add", "-A"]);
    support::git(&owners, &["commit", "-q", "-m", "the owner's notes"]);
    owners
}

fn stays_stuck_on_the_pushed_head(
    harness: &Harness,
    gh: &FakeGh,
    id: UnitId,
    lane: &Lane<'_>,
    pushed: &str,
) {
    harness.plan(leaves_it_be());
    harness.plan(leaves_it_be());
    harness.clock.advance(EVERY);
    let (settled, capture) = support::captured(|| lane.work(Mode::Once));
    assert!(
        why_it_cannot(&settled).contains("changed nothing, so GitHub would say the same again"),
        "{settled:?}"
    );
    let starts = starts_of(harness, "claude");
    let [.., told_to_make_it_again, told_of_the_gate] = &starts[..] else {
        panic!("{starts:?}");
    };
    assert!(prompt_of(told_to_make_it_again).contains(lane::PUSH_CONFLICT_FINDINGS));
    assert!(prompt_of(told_of_the_gate).contains("systemd-run did not answer"));
    let gated = gated(harness, NO_BREAKS);
    assert!(gated.ends_with(&[pushed.to_owned(), pushed.to_owned()]));
    assert_eq!(unit(harness, id).state, State::Stuck);
    assert_eq!(gh.head_of(1), pushed);
    tells_apart(&capture, &[], &[pushed]);
}

#[test]
fn a_gate_that_failed_by_chance_does_not_lift_a_fix_to_make_again_after_a_push_conflicted_with_it()
{
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory-gated");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    asks_for_changes(&gh);
    let owners = the_owner_commits_other_notes(&harness, &gh);
    let pushed = support::git(&owners, &["rev-parse", "HEAD"]);
    let branch = gh.branch_of(1);
    let runs = AtomicU32::new(0);
    harness.check_does(NO_BREAKS, move |spec| {
        let run = runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if run == 0 {
            support::git(&owners, &["push", "-q", "origin", &branch]);
        }
        std::fs::write(&spec.output, "systemd-run did not answer in 5 seconds\n").unwrap();
        vec![support::exited(i32::from(run == 1))]
    });
    harness.plan(SessionPlan::writes(NOTES, "the unit's notes"));
    stays_stuck_on_the_pushed_head(&harness, &gh, id, &lane, &pushed);
}

#[test]
fn a_gate_that_failed_by_chance_does_not_lift_a_change_to_make_again_when_the_next_attempt_opens() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory-gated");
    fails_first_beside(&harness, &gh, NO_BREAKS, NOTES, 1);
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    gh.checks_on_head(1, FAILED_TEST);
    harness.plan(leaves_it_be());
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    assert_eq!(unit(&harness, id).state, State::Stuck);
    let owners = the_owner_commits_other_notes(&harness, &gh);
    support::git(&owners, &["push", "-q", "origin", &gh.branch_of(1)]);
    let pushed = gh.head_of(1);
    Tracker::new(&mut harness.store())
        .requeue(id, "try again", harness.clock.now())
        .unwrap();
    harness.plan(SessionPlan {
        writes: vec![(String::from(NOTES), String::from("the unit's notes"))],
        ..SessionPlan::done("hello, world")
    });
    stays_stuck_on_the_pushed_head(&harness, &gh, id, &lane, &pushed);
}

#[test]
fn a_gate_that_failed_by_chance_does_not_lift_a_finding_when_the_branch_moved_before_the_fix() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory-gated");
    fails_first_beside(&harness, &gh, NO_BREAKS, NOTES, 1);
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    asks_for_changes(&gh);
    lane.ask_github();
    let owners = the_owner_commits_other_notes(&harness, &gh);
    support::git(&owners, &["push", "-q", "origin", &gh.branch_of(1)]);
    let pushed = gh.head_of(1);
    harness.plan(leaves_it_be());
    harness.plan(leaves_it_be());
    harness.clock.advance(EVERY);
    let (settled, capture) = support::captured(|| lane.work(Mode::Once));
    assert!(
        why_it_cannot(&settled).contains("changed nothing, so GitHub would say the same again"),
        "{settled:?}"
    );
    assert_eq!(gated(&harness, NO_BREAKS), [pushed.clone(), pushed.clone()]);
    assert_eq!(unit(&harness, id).state, State::Stuck);
    tells_apart(&capture, &[], &[&pushed]);
}

#[test]
fn a_change_lands_past_a_check_that_fails_at_the_base_with_the_same_failures_and_status_names_it() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    suite_fails_the_tests_named_in_failing(&harness);
    support::push_elsewhere(&harness.origin, FAILING, "trivia_quiz\n");
    let red = support::git(&harness.origin, &["rev-parse", "refs/heads/main"]);
    let id = add(&harness, "red-base");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::Once);
    assert!(
        matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    assert_eq!(suite_runs_at(&harness, &red), 1);
    let said = std::fs::read_to_string(gh.pr(1).join("said")).unwrap();
    assert!(said.contains(lane::RED_AT_BASE_COMMENT), "{said}");
    assert!(
        said.contains(&format!("the check {SUITE} fails at the base {red} too")),
        "{said}"
    );
    assert!(said.contains("trivia_quiz"), "{said}");
    gh.checks_on_head(1, PASSED_TEST);
    let settled = lane.work(Mode::UntilEmpty);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_eq!(unit(&harness, id).state, State::Done);
    let broken = tracker::broken_branch(harness.store().sql().unwrap()).unwrap();
    assert_eq!(broken.len(), 1, "{broken:?}");
    assert_eq!(broken[0].commit, red);
    assert_eq!(broken[0].failing, vec![String::from(SUITE)]);
    let next = add(&harness, "red-base");
    harness.plan(SessionPlan::writes("notes.txt", "unrelated"));
    let settled = lane.work(Mode::Once);
    assert!(
        matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    let second = support::git(
        &gh.origin,
        &[
            "rev-parse",
            &format!("refs/heads/{}", harness.store_branch(next.0)),
        ],
    );
    std::fs::write(gh.pr(2).join(format!("checks.{second}")), PASSED_TEST).unwrap();
    let settled = lane.work(Mode::UntilEmpty);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_eq!(unit(&harness, next).state, State::Done);
    let broken = tracker::broken_branch(harness.store().sql().unwrap()).unwrap();
    assert_eq!(
        broken.len(),
        1,
        "a check red on two bases is one break: {broken:?}"
    );
    assert_eq!(broken[0].commit, red);
    assert_eq!(broken[0].failing, vec![String::from(SUITE)]);
    let news = tracker::news(
        harness.store().sql().unwrap(),
        tracker::Cursor::START,
        harness.clock.now() + tracker::SETTLED_AFTER + SignedDuration::from_secs(1),
        lane::USAGE_LIMIT_ENDED,
    )
    .unwrap();
    let said: Vec<&str> = news
        .items
        .iter()
        .filter(|item| item.kind == tracker::NewsKind::BranchBroken)
        .map(|item| item.says.as_str())
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].starts_with(&format!(
            "the branch is broken at {red}: {SUITE} fails there"
        )),
        "{said:?}"
    );
}

#[test]
fn a_gate_that_fails_on_a_merge_of_a_checked_head_runs_nothing_at_that_merge() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    suite_fails_the_tests_named_in_failing(&harness);
    add(&harness, "red-base");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let head = gh.head_of(1);
    gh.checks_on_head(1, PASSED_TEST);
    let settled = lane.work(Mode::UntilEmpty);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    let merge = gh.merge_commit(1);
    let tree = |commit: &str| {
        support::git(
            &harness.origin,
            &["rev-parse", &format!("{commit}^{{tree}}")],
        )
    };
    assert_ne!(merge, head);
    assert_eq!(tree(&merge), tree(&head));
    add(&harness, "red-base");
    harness.plan(SessionPlan::writes(FAILING, "new_break\n"));
    let settled = lane.work(Mode::Once);
    let Ok(Outcome::Cant { why }) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert_eq!(why, "exit 101");
    assert_eq!(
        suite_runs_at(&harness, &merge),
        0,
        "the suite passed on these files at {head}"
    );
}

fn suite_fails_on_the_work_only(harness: &Harness) {
    let base = harness.state_dir.join(lane::BASE_DIR);
    harness.check_does(SUITE, move |spec| {
        let (output, exit) = if spec.dir.starts_with(&base) {
            ("running tests\n", 0)
        } else {
            ("test flaky ... FAILED\n", 101)
        };
        std::fs::write(&spec.output, output).unwrap();
        vec![support::exited(exit)]
    });
}

fn an_empty_change_fails_the_suite(harness: &Harness, lane: &Lane<'_>) {
    suite_fails_on_the_work_only(harness);
    add(harness, "red-base");
    harness.plan(SessionPlan::commits_nothing());
    let settled = lane.work(Mode::Once);
    let Ok(Outcome::Cant { why }) = &settled[0].ended else {
        panic!("its own failure is not the base's: {settled:?}");
    };
    assert_eq!(why, "exit 101");
    let broken = tracker::broken_branch(harness.store().sql().unwrap()).unwrap();
    assert!(broken.is_empty(), "{broken:?}");
}

#[test]
fn an_empty_change_that_fails_a_check_its_base_passed_fails_the_gate() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    suite_fails_the_tests_named_in_failing(&harness);
    add(&harness, "red-base");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    gh.checks_on_head(1, PASSED_TEST);
    let settled = lane.work(Mode::UntilEmpty);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    an_empty_change_fails_the_suite(&harness, &lane);
    assert_eq!(suite_runs_at(&harness, &gh.merge_commit(1)), 0);
}

#[test]
fn an_empty_change_that_fails_a_check_never_run_at_its_base_is_judged_by_a_run_there() {
    let harness = Harness::new();
    support::push_elsewhere(&harness.origin, GREETING, "hello, world");
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let base = support::remote_head(&harness);
    an_empty_change_fails_the_suite(&harness, &lane);
    assert_eq!(suite_runs_at(&harness, &base), 1);
}

#[test]
fn a_change_that_adds_a_failure_to_a_check_red_at_the_base_fails_the_gate_naming_it() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    suite_fails_the_tests_named_in_failing(&harness);
    support::push_elsewhere(&harness.origin, FAILING, "trivia_quiz\n");
    let id = add(&harness, "red-base");
    harness.plan(SessionPlan {
        greeting: Some(String::from("hello, world")),
        ..SessionPlan::writes(FAILING, "trivia_quiz\nnew_break\n")
    });
    let settled = lane.work(Mode::Once);
    let Ok(Outcome::Cant { why }) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert!(why.contains("adds the failures new_break"), "{why}");
    assert!(!why.contains("trivia_quiz"), "{why}");
    assert_eq!(gh.pull_requests().len(), 0);
    assert_ne!(unit(&harness, id).state, State::Done);
}

#[test]
fn a_check_that_passes_at_the_base_still_fails_the_change() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    suite_fails_the_tests_named_in_failing(&harness);
    add(&harness, "red-base");
    harness.plan(SessionPlan {
        greeting: Some(String::from("hello, world")),
        ..SessionPlan::writes(FAILING, "new_break\n")
    });
    let settled = lane.work(Mode::Once);
    let Ok(Outcome::Cant { why }) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert_eq!(why, "exit 101");
    assert_eq!(gh.pull_requests().len(), 0);
    assert!(
        tracker::broken_branch(harness.store().sql().unwrap())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_failing_test_file_that_the_change_adds_leaves_the_base_unbroken_and_wakes_nobody() {
    const ADDED: &str = "new_test.txt";
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    harness.check_does(SUITE, |spec| {
        let (output, exit) = if spec.dir.join(ADDED).exists() {
            ("test new_test ... FAILED\n", 101)
        } else if spec.env.contains_key("WF_BASE_OF") {
            ("no new_test here, so nothing of it runs\n", 0)
        } else {
            ("test has_no_target_new_test ... FAILED\n", 101)
        };
        std::fs::write(&spec.output, output).unwrap();
        vec![support::exited(exit)]
    });
    let base = support::remote_head(&harness);
    add(&harness, "red-base");
    harness.plan(SessionPlan {
        greeting: Some(String::from("hello, world")),
        ..SessionPlan::writes(ADDED, "fails")
    });
    let settled = lane.work(Mode::Once);
    assert_eq!(why_it_cannot(&settled), "exit 101");
    assert_eq!(suite_runs_at(&harness, &base), 1);
    let told: Vec<Option<String>> = starts_of(&harness, SUITE)
        .iter()
        .map(|spec| spec.env.get("WF_BASE_OF").cloned())
        .collect();
    let change = gated(&harness, SUITE).swap_remove(0);
    assert_ne!(change, base);
    assert_eq!(told, [None, Some(change)]);
    let broken = tracker::broken_branch(harness.store().sql().unwrap()).unwrap();
    assert!(broken.is_empty(), "{broken:?}");
    let news = tracker::news(
        harness.store().sql().unwrap(),
        tracker::Cursor::START,
        harness.clock.now() + tracker::SETTLED_AFTER + SignedDuration::from_secs(1),
        lane::USAGE_LIMIT_ENDED,
    )
    .unwrap();
    assert!(
        news.items
            .iter()
            .all(|item| item.kind != tracker::NewsKind::BranchBroken)
    );
}

#[test]
fn a_check_that_does_not_take_a_red_base_fails_the_change_and_runs_nothing_at_the_base() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    suite_fails_the_tests_named_in_failing(&harness);
    support::push_elsewhere(&harness.origin, FAILING, "trivia_quiz\n");
    let red = support::git(&harness.origin, &["rev-parse", "refs/heads/main"]);
    add(&harness, "strict");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::Once);
    let Ok(Outcome::Cant { why }) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert_eq!(why, "exit 101");
    assert_eq!(suite_runs_at(&harness, &red), 0);
}

fn why_it_cannot(settled: &[Settled]) -> &str {
    let Ok(Outcome::Cant { why }) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    why
}

#[test]
fn a_failure_that_names_nothing_fails_the_change_and_runs_nothing_at_the_base() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    suite_fails_naming_nothing(&harness);
    let base = support::remote_head(&harness);
    add(&harness, "red-base");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::Once);
    assert_eq!(why_it_cannot(&settled), "exit 101");
    assert_eq!(suite_runs_at(&harness, &base), 0);
    assert_eq!(starts_of(&harness, SUITE).len(), 1);
}

#[test]
fn a_failure_that_names_nothing_still_says_the_base_fails_when_a_run_there_is_on_record() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    suite_fails_the_tests_named_in_failing(&harness);
    support::push_elsewhere(&harness.origin, FAILING, "trivia_quiz\n");
    let base = support::remote_head(&harness);
    add(&harness, "red-base");
    harness.plan(SessionPlan {
        greeting: Some(String::from("hello, world")),
        ..SessionPlan::writes(FAILING, "new_break\n")
    });
    let settled = lane.work(Mode::Once);
    assert!(why_it_cannot(&settled).contains("adds the failures new_break"));
    assert_eq!(suite_runs_at(&harness, &base), 1);
    suite_fails_naming_nothing(&harness);
    add(&harness, "red-base");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::Once);
    let why = why_it_cannot(&settled);
    assert!(
        why.contains(&format!("it fails at the base {base} too"))
            && why.contains("names no failure"),
        "{why}"
    );
    assert_eq!(suite_runs_at(&harness, &base), 1);
}

#[test]
fn a_check_compared_by_exit_code_runs_at_the_base_though_its_failure_names_nothing() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    suite_fails_naming_nothing(&harness);
    let base = support::remote_head(&harness);
    add(&harness, "red-base-by-exit");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::Once);
    assert_eq!(why_it_cannot(&settled), "passed");
    assert_eq!(suite_runs_at(&harness, &base), 1);
}

#[test]
fn an_attempt_whose_older_build_ran_the_base_for_a_failure_that_names_nothing_replays_it() {
    support::quiet_crashes();
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    suite_fails_naming_nothing(&harness);
    let base = support::remote_head(&harness);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    let killed = Lane {
        owner_program: killed_once_its_gate_is_judged,
        ..Lane::new(&harness, &gh)
    };
    let is_killed = || {
        assert!(catch_unwind(AssertUnwindSafe(|| killed.work(Mode::Once))).is_err());
    };
    is_killed();
    assert_eq!(suite_runs_at(&harness, &base), 0);
    let changed = support::journaled_without(&harness, tracker::GATE_BASE_STEP, "$.names_nothing");
    assert_eq!(changed, 1);
    is_killed();
    assert_eq!(suite_runs_at(&harness, &base), 1);
    let journaled = steps(&harness);
    let settled = Lane {
        build: support::next_build(),
        owner_program: gated_by_a_suite_red_at_the_base,
        ..Lane::new(&harness, &gh)
    }
    .work(Mode::Once);
    let why = why_it_cannot(&settled);
    assert!(
        why.contains(&format!("it fails at the base {base} too")),
        "{why}"
    );
    assert_eq!(unit(&harness, id).attempt, 1);
    assert_eq!(steps(&harness), journaled);
    assert_eq!(suite_runs_at(&harness, &base), 1);
}

#[test]
fn a_green_pull_request_whose_base_gained_a_test_the_combination_fails_is_fixed_before_it_merges() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    expects_check(&harness);
    let id = add(&harness, "factory-rechecks");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::Once);
    assert!(
        matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    let opened = gh.head_of(1);
    support::push_elsewhere(&harness.origin, EXPECTED, "hello");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    harness.plan(SessionPlan::writes(EXPECTED, "hello, world"));
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    assert_eq!(merges_called(&gh), Vec::<String>::new());
    let prompt = prompt_of(starts_of(&harness, "claude").last().unwrap());
    assert!(prompt.contains("fails the check expects"), "{prompt}");
    assert!(
        prompt.contains(r#"expected the greeting "hello", found "hello, world""#),
        "{prompt}"
    );
    let head = gh.head_of(1);
    let checked = gated(&harness, EXPECTS);
    assert_eq!(checked.len(), 3, "{checked:?}");
    assert_ne!(checked[1], opened, "the combined head was gated");
    assert_eq!(checked[2], head);
    assert_eq!(
        waits_on(&harness, id),
        on_pull_request(&harness, id, PR_PROBE, 1, &head)
    );
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Landed(landed)) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert_eq!(landed.commit(), gh.merge_commit(1));
    assert_eq!(
        merges_called(&gh),
        vec![format!("pr merge 1 --squash --match-head-commit {head}")]
    );
    assert_eq!(
        gated(&harness, EXPECTS),
        checked,
        "a head that holds the base is not gated again"
    );
    assert_eq!(support::remote_file(&harness, EXPECTED), "hello, world");
    assert_eq!(support::remote_file(&harness, GREETING), "hello, world");
    assert_eq!(unit(&harness, id).state, State::Done);
}

#[test]
fn a_green_pull_request_whose_base_moved_merges_once_github_checks_the_combined_head() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    expects_check(&harness);
    let id = add(&harness, "factory-rechecks");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let opened = gh.head_of(1);
    gh.checks_on_head(1, PASSED_TEST);
    support::push_elsewhere(&harness.origin, "other.txt", "from main");
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    let combined = gh.head_of(1);
    assert_ne!(combined, opened);
    assert_eq!(
        support::git(
            &harness.origin,
            &["merge-base", "--is-ancestor", "main", &combined]
        ),
        ""
    );
    assert_eq!(merges_called(&gh), Vec::<String>::new());
    assert_eq!(gated(&harness, EXPECTS).last(), Some(&combined));
    assert_eq!(
        waits_on(&harness, id),
        on_pull_request(&harness, id, PR_PROBE, 1, &combined)
    );
    gh.checks_on_head(1, PASSED_TEST);
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    assert_eq!(landed_files(&settled), Some(MergedFiles::SameAsGated));
    assert_eq!(
        merges_called(&gh),
        vec![format!(
            "pr merge 1 --squash --match-head-commit {combined}"
        )]
    );
    assert_eq!(support::remote_file(&harness, "other.txt"), "from main");
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert_eq!(unit(&harness, id).state, State::Done);
}

#[test]
fn a_base_that_keeps_moving_under_a_green_pull_request_stops_the_unit_saying_so() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let origin = harness.origin.clone();
    let moves = AtomicU32::new(0);
    harness.check_does(EXPECTS, move |spec| {
        let moved = moves.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        support::push_elsewhere(&origin, "moving.txt", &moved.to_string());
        std::fs::write(&spec.output, "ok\n").unwrap();
        vec![support::exited(0)]
    });
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    let id = add(&harness, "factory-rechecks");
    harness.plan(SessionPlan::done("hello, world"));
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Cant { why }) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert_eq!(
        why,
        &lane::base_kept_moving("https://github.test/o/r/pull/1", "main", RECHECKS)
    );
    assert_eq!(merges_called(&gh), Vec::<String>::new());
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert_eq!(unit(&harness, id).state, State::Stuck);
    assert_eq!(stuck_on(&harness, id), Cause::BaseKeptMoving);
}

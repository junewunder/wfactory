#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/pull_requests.rs"]
mod pull_requests;
mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use lane::{Cx, FixGate, Merges, Mode, Outcome, PullRequest, Resolver, Stop, Submitted};
use machines::unit::State;
use os::Observed;
use pull_requests::{
    EVERY, FAILED_TEST, LIST, Lane, NO_BREAKS, PASSED_TEST, POSTS_STATUS, REFUSAL, add, effects,
    factory_lands_with, factory_reviews_fixes, fix_review, gated, gated_by_chance_and_reviewed,
    heads_in, landed_alone, merges_called, no_breaks_check, opened_with_failing_checks,
    posts_after_the_review, posts_in_its_gate_and_reviews_no_fix, pull_request,
    records_pushed_heads, resolver_runs, reviewed_commits, settles, steps, stuck_on,
    the_owner_pushes_to_the_branch, unit, writes_the_list,
};
use support::fake_gh::FakeGh;
use support::{GREETING, Harness, SessionPlan, fix_and_gate, prompt_of, starts_of};
use tracker::{Cause, Tracker, Unit};

fn factory_resolves_and_reviews(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                review: Some(fix_review()),
                gate: vec![support::check(NO_BREAKS, NO_BREAKS)],
                resolvers: vec![Resolver::new("list", [LIST], settles)?],
                ..pull_request(Merges::Factory)
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

fn factory_reviews_no_fix(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    factory_lands_with(cx, unit, None)
}

#[test]
fn a_fix_the_reviewer_refuses_is_never_pushed_and_the_next_session_gets_the_reviewers_words() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let pushed = records_pushed_heads(&harness, &gh);
    let id = add(&harness, "factory-reviews");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    harness.plan(SessionPlan::writes("notes.txt", "refused"));
    harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    harness.plan(SessionPlan::writes("notes.txt", "corrected"));
    harness.plan(SessionPlan::says(Submitted::Pass, "the reason is there"));
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    let reviewed = reviewed_commits(&harness);
    let [refused, passed] = &reviewed[..] else {
        panic!("{reviewed:?}");
    };
    assert_ne!(refused, passed);
    assert_eq!(
        heads_in(&pushed),
        [opened, passed.clone()],
        "review a fix before pushing it: the refused commit is {refused}"
    );
    assert_eq!(
        merges_called(&gh),
        vec![format!("pr merge 1 --squash --match-head-commit {passed}")]
    );
    let sessions = starts_of(&harness, "claude");
    assert_eq!(sessions.len(), 5);
    let next = prompt_of(&sessions[3]);
    assert!(next.contains(lane::REFUSED_FIX_FINDINGS), "{next}");
    assert!(next.contains(REFUSAL), "{next}");
    assert_eq!(support::remote_file(&harness, "notes.txt"), "corrected");
}

#[test]
fn a_refused_conflict_resolution_is_corrected_in_the_tree_that_holds_the_merge() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let pushed = records_pushed_heads(&harness, &gh);
    let id = add(&harness, "factory-reviews");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let opened = gh.head_of(1);
    support::push_elsewhere(&harness.origin, GREETING, "hi");
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    harness.plan(SessionPlan::writes("notes.txt", "the reason"));
    harness.plan(SessionPlan::says(Submitted::Pass, "both sides are kept"));
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    let reviewed = reviewed_commits(&harness);
    assert_eq!(reviewed.len(), 2);
    assert_eq!(heads_in(&pushed), [opened, reviewed[1].clone()]);
    assert_eq!(effects(&harness, "pull_request_sync"), 1);
    assert_eq!(support::remote_file(&harness, GREETING), "hello, world");
    assert_eq!(support::remote_file(&harness, "notes.txt"), "the reason");
}

#[test]
fn a_refused_conflict_resolution_uses_the_fix_rounds_and_only_the_conflict_itself_a_conflict_round()
{
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory-reviews");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let opened = gh.head_of(1);
    support::push_elsewhere(&harness.origin, GREETING, "hi");
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    for round in 1..=3 {
        harness.plan(SessionPlan::writes("notes.txt", &format!("fix {round}")));
        harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    }
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Cant { why }) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert!(why.contains("still needs fixing after 3 rounds"), "{why}");
    assert_eq!(reviewed_commits(&harness).len(), 4);
    assert_eq!(gh.head_of(1), opened);
    assert_eq!(unit(&harness, id).state, State::Stuck);
    assert_eq!(stuck_on(&harness, id), Cause::FixRounds);
}

#[test]
fn a_status_posted_after_the_review_never_says_a_refused_fix_passed() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    harness.check_ends(POSTS_STATUS, vec![support::exited(0)]);
    let lane = Lane {
        owner_program: posts_after_the_review,
        ..Lane::new(&harness, &gh)
    };
    let pushed = records_pushed_heads(&harness, &gh);
    let id = add(&harness, "owner");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    harness.plan(SessionPlan::writes("notes.txt", "refused"));
    harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    harness.plan(SessionPlan::writes("notes.txt", "corrected"));
    harness.plan(SessionPlan::says(Submitted::Pass, "the reason is there"));
    support::push_elsewhere(&harness.origin, "other.txt", "from main");
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    let reviewed = reviewed_commits(&harness);
    let with_the_base = gh.head_of(1);
    assert_ne!(with_the_base, reviewed[1], "the base was merged in after");
    assert_eq!(
        gated(&harness, POSTS_STATUS),
        [reviewed[1].clone(), with_the_base.clone()],
        "a refused fix is told to nobody as passed, and a merge that needed no review still is"
    );
    assert_eq!(
        heads_in(&pushed),
        [opened, reviewed[1].clone(), with_the_base]
    );
}

const POST_FAULT: &str = "could not reach the status host";

const NEVER_ENDS: Observed = Observed::Running {
    pid: 7,
    memory_in_use: None,
};

fn posting_fails_the_first(harness: &Harness, failures: u32) -> Arc<AtomicU32> {
    posting_says(harness, failures, POST_FAULT)
}

fn posting_says(harness: &Harness, failures: u32, said: &'static str) -> Arc<AtomicU32> {
    posting_ends(harness, failures, said, support::exited(1))
}

fn posting_ends(
    harness: &Harness,
    failures: u32,
    said: &'static str,
    ended: Observed,
) -> Arc<AtomicU32> {
    let posts = Arc::new(AtomicU32::new(0));
    let counted = posts.clone();
    harness.check_does(POSTS_STATUS, move |spec| {
        let before = counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if before < failures {
            std::fs::write(&spec.output, said).unwrap();
            vec![ended.clone()]
        } else {
            vec![support::exited(0)]
        }
    });
    posts
}

#[test]
fn a_reviewed_fix_whose_status_failed_to_post_once_is_kept_pushed_and_landed_with_no_new_session() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    posting_fails_the_first(&harness, 1);
    let lane = Lane {
        owner_program: posts_after_the_review,
        ..Lane::new(&harness, &gh)
    };
    let pushed = records_pushed_heads(&harness, &gh);
    let id = add(&harness, "owner");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    harness.plan(SessionPlan::writes("notes.txt", "fixed"));
    harness.plan(SessionPlan::says(Submitted::Pass, "the reason is there"));
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    let reviewed = reviewed_commits(&harness);
    let [fix] = &reviewed[..] else {
        panic!("{reviewed:?}");
    };
    assert_eq!(gated(&harness, POSTS_STATUS), [fix.clone(), fix.clone()]);
    assert_eq!(heads_in(&pushed), [opened, fix.clone()]);
    assert_eq!(starts_of(&harness, "claude").len(), 3);
    assert_eq!(
        merges_called(&gh),
        vec![format!("pr merge 1 --squash --match-head-commit {fix}")]
    );
}

#[test]
fn a_status_that_keeps_failing_to_post_hands_the_unit_back_with_its_output_and_keeps_the_fix() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let posts = posting_fails_the_first(&harness, u32::MAX);
    let lane = Lane {
        owner_program: posts_after_the_review,
        ..Lane::new(&harness, &gh)
    };
    let id = add(&harness, "owner");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    harness.plan(SessionPlan::writes("notes.txt", "fixed"));
    harness.plan(SessionPlan::says(Submitted::Pass, "the reason is there"));
    lane.ask_github();
    let settled = lane.work(Mode::Once);
    let Ok(Outcome::HandedBack { why }) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert!(why.contains(POSTS_STATUS), "{why}");
    assert!(why.contains(POST_FAULT), "{why}");
    assert_eq!(
        posts.load(std::sync::atomic::Ordering::SeqCst),
        lane::AFTER_REVIEW_TRIES
    );
    assert_eq!(starts_of(&harness, "claude").len(), 3);
    assert_eq!(gh.head_of(1), opened);
    assert_eq!(unit(&harness, id).state, State::Queued);
    let fix = &reviewed_commits(&harness)[0];
    assert_ne!(
        support::git(&harness.root, &["branch", "--contains", fix]),
        "",
        "the reviewed fix {fix} stays in the unit's work for the next attempt"
    );
}

#[test]
fn a_status_github_leaves_unanswered_every_time_ends_the_attempt_without_counting_it() {
    for (said, ended) in [
        ("gh: Bad Gateway (HTTP 502)", support::exited(1)),
        ("", NEVER_ENDS),
    ] {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        harness.os.on_stop(|_| Some(Observed::Absent));
        let posts = posting_ends(&harness, u32::MAX, said, ended);
        let lane = Lane {
            owner_program: posts_after_the_review,
            ..Lane::new(&harness, &gh)
        };
        let id = add(&harness, "owner");
        opened_with_failing_checks(&harness, &gh, &lane);
        harness.plan(SessionPlan::writes("notes.txt", "fixed"));
        harness.plan(SessionPlan::says(Submitted::Pass, "the reason is there"));
        lane.ask_github();
        let (settled, log) = support::captured(|| lane.work(Mode::Once));
        assert!(
            matches!(&settled[0].ended, Err(Stop::Broken(error)) if error.unanswered().is_some()),
            "{settled:?}"
        );
        assert_eq!(
            posts.load(std::sync::atomic::Ordering::SeqCst),
            lane::AFTER_REVIEW_TRIES
        );
        let found = unit(&harness, id);
        assert_eq!(found.state, State::Queued);
        let (_, transitions) = Tracker::new(&mut harness.store()).show(id).unwrap();
        assert_eq!(transitions.last().unwrap().cause, Cause::Network);
        assert_eq!(
            tracker::counted_attempts(harness.store().sql().unwrap(), id, found.attempt).unwrap(),
            0
        );
        assert_eq!(log.named("github.unanswered").len(), 1, "a wait begins");
    }
}

#[test]
fn a_status_that_fails_to_post_on_a_merge_of_the_base_starts_no_session() {
    for (failures, lands) in [(1, true), (u32::MAX, false)] {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        posting_fails_the_first(&harness, failures);
        let lane = Lane {
            owner_program: posts_after_the_review,
            ..Lane::new(&harness, &gh)
        };
        let id = add(&harness, "owner");
        std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
        harness.plan(SessionPlan::done("hello, world"));
        lane.work(Mode::Once);
        support::push_elsewhere(&harness.origin, "other.txt", "from main");
        harness.clock.advance(EVERY);
        if lands {
            let settled = lane.work(Mode::UntilEmpty);
            landed_alone(&harness, &gh, id, &settled);
        } else {
            lane.ask_github();
            let settled = lane.work(Mode::Once);
            let Ok(Outcome::HandedBack { why }) = &settled[0].ended else {
                panic!("{settled:?}");
            };
            assert!(why.contains(POST_FAULT), "{why}");
        }
        assert_eq!(starts_of(&harness, "claude").len(), 1);
    }
}

#[test]
fn a_correction_that_fails_the_gate_goes_back_with_the_reviewers_words_still_there() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let pushed = records_pushed_heads(&harness, &gh);
    let id = add(&harness, "factory-reviews");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    harness.plan(SessionPlan::writes("notes.txt", "refused"));
    harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    harness.plan(SessionPlan::done("not the greeting"));
    harness.plan(SessionPlan {
        writes: vec![(String::from("notes.txt"), String::from("corrected"))],
        ..SessionPlan::done("hello, world")
    });
    harness.plan(SessionPlan::says(Submitted::Pass, "the reason is there"));
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    let reviewed = reviewed_commits(&harness);
    assert_eq!(reviewed.len(), 2, "a fix the gate fails is not reviewed");
    assert_eq!(heads_in(&pushed), [opened, reviewed[1].clone()]);
    let last_fix = prompt_of(&starts_of(&harness, "claude")[4]);
    assert!(
        last_fix.contains("The fix fails the check greeting"),
        "{last_fix}"
    );
    assert!(last_fix.contains(REFUSAL), "{last_fix}");
}

#[test]
fn a_correction_the_gate_failed_by_chance_is_reviewed_and_pushed_when_the_next_session_leaves_it_be()
 {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane {
        owner_program: gated_by_chance_and_reviewed,
        ..Lane::new(&harness, &gh)
    };
    let failed_once = std::sync::atomic::AtomicBool::new(false);
    harness.check_does(NO_BREAKS, move |spec| {
        let notes = std::fs::read_to_string(spec.dir.join("notes.txt")).unwrap_or_default();
        let flakes =
            notes == "corrected" && !failed_once.swap(true, std::sync::atomic::Ordering::SeqCst);
        vec![support::exited(i32::from(flakes))]
    });
    let pushed = records_pushed_heads(&harness, &gh);
    let id = add(&harness, "owner");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    harness.plan(SessionPlan::writes("notes.txt", "refused"));
    harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    harness.plan(SessionPlan::writes("notes.txt", "corrected"));
    harness.plan(SessionPlan::says(Submitted::Done, "it was right"));
    harness.plan(SessionPlan::says(Submitted::Pass, "the reason is there"));
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    let reviewed = reviewed_commits(&harness);
    assert_eq!(reviewed.len(), 2, "{reviewed:?}");
    assert_eq!(heads_in(&pushed), [opened, reviewed[1].clone()]);
    assert_eq!(support::remote_file(&harness, "notes.txt"), "corrected");
}

#[test]
fn a_fix_after_a_correction_was_pushed_starts_from_the_branch_and_hears_nothing_of_the_old_refusal()
{
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory-reviews");
    opened_with_failing_checks(&harness, &gh, &lane);
    harness.plan(SessionPlan::writes("notes.txt", "refused"));
    harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    harness.plan(SessionPlan::writes("notes.txt", "corrected"));
    harness.plan(SessionPlan::says(Submitted::Pass, "the reason is there"));
    lane.ask_github();
    lane.work(Mode::Once);
    let corrected = gh.head_of(1);
    assert_eq!(reviewed_commits(&harness).last(), Some(&corrected));
    let owners_head = the_owner_pushes_to_the_branch(&harness, &gh);
    gh.checks_on_head(1, FAILED_TEST);
    harness.plan(SessionPlan::writes("notes.txt", "fixed again"));
    harness.plan(SessionPlan::says(Submitted::Pass, "the check passes"));
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    let reviewed = reviewed_commits(&harness);
    assert_eq!(reviewed.len(), 3, "{reviewed:?}");
    assert_eq!(
        support::git(&harness.origin, &["merge-base", &owners_head, &reviewed[2]]),
        owners_head,
        "a fix after the push starts from the branch as pushed, not from the corrected tree"
    );
    assert_eq!(effects(&harness, "pull_request_sync"), 2);
    let next = prompt_of(&starts_of(&harness, "claude")[5]);
    assert!(next.contains("The check test failed"), "{next}");
    assert!(!next.contains(REFUSAL), "{next}");
}

#[test]
fn each_refused_fix_uses_a_round_and_the_last_refusal_is_told_to_the_owner() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory-reviews");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    for round in 1..=3 {
        harness.plan(SessionPlan::writes("notes.txt", &format!("fix {round}")));
        harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    }
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Cant { why }) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert!(why.contains("still needs fixing after 3 rounds"), "{why}");
    assert!(why.contains(REFUSAL), "{why}");
    assert_eq!(gh.head_of(1), opened);
    assert_eq!(unit(&harness, id).state, State::Stuck);
    assert_eq!(stuck_on(&harness, id), Cause::FixRounds);
}

#[test]
fn a_correction_that_changes_nothing_ends_the_unit_with_the_refusal_and_no_second_review() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    add(&harness, "factory-reviews");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    harness.plan(SessionPlan::writes("notes.txt", "refused"));
    harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    harness.plan(SessionPlan::says(Submitted::Done, "it was right"));
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Cant { why }) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert!(why.contains("changed nothing"), "{why}");
    assert!(why.contains(REFUSAL), "{why}");
    assert_eq!(reviewed_commits(&harness).len(), 1);
    assert_eq!(gh.head_of(1), opened);
}

const LEFT_OUT: &str = "left-out";

fn the_second_fix_session_adds_a_check(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let sessions = AtomicU32::new(0);
    cx.gate_fixes_with(move |_, _, _, _| {
        let chosen: &[&str] = match sessions.fetch_add(1, Ordering::SeqCst) {
            0 => &[NO_BREAKS],
            _ => &[NO_BREAKS, LEFT_OUT],
        };
        Ok(Ok(FixGate {
            checks: chosen
                .iter()
                .map(|name| support::check(name, name))
                .collect(),
            told_to_the_reviewer: Some(format!("It chose {}.", chosen.join(" and "))),
        }))
    });
    gated_by_chance_and_reviewed(cx, unit)
}

fn adds_a_check_when_the_review_asks_for_it<'a>(harness: &'a Harness, gh: &'a FakeGh) -> Lane<'a> {
    no_breaks_check(harness, gh);
    harness.check_does(LEFT_OUT, |_| vec![support::exited(0)]);
    Lane {
        owner_program: the_second_fix_session_adds_a_check,
        ..Lane::new(harness, gh)
    }
}

#[test]
fn a_correction_that_only_chooses_the_check_the_review_asked_for_is_reviewed_again_and_pushed() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = adds_a_check_when_the_review_asks_for_it(&harness, &gh);
    let pushed = records_pushed_heads(&harness, &gh);
    let id = add(&harness, "owner");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    harness.plan(SessionPlan::writes("notes.txt", "fixed"));
    harness.plan(SessionPlan::says(Submitted::Fix, "choose left-out too"));
    harness.plan(SessionPlan::says(Submitted::Done, "chose it"));
    harness.plan(SessionPlan::says(Submitted::Pass, "it is checked now"));
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    let reviewed = reviewed_commits(&harness);
    let [asked, passed] = &reviewed[..] else {
        panic!("review the fix again once its checks changed: {reviewed:?}");
    };
    assert_eq!(asked, passed, "no file changed");
    assert_eq!(heads_in(&pushed), [opened, passed.clone()]);
    assert_eq!(&gated(&harness, LEFT_OUT), std::slice::from_ref(passed));
    let sessions = starts_of(&harness, "claude");
    let told = prompt_of(&sessions[4]);
    assert!(told.contains("It chose no-breaks and left-out."), "{told}");
}

#[test]
fn a_correction_that_chooses_the_same_checks_for_the_same_files_ends_the_unit_with_the_refusal() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = adds_a_check_when_the_review_asks_for_it(&harness, &gh);
    add(&harness, "owner");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    harness.plan(SessionPlan::writes("notes.txt", "fixed"));
    harness.plan(SessionPlan::says(Submitted::Fix, "choose left-out too"));
    harness.plan(SessionPlan::says(Submitted::Done, "chose it"));
    harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    harness.plan(SessionPlan::says(Submitted::Done, "it was right"));
    let settled = lane.work(Mode::UntilEmpty);
    let Ok(Outcome::Cant { why }) = &settled.last().unwrap().ended else {
        panic!("{settled:?}");
    };
    assert!(
        why.contains("changed nothing") && why.contains(REFUSAL),
        "{why}"
    );
    assert_eq!(reviewed_commits(&harness).len(), 2);
    assert_eq!(gh.head_of(1), opened);
}

#[test]
fn a_review_of_a_fix_that_gives_no_verdict_hands_the_unit_back_with_nothing_pushed() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    add(&harness, "factory-reviews");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    harness.plan(SessionPlan::writes("notes.txt", "fixed"));
    harness.plan(SessionPlan::ends(vec![support::exited(0)]));
    lane.ask_github();
    let settled = lane.work(Mode::Once);
    let Ok(Outcome::HandedBack { why }) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert!(why.contains("gave no verdict"), "{why}");
    assert_eq!(gh.head_of(1), opened);
}

#[test]
fn a_base_merge_without_a_conflict_starts_no_review() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let id = add(&harness, "factory-reviews");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    let opened = gh.head_of(1);
    support::push_elsewhere(&harness.origin, "other.txt", "from main");
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    assert_ne!(gh.head_of(1), opened, "the base was merged in");
    assert_eq!(effects(&harness, "review"), 0);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
}

#[test]
fn a_conflict_the_resolvers_settle_alone_starts_no_review() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane {
        owner_program: factory_resolves_and_reviews,
        ..Lane::new(&harness, &gh)
    };
    no_breaks_check(&harness, &gh);
    let id = add(&harness, "owner");
    harness.plan(writes_the_list());
    lane.work(Mode::Once);
    let opened = gh.head_of(1);
    support::push_elsewhere(&harness.origin, LIST, "theirs");
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    assert_ne!(gh.head_of(1), opened);
    assert_eq!(resolver_runs().len(), 1);
    assert_eq!(starts_of(&harness, "claude").len(), 1);
    assert_eq!(effects(&harness, "review"), 0);
}

fn factory_shows_reviews_what_merges_left_out(
    cx: &mut Cx<'_>,
    unit: &Unit,
) -> Result<Outcome, Stop> {
    cx.reviews_read_what_merges_left_out();
    factory_resolves_and_reviews(cx, unit)
}

#[test]
fn the_review_of_a_settled_conflict_reads_first_what_it_left_out_and_the_next_review_does_not() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane {
        owner_program: factory_shows_reviews_what_merges_left_out,
        ..Lane::new(&harness, &gh)
    };
    no_breaks_check(&harness, &gh);
    let id = add(&harness, "owner");
    harness.plan(writes_the_list());
    lane.work(Mode::Once);
    support::push_elsewhere(&harness.origin, LIST, "theirs");
    support::push_elsewhere(&harness.origin, GREETING, "hi");
    let dropped = support::git(&harness.origin, &["rev-parse", "main"]);
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
    harness.plan(SessionPlan::writes("notes.txt", "the reason"));
    harness.plan(SessionPlan::says(Submitted::Pass, "both sides are kept"));
    harness.clock.advance(EVERY);
    let settled = lane.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    let read: Vec<bool> = starts_of(&harness, "claude")
        .iter()
        .map(|session| prompt_of(session).contains(lane::LEFT_OUT_OF_MERGES))
        .collect();
    assert_eq!(read, [false, false, true, false, false]);
    let told: String = harness
        .sql()
        .query_row(
            "SELECT json_extract(result, '$.content') FROM effect
             WHERE kind = 'gather' AND json_extract(input, '$.name') = ?1",
            [lane::LEFT_OUT_OF_MERGES],
            |row| row.get(0),
        )
        .unwrap();
    assert!(told.contains("1: hi\n"), "{told}");
    assert!(told.contains(&dropped[..12]), "{told}");
    let (read, not_read) = told.split_once("## Not read").unwrap();
    assert!(!read.contains(LIST), "{told}");
    assert!(
        not_read.contains(lane::BY_A_RESOLVER) && not_read.contains(LIST),
        "{told}"
    );
}

#[test]
fn a_fix_pushed_before_fixes_were_reviewed_replays_and_lands_in_the_same_attempt() {
    for before_repair_notes in [false, true] {
        replays_a_fix_pushed_before_fixes_were_reviewed(before_repair_notes);
    }
}

fn as_a_build_that_read_no_repair_notes_journaled_it(harness: &Harness) {
    let sql = harness.sql();
    let notes: i64 = sql
        .query_row(
            "SELECT seq FROM effect WHERE kind = 'pull_request_repair_notes'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let last: i64 = sql
        .query_row("SELECT max(seq) FROM effect", [], |row| row.get(0))
        .unwrap();
    sql.execute("DELETE FROM effect WHERE seq = ?1", [notes])
        .unwrap();
    for seq in notes + 1..=last {
        sql.execute("UPDATE effect SET seq = seq - 1 WHERE seq = ?1", [seq])
            .unwrap();
    }
}

fn replays_a_fix_pushed_before_fixes_were_reviewed(before_repair_notes: bool) {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let before = Lane {
        owner_program: factory_reviews_no_fix,
        ..Lane::new(&harness, &gh)
    };
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    before.work(Mode::Once);
    let opened = gh.head_of(1);
    gh.checks_on_head(1, FAILED_TEST);
    harness.clock.advance(EVERY);
    harness.plan(SessionPlan::writes("notes.txt", "fixed"));
    before.ask_github();
    let settled = before.work(Mode::Once);
    assert!(
        matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    assert_ne!(gh.head_of(1), opened);
    let mut expected = vec![
        "pull_request_sync",
        "pull_request_repair_notes",
        "pull_request_findings",
        "session",
        "check",
        "pull_request_push",
    ];
    if before_repair_notes {
        as_a_build_that_read_no_repair_notes_journaled_it(&harness);
        expected.remove(1);
    }
    let journaled = steps(&harness);
    let sync = journaled
        .iter()
        .position(|step| step == "pull_request_sync")
        .unwrap();
    assert_eq!(
        journaled[sync..sync + expected.len()],
        expected,
        "a landing with no review named journals what it did before reviews could be named"
    );
    gh.checks_on_head(1, PASSED_TEST);
    harness.clock.advance(EVERY);
    let after = Lane {
        build: support::next_build(),
        owner_program: factory_reviews_fixes,
        ..Lane::new(&harness, &gh)
    };
    let settled = after.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    assert_eq!(unit(&harness, id).attempt, 1);
    assert_eq!(effects(&harness, "review"), 0);
    assert_eq!(
        effects(&harness, "pull_request_repair_notes"),
        i64::from(!before_repair_notes)
    );
}

#[test]
fn a_fix_session_an_older_build_started_for_a_failed_post_replays_in_the_same_attempt() {
    for started_over_from_the_branch in [false, true] {
        replays_a_fix_session_started_for_a_failed_post(started_over_from_the_branch);
    }
}

fn as_a_build_that_dropped_a_failed_fix_journaled_it(harness: &Harness) {
    let sql = harness.sql();
    let (last_session, last_seq): (i64, i64) = sql
        .query_row(
            "SELECT (SELECT max(seq) FROM effect WHERE kind = 'session'), max(seq) FROM effect",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    for seq in (last_session..=last_seq).rev() {
        sql.execute("UPDATE effect SET seq = seq + 1 WHERE seq = ?1", [seq])
            .unwrap();
    }
    let copied = sql
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             SELECT unit, attempt, ?1, kind, input, started_at
             FROM effect WHERE kind = 'pull_request_sync'",
            [last_session],
        )
        .unwrap();
    assert_eq!(copied, 1);
    sql.execute(
        "UPDATE effect SET (result, ended_at) = (
             SELECT result, ended_at FROM effect
             WHERE kind = 'pull_request_sync' AND ended_at IS NOT NULL)
         WHERE seq = ?1",
        [last_session],
    )
    .unwrap();
}

fn replays_a_fix_session_started_for_a_failed_post(started_over_from_the_branch: bool) {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    posting_fails_the_first(&harness, 1);
    let before = Lane {
        owner_program: posts_in_its_gate_and_reviews_no_fix,
        ..Lane::new(&harness, &gh)
    };
    let id = add(&harness, "owner");
    opened_with_failing_checks(&harness, &gh, &before);
    harness.plan(SessionPlan::writes("notes.txt", "fixed"));
    harness.plan(SessionPlan::writes("notes.txt", "fixed again"));
    before.ask_github();
    let settled = before.work(Mode::Once);
    assert!(
        matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    if started_over_from_the_branch {
        as_a_build_that_dropped_a_failed_fix_journaled_it(&harness);
    }
    let syncs = effects(&harness, "pull_request_sync");
    assert_eq!(syncs, 1 + i64::from(started_over_from_the_branch));
    let sessions = starts_of(&harness, "claude").len();
    harness.clock.advance(EVERY);
    let after = Lane {
        build: support::next_build(),
        owner_program: posts_after_the_review,
        ..Lane::new(&harness, &gh)
    };
    let settled = after.work(Mode::UntilEmpty);
    landed_alone(&harness, &gh, id, &settled);
    assert_eq!(starts_of(&harness, "claude").len(), sessions);
    assert_eq!(effects(&harness, "pull_request_sync"), syncs);
    assert_eq!(unit(&harness, id).attempt, 1);
    assert_eq!(support::remote_file(&harness, "notes.txt"), "fixed again");
}

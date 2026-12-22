#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use jiff::{SignedDuration, Timestamp};
use lane::{
    Check, Checked, Clock, Cx, Landed, MOVED_WITHOUT_LANDING_CHECK, NO_CHECKS, Outcome, Refusal,
    Verdict,
};
use machines::unit::State;
use support::{
    GREETING, Harness, Rewind, SessionPlan, captured, check, effects, exited, fix_and_gate,
    fix_and_hand_back, fix_and_land, landing_checks, push_elsewhere, remote_file, remote_head,
    starts_of,
};

fn ends(
    harness: &Harness,
    claim: &tracker::Claim,
    program: lane::Program,
) -> Result<Outcome, lane::Stop> {
    let mut store = harness.store();
    lane::run(
        &mut harness.setup(&mut store, &harness.worker),
        program,
        claim,
    )
    .ended
}

#[test]
fn a_branch_rewound_while_the_session_runs_gets_the_unit_without_the_dropped_commit() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let rewind = Rewind::of_a_bad_landing(&harness);
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan {
        git_first: vec![rewind.args()],
        ..SessionPlan::done("hello, world")
    });
    let (ended, capture) = captured(|| ends(&harness, &claim, fix_and_land));
    assert!(matches!(ended, Ok(Outcome::Landed(_))), "{ended:?}");
    rewind.assert_landed_without_it(&harness, &capture);
}

#[test]
fn a_later_attempt_on_the_branch_an_earlier_one_cut_before_the_rewind_lands_without_the_drop() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let rewind = Rewind::of_a_bad_landing(&harness);
    let first = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let ended = ends(&harness, &first, fix_and_hand_back);
    assert!(matches!(ended, Ok(Outcome::HandedBack { .. })), "{ended:?}");
    rewind.now();
    let second = harness.claim_next("lane");
    assert_eq!(second.attempt, 2);
    let forgets_every_tip = ["reflog", "expire", "--expire=now", "--all"];
    harness.plan(SessionPlan {
        git_first: vec![forgets_every_tip.map(String::from).to_vec()],
        ..SessionPlan::writes("more.txt", "more")
    });
    let (ended, capture) = captured(|| ends(&harness, &second, fix_and_land));
    assert!(matches!(ended, Ok(Outcome::Landed(_))), "{ended:?}");
    rewind.assert_landed_without_it(&harness, &capture);
    assert_eq!(remote_file(&harness, "more.txt"), "more");
}

#[test]
fn a_branch_rewound_between_the_rebase_and_the_push_is_landed_on_in_a_second_round() {
    let harness = Harness::new();
    let rewind = Arc::new(Rewind::of_a_bad_landing(&harness));
    let (once, rewinds) = (AtomicBool::new(false), rewind.clone());
    harness.check_does("suite", move |_| {
        if !once.swap(true, Ordering::SeqCst) {
            rewinds.now();
        }
        vec![exited(0)]
    });
    let (landing, capture) = captured(|| land_after_gate(&harness, || {}, &landing_checks()));
    assert!(landing.landed.is_ok(), "{:?}", landing.landed);
    rewind.assert_landed_without_it(&harness, &capture);
    assert_eq!(capture.named("land.ended")[0]["rounds"], "2");
}

fn rebased_by_its_session_onto_a_tip_dropped_later(harness: &Harness) -> (tracker::Claim, Rewind) {
    support::keep_no_reflog(harness);
    harness.check_ends("suite", vec![exited(0)]);
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let workspace = Cx::new(&mut setup, &claim).workspace().unwrap();
    support::git(
        &workspace.path,
        &["commit", "-q", "--allow-empty", "-m", "begun"],
    );
    let rewind = Rewind::of_a_bad_landing(harness);
    support::git(&workspace.path, &["fetch", "-q", "origin"]);
    support::git(&workspace.path, &["rebase", "-q", "origin/main"]);
    rewind.now();
    (claim, rewind)
}

#[test]
fn a_tip_only_the_session_fetched_is_known_as_dropped_when_the_unit_lands_without_a_reflog() {
    let harness = Harness::new();
    let (claim, rewind) = rebased_by_its_session_onto_a_tip_dropped_later(&harness);
    harness.plan(SessionPlan::done("hello, world"));
    let (ended, capture) = captured(|| ends(&harness, &claim, fix_and_land));
    assert!(matches!(ended, Ok(Outcome::Landed(_))), "{ended:?}");
    rewind.assert_landed_without_it(&harness, &capture);
}

#[test]
fn a_tip_only_the_session_fetched_is_known_as_dropped_when_a_program_rebases_without_a_reflog() {
    let harness = Harness::new();
    let (claim, rewind) = rebased_by_its_session_onto_a_tip_dropped_later(&harness);
    let path = lane::work_tree(&harness.state_dir, claim.unit.id, claim.attempt);
    std::fs::write(path.join(GREETING), "our greeting").unwrap();
    support::git(&path, &["commit", "-qam", "our work"]);
    let rebased = replay_rebase(&harness, &claim);
    let head = support::git(&path, &["rev-parse", "HEAD"]);
    let onto = support::git(&path, &["rev-parse", "HEAD~2"]);
    assert_eq!(onto, rewind.onto);
    assert_eq!(rebased, lane::Rebase::Onto { head, onto });
}

fn landed_then_lost_and_taken_off(harness: &Harness) -> (tracker::Claim, Refusal) {
    harness.check_ends("suite", vec![exited(0)]);
    let onto = remote_head(harness);
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let clock = PanicsOncePushed {
        inner: harness.clock.clone(),
        origin: harness.origin.clone(),
        before: onto.clone(),
        armed: AtomicBool::new(true),
    };
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        let mut store = harness.store();
        lane::run(
            &mut harness.setup_on(&mut store, &harness.worker, &clock),
            fix_and_land,
            &claim,
        )
    }));
    assert!(crashed.is_err());
    let dropped = vec![remote_head(harness)];
    support::git(&harness.origin, &["update-ref", "refs/heads/main", &onto]);
    (
        claim,
        Refusal::TakenOff {
            onto,
            dropped,
            commits: 1,
        },
    )
}

fn refused_with(harness: &Harness, claim: &tracker::Claim, refusal: &Refusal) {
    let Refusal::TakenOff { onto, .. } = refusal else {
        panic!("{refusal:?}");
    };
    let (ended, capture) = captured(|| ends(harness, claim, fix_and_land));
    let Ok(Outcome::HandedBack { why }) = &ended else {
        panic!("{ended:?}");
    };
    assert_eq!(*why, format!("{refusal:?}"));
    assert_eq!(remote_head(harness), *onto);
    let walked = capture.named("landing.moved");
    assert_eq!(walked.last().unwrap()["event"], "taken_off");
}

#[test]
fn a_landing_taken_off_the_branch_before_its_push_was_recorded_is_not_pushed_again() {
    let harness = Harness::new();
    let (claim, refusal) = landed_then_lost_and_taken_off(&harness);
    refused_with(&harness, &claim, &refusal);
}

#[test]
fn an_attempt_that_adds_nothing_to_work_taken_off_the_branch_is_refused_and_not_landed() {
    let harness = Harness::new();
    let (_, refusal) = landed_then_lost_and_taken_off(&harness);
    let second = next_attempt(&harness);
    harness.plan(SessionPlan::says(lane::Submitted::Done, "already right"));
    refused_with(&harness, &second, &refusal);
    let suites = starts_of(&harness, "suite").len();
    assert_eq!(suites, 1, "only the first landing checked anything");
}

#[test]
fn a_landing_taken_off_the_branch_and_landed_again_by_somebody_is_landed_already() {
    let harness = Harness::new();
    let (claim, _) = landed_then_lost_and_taken_off(&harness);
    push_elsewhere(&harness.origin, GREETING, "hello, world");
    let landed_again = remote_head(&harness);
    let ended = ends(&harness, &claim, fix_and_land);
    assert!(matches!(ended, Ok(Outcome::Landed(_))), "{ended:?}");
    assert_eq!(remote_head(&harness), landed_again);
}

fn after_running(commands: &[Vec<&str>]) -> SessionPlan {
    let owned = |args: &Vec<&str>| args.iter().map(|arg| String::from(*arg)).collect();
    SessionPlan {
        git_first: commands.iter().map(owned).collect(),
        ..SessionPlan::done("hello, world")
    }
}

fn next_attempt(harness: &Harness) -> tracker::Claim {
    harness.clock.advance(SignedDuration::from_mins(31));
    let second = harness.claim_next("lane");
    assert_eq!(second.attempt, 2);
    second
}

#[test]
fn work_taken_off_the_branch_lands_again_by_the_steps_its_refusal_names() {
    let harness = Harness::new();
    let (_, refusal) = landed_then_lost_and_taken_off(&harness);
    let onto = remote_head(&harness);
    let said = refusal.describe();
    assert!(
        said.contains(&format!("run `git reset --hard {onto}` and make")),
        "{said}"
    );
    let second = next_attempt(&harness);
    harness.plan(after_running(&[
        vec!["reset", "-q", "--hard", &onto],
        vec!["commit", "-q", "--allow-empty", "-m", "made again"],
    ]));
    let ended = ends(&harness, &second, fix_and_land);
    assert!(matches!(ended, Ok(Outcome::Landed(_))), "{ended:?}");
    assert_eq!(remote_file(&harness, GREETING), "hello, world");
    assert_ne!(remote_head(&harness), onto);
}

#[test]
fn a_conflict_from_leaving_a_drop_behind_names_it_and_the_rebase_that_lands_without_it() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let mut rewind = Rewind::of_a_bad_landing(&harness);
    push_elsewhere(&harness.origin, GREETING, "a bad greeting");
    rewind.dropped = remote_head(&harness);
    let refused = land_after_gate(&harness, || rewind.now(), &landing_checks());
    let (onto, dropped) = (rewind.onto.as_str(), rewind.dropped.as_str());
    let refusal = refused.landed.unwrap_err();
    let expected = Refusal::Conflict {
        onto: onto.to_owned(),
        dropped: vec![dropped.to_owned()],
    };
    assert_eq!(refusal, expected);
    let (said, way_out) = (
        refusal.describe(),
        format!("`git rebase --onto {onto} {dropped}`"),
    );
    assert!(said.contains(&way_out), "{said}");
    push_elsewhere(&harness.origin, "other.txt", "moved on");
    let second = next_attempt(&harness);
    let takes_it = vec!["rebase", "-q", "-X", "theirs", "--onto", onto, dropped];
    harness.plan(after_running(&[takes_it]));
    let ended = ends(&harness, &second, fix_and_land);
    assert!(matches!(ended, Ok(Outcome::Landed(_))), "{ended:?}");
    rewind.assert_only_the_work_landed(&harness);
    assert_eq!(remote_file(&harness, "other.txt"), "moved on");
}

#[test]
fn a_conflict_from_leaving_two_drops_behind_names_a_way_that_leaves_both() {
    let refusal = Refusal::Conflict {
        onto: String::from("tip"),
        dropped: vec![String::from("one"), String::from("two")],
    };
    let said = refusal.describe();
    assert!(said.contains("one and two"), "{said}");
    assert!(said.contains("`git reset --hard tip`"), "{said}");
}

fn fix_within_greeting_and_land(
    cx: &mut Cx<'_>,
    unit: &tracker::Unit,
) -> Result<Outcome, lane::Stop> {
    match support::fix_and_gate_with(cx, unit, &support::gate_within_greeting())? {
        Ok((workspace, checked)) => {
            let landed = cx.land(&workspace, checked, &landing_checks())?;
            Ok(support::outcome_of_land(landed))
        }
        Err(outcome) => Ok(outcome),
    }
}

#[test]
fn a_gate_on_what_may_change_does_not_count_a_drop_its_session_fetched_as_the_units() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let rewind = Rewind::of_a_bad_landing(&harness);
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan {
        git_first: vec![
            rewind.args(),
            ["fetch", "-q", "origin"].map(String::from).to_vec(),
        ],
        ..SessionPlan::done("hello, world")
    });
    let (ended, capture) = captured(|| ends(&harness, &claim, fix_within_greeting_and_land));
    assert!(matches!(ended, Ok(Outcome::Landed(_))), "{ended:?}");
    rewind.assert_landed_without_it(&harness, &capture);
}

#[test]
fn a_gate_on_what_may_change_does_not_count_a_drop_an_earlier_attempt_was_cut_from() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let rewind = Rewind::of_a_bad_landing(&harness);
    let first = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello"));
    let ended = ends(&harness, &first, fix_within_greeting_and_land);
    assert!(matches!(ended, Ok(Outcome::HandedBack { .. })), "{ended:?}");
    rewind.now();
    let second = harness.claim_next("lane");
    harness.plan(SessionPlan::done("hello, world"));
    let (ended, capture) = captured(|| ends(&harness, &second, fix_within_greeting_and_land));
    assert!(matches!(ended, Ok(Outcome::Landed(_))), "{ended:?}");
    rewind.assert_landed_without_it(&harness, &capture);
}

#[test]
fn a_program_that_rebases_work_taken_off_the_branch_is_told_and_keeps_its_tree() {
    let harness = Harness::new();
    let (_, refusal) = landed_then_lost_and_taken_off(&harness);
    harness.clock.advance(SignedDuration::from_mins(31));
    let second = harness.claim_next("lane");
    let rebased = replay_rebase(&harness, &second);
    let Refusal::TakenOff {
        onto,
        dropped,
        commits,
    } = refusal
    else {
        panic!("{refusal:?}");
    };
    let path = lane::work_tree(&harness.state_dir, second.unit.id, second.attempt);
    assert_eq!(support::git(&path, &["rev-parse", "HEAD"]), dropped[0]);
    assert_eq!(
        rebased,
        lane::Rebase::TakenOff {
            onto,
            dropped,
            commits
        }
    );
}

#[test]
fn a_replayed_rebase_does_not_take_a_newer_tip_merged_in_since_for_a_dropped_one() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let workspace = interrupt_rebase(&harness, &claim, "shared.txt");
    let onto = remote_head(&harness);
    push_elsewhere(&harness.origin, "later.txt", "later");
    support::git(&workspace.path, &["fetch", "-q", "origin"]);
    support::git(
        &workspace.path,
        &["merge", "-q", "--no-edit", "origin/main"],
    );
    let head = support::git(&workspace.path, &["rev-parse", "HEAD"]);
    let (rebased, capture) = captured(|| replay_rebase(&harness, &claim));
    assert_eq!(rebased, lane::Rebase::Onto { head, onto });
    assert!(capture.named("base.rewound").is_empty());
}

#[test]
fn a_landing_that_died_with_its_rebase_unrecorded_leaves_no_dropped_tip_to_the_next_attempt() {
    let harness = Harness::new();
    support::keep_no_reflog(&harness);
    harness.check_ends("suite", vec![exited(0)]);
    let first = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    lose_the_result_of(&store, "rebase");
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &first);
    let (workspace, checked) = fix_and_gate(&mut cx, &first.unit).unwrap().unwrap();
    let rewind = Rewind::of_a_bad_landing(&harness);
    let stop = cx.land(&workspace, checked, &landing_checks()).unwrap_err();
    assert!(stop.to_string().contains("lost before recording"), "{stop}");
    let rebased_onto = support::git(&workspace.path, &["rev-parse", "HEAD^"]);
    assert_eq!(rebased_onto, rewind.dropped);
    rewind.now();
    harness.clock.advance(SignedDuration::from_mins(31));
    let second = harness.claim_next("lane");
    assert_eq!(second.attempt, 2);
    harness.plan(SessionPlan::writes("more.txt", "more"));
    let (ended, capture) = captured(|| ends(&harness, &second, fix_and_land));
    assert!(matches!(ended, Ok(Outcome::Landed(_))), "{ended:?}");
    rewind.assert_landed_without_it(&harness, &capture);
}

#[test]
fn a_claim_that_died_before_its_rebase_ran_still_leaves_the_dropped_commit_behind() {
    let harness = Harness::new();
    let rewind = Rewind::of_a_bad_landing(&harness);
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    lose_the_result_of(&store, "rebase_onto_tip");
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let path = &workspace.path;
    std::fs::write(path.join(GREETING), "our greeting").unwrap();
    support::git(path, &["commit", "-qam", "our work"]);
    let before = support::git(path, &["rev-parse", "HEAD"]);
    rewind.now();
    cx.rebase_onto_tip(&workspace).unwrap_err();
    support::git(path, &["reset", "-q", "--hard", &before]);
    let rebased = replay_rebase(&harness, &claim);
    let head = support::git(path, &["rev-parse", "HEAD"]);
    let onto = support::git(path, &["rev-parse", "HEAD^"]);
    assert_eq!(onto, rewind.onto);
    assert_eq!(rebased, lane::Rebase::Onto { head, onto });
    assert!(!path.join(support::DROPPED).exists());
}

fn lose_the_result_of(store: &store::Store, kind: &str) {
    let trigger = format!(
        "CREATE TEMP TRIGGER interrupt BEFORE UPDATE OF result ON effect
         WHEN NEW.kind = '{kind}'
         BEGIN SELECT RAISE(ABORT, 'lost before recording the rebase'); END;"
    );
    store.sql().unwrap().execute_batch(&trigger).unwrap();
}

struct Landing {
    landed: Result<Landed, Refusal>,
    checked: Checked,
    work_tree: PathBuf,
}

fn land_after_gate(harness: &Harness, between: impl FnOnce(), checks: &[Check]) -> Landing {
    let plan = SessionPlan::done("hello, world");
    land_planned(harness, plan, between, checks)
}

fn land_planned(
    harness: &Harness,
    plan: SessionPlan,
    between: impl FnOnce(),
    checks: &[Check],
) -> Landing {
    let claim = harness.claim("fix the greeting");
    harness.plan(plan);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let (workspace, checked) = fix_and_gate(&mut cx, &claim.unit).unwrap().unwrap();
    between();
    let landed = cx.land(&workspace, checked.clone(), checks).unwrap();
    Landing {
        landed,
        checked,
        work_tree: workspace.path,
    }
}

fn kinds(harness: &Harness) -> Vec<String> {
    effects(harness).into_iter().map(|row| row.2).collect()
}

fn rebase_in_progress(work_tree: &std::path::Path) -> bool {
    ["rebase-merge", "rebase-apply"].iter().any(|state| {
        work_tree
            .join(support::git(work_tree, &["rev-parse", "--git-path", state]))
            .exists()
    })
}

#[test]
fn lands_the_candidate_itself_when_the_remote_did_not_move_and_runs_a_gate_check_once() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let (settled, capture) = captured(|| {
        lane::run(
            &mut harness.setup(&mut store, &harness.worker),
            fix_and_land,
            &claim,
        )
    });
    let Ok(Outcome::Landed(landed)) = &settled.ended else {
        panic!("{settled:?}");
    };
    assert_eq!(
        kinds(&harness),
        [
            "workspace",
            "session",
            "check",
            "rebase",
            "check",
            "check",
            "push"
        ]
    );
    assert_eq!(remote_head(&harness), landed.commit());
    assert_eq!(
        support::git(&harness.origin, &["log", "-1", "--format=%s", "main"]),
        "unit 1: fix the greeting"
    );
    assert_eq!(starts_of(&harness, "check-greeting").len(), 1);
    assert_eq!(starts_of(&harness, "suite").len(), 1);
    assert_eq!(capture.named("check.reused").len(), 1);
    assert_eq!(harness.unit(&claim).state, State::Done);
    let ended = capture.named("land.ended");
    assert_eq!(ended[0]["commit"], landed.commit());
}

#[test]
fn a_remote_that_moved_without_a_conflict_is_rebased_onto_checked_again_and_pushed() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let origin = harness.origin.clone();
    let landing = land_after_gate(
        &harness,
        || push_elsewhere(&origin, "other.txt", "from elsewhere"),
        &landing_checks(),
    );
    let landed = landing.landed.unwrap();
    assert_ne!(landed.commit(), landing.checked.commit());
    assert_eq!(remote_head(&harness), landed.commit());
    assert_eq!(remote_file(&harness, GREETING), "hello, world");
    assert_eq!(remote_file(&harness, "other.txt"), "from elsewhere");
    assert_eq!(starts_of(&harness, "check-greeting").len(), 2);
    assert_eq!(starts_of(&harness, "suite").len(), 1);
    assert_eq!(
        support::git(&landing.work_tree, &["rev-parse", "HEAD"]),
        landed.commit()
    );
}

#[test]
fn a_conflict_is_refused_with_the_tree_clean_and_the_branch_at_the_candidate() {
    let harness = Harness::new();
    let origin = harness.origin.clone();
    let landing = land_after_gate(
        &harness,
        || push_elsewhere(&origin, GREETING, "hi there"),
        &landing_checks(),
    );
    let elsewhere = remote_head(&harness);
    assert_eq!(
        landing.landed,
        Err(Refusal::Conflict {
            onto: elsewhere,
            dropped: Vec::new()
        })
    );
    assert!(support::git(&landing.work_tree, &["status", "--porcelain"]).is_empty());
    assert!(!rebase_in_progress(&landing.work_tree));
    assert_eq!(
        support::git(&harness.root, &["rev-parse", &harness.branch(1)]),
        landing.checked.commit()
    );
    assert_eq!(remote_file(&harness, GREETING), "hi there");
    assert!(starts_of(&harness, "suite").is_empty());
    assert_eq!(kinds(&harness).last().unwrap(), "rebase");
}

#[test]
fn a_landing_check_that_fails_is_refused_and_nothing_is_pushed() {
    let harness = Harness::new();
    harness.check_fails_on_the_work_only("suite", 1);
    let before = remote_head(&harness);
    let landing = land_after_gate(&harness, || {}, &landing_checks());
    let Err(Refusal::Failed(findings)) = landing.landed else {
        panic!("{:?}", landing.landed);
    };
    assert_eq!((findings.check.as_str(), findings.exit), ("suite", Some(1)));
    assert_eq!(remote_head(&harness), before);
    assert!(!kinds(&harness).contains(&String::from("push")));
}

#[test]
fn a_lane_landing_on_a_broken_branch_hears_so_and_its_base_tree_is_removed() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(1)]);
    let before = remote_head(&harness);
    let landing = land_after_gate(&harness, || {}, &landing_checks());
    let Err(Refusal::BranchBroken { base, findings }) = landing.landed else {
        panic!("{:?}", landing.landed);
    };
    assert_eq!(
        (base.as_str(), findings.check.as_str()),
        (before.as_str(), "suite")
    );
    assert!(!lane::base_tree(&harness.state_dir, tracker::UnitId(1), 1).exists());
    assert_eq!(remote_head(&harness), before);
}

#[test]
fn an_empty_change_that_fails_a_check_its_tip_passed_does_not_blame_the_branch() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let first = land_after_gate(&harness, || {}, &landing_checks());
    let tip = first.landed.unwrap();
    harness.check_ends("suite", vec![exited(1)]);
    let plan = SessionPlan::commits_nothing();
    let empty = land_planned(&harness, plan, || {}, &landing_checks());
    assert_ne!(empty.checked.commit(), tip.commit());
    let Err(Refusal::Failed(findings)) = empty.landed else {
        panic!("{:?}", empty.landed);
    };
    assert_eq!((findings.check.as_str(), findings.exit), ("suite", Some(1)));
    assert_eq!(
        starts_of(&harness, "suite").len(),
        2,
        "the pass at the tip is known, so nothing runs there again"
    );
}

#[test]
fn a_remote_that_moves_between_the_rebase_and_the_push_is_landed_in_a_second_round() {
    let harness = Harness::new();
    let origin = harness.origin.clone();
    let pushed = AtomicBool::new(false);
    harness.check_does("suite", move |_| {
        if !pushed.swap(true, Ordering::SeqCst) {
            push_elsewhere(&origin, "other.txt", "raced");
        }
        vec![exited(0)]
    });
    let (landing, capture) = captured(|| land_after_gate(&harness, || {}, &landing_checks()));
    let landed = landing.landed.unwrap();
    assert_eq!(remote_head(&harness), landed.commit());
    assert_eq!(remote_file(&harness, "other.txt"), "raced");
    assert_eq!(remote_file(&harness, GREETING), "hello, world");
    assert_eq!(
        kinds(&harness)[3..],
        [
            "rebase", "check", "check", "push", "rebase", "check", "check", "push"
        ]
    );
    assert_eq!(starts_of(&harness, "suite").len(), 2);
    assert_eq!(capture.named("land.ended")[0]["rounds"], "2");
}

#[test]
fn a_remote_that_moves_before_every_push_is_refused_after_three_rounds() {
    let harness = Harness::new();
    let origin = harness.origin.clone();
    let races = AtomicU32::new(0);
    harness.check_does("suite", move |_| {
        let n = races.fetch_add(1, Ordering::SeqCst);
        push_elsewhere(&origin, &format!("race-{n}.txt"), "raced");
        vec![exited(0)]
    });
    let landing = land_after_gate(&harness, || {}, &landing_checks());
    assert_eq!(landing.landed, Err(Refusal::KeptMoving { rounds: 3 }));
    assert_eq!(starts_of(&harness, "suite").len(), 3);
    assert_eq!(
        support::git(
            &harness.origin,
            &["log", "--format=%s", "--grep", "unit 1", "main"]
        ),
        ""
    );
}

#[test]
fn without_landing_checks_a_moved_remote_is_no_verdict() {
    let harness = Harness::new();
    let origin = harness.origin.clone();
    let landing = land_after_gate(
        &harness,
        || push_elsewhere(&origin, "other.txt", "moved"),
        &[],
    );
    assert_eq!(
        landing.landed,
        Err(Refusal::NoVerdict {
            check: String::new(),
            why: String::from(MOVED_WITHOUT_LANDING_CHECK)
        })
    );
    assert!(!kinds(&harness).contains(&String::from("push")));
}

struct PanicsOncePushed {
    inner: Arc<lane::VirtualClock>,
    origin: PathBuf,
    before: String,
    armed: AtomicBool,
}

impl Clock for PanicsOncePushed {
    fn now(&self) -> Timestamp {
        if self.armed.load(Ordering::SeqCst)
            && support::git(&self.origin, &["rev-parse", "main"]) != self.before
        {
            self.armed.store(false, Ordering::SeqCst);
            panic!("the lane died after the push and before its result was written");
        }
        self.inner.now()
    }

    fn awake(&self) -> SignedDuration {
        self.inner.awake()
    }

    fn sleep(&self, duration: SignedDuration) {
        self.inner.sleep(duration);
    }
}

#[test]
fn a_crash_after_the_push_is_found_landed_on_resume_and_pushes_nothing() {
    let harness = Harness::new();
    harness.check_ends("suite", vec![exited(0)]);
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let clock = PanicsOncePushed {
        inner: harness.clock.clone(),
        origin: harness.origin.clone(),
        before: remote_head(&harness),
        armed: AtomicBool::new(true),
    };
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        let mut store = harness.store();
        lane::run(
            &mut harness.setup_on(&mut store, &harness.worker, &clock),
            fix_and_land,
            &claim,
        )
    }));
    assert!(crashed.is_err());
    let landed_by_the_crashed_run = remote_head(&harness);
    assert!(!effects(&harness).last().unwrap().3);
    let mut store = harness.store();
    let (settled, capture) = captured(|| {
        lane::run(
            &mut harness.setup(&mut store, &harness.worker),
            fix_and_land,
            &claim,
        )
    });
    let Ok(Outcome::Landed(landed)) = &settled.ended else {
        panic!("{settled:?}");
    };
    assert_eq!(landed.commit(), landed_by_the_crashed_run);
    let pushes: Vec<_> = capture
        .named("git.run")
        .into_iter()
        .filter(|fields| fields["args"].starts_with("push"))
        .collect();
    assert!(pushes.is_empty(), "{pushes:?}");
    assert!(effects(&harness).iter().all(|row| row.3));
    assert_eq!(starts_of(&harness, "suite").len(), 1);
    assert_eq!(harness.unit(&claim).state, State::Done);
}

#[test]
fn checking_against_no_checks_is_no_verdict() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let lane::Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("fix")).unwrap()
    else {
        panic!("not done");
    };
    assert_eq!(
        cx.check(&workspace, &candidate, &[]).unwrap(),
        Verdict::NoVerdict {
            check: String::new(),
            why: String::from(NO_CHECKS)
        }
    );
    assert!(starts_of(&harness, "check-greeting").is_empty());
}

#[test]
fn files_a_check_writes_are_cleared_so_the_next_step_finds_the_candidate() {
    let harness = Harness::new();
    harness.check_does("check-writes", |spec| {
        std::fs::write(spec.dir.join("cache.pyc"), "from the check").unwrap();
        std::fs::create_dir_all(spec.dir.join("build")).unwrap();
        std::fs::write(spec.dir.join("build").join("out"), "from the check").unwrap();
        std::fs::write(spec.dir.join(GREETING), "rewritten by the check").unwrap();
        vec![exited(0)]
    });
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let lane::Said::Done { candidate, .. } =
        cx.session(&workspace, &support::ask("fix it")).unwrap()
    else {
        panic!("not done");
    };
    let writes = [check("writes", "check-writes")];
    let Verdict::Pass(checked) = cx.check(&workspace, &candidate, &writes).unwrap() else {
        panic!("the check did not pass");
    };
    let landed = cx.land(&workspace, checked, &[]).unwrap().unwrap();
    assert_eq!(remote_head(&harness), landed.commit());
    assert_eq!(remote_file(&harness, GREETING), "hello, world");
    assert!(!workspace.path.join("cache.pyc").exists());
    assert!(!workspace.path.join("build").exists());
    assert_eq!(
        support::git(&workspace.path, &["status", "--porcelain"]),
        ""
    );
}

fn interrupt_rebase(harness: &Harness, claim: &tracker::Claim, file: &str) -> lane::Workspace {
    let mut store = harness.store();
    lose_the_result_of(&store, "rebase_onto_tip");
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, claim);
    let workspace = cx.workspace().unwrap();
    std::fs::write(workspace.path.join(GREETING), "our greeting").unwrap();
    support::git(&workspace.path, &["commit", "-qam", "our work"]);
    push_elsewhere(&harness.origin, file, "their change");
    let stop = cx.rebase_onto_tip(&workspace).unwrap_err();
    assert!(stop.to_string().contains("lost before recording"), "{stop}");
    assert!(!effects(harness).last().unwrap().3);
    workspace
}

fn replay_rebase(harness: &Harness, claim: &tracker::Claim) -> lane::Rebase {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, claim);
    let workspace = cx.workspace().unwrap();
    cx.rebase_onto_tip(&workspace).unwrap()
}

#[test]
fn a_claim_picks_up_a_rebase_git_finished_and_replays_it_without_touching_later_work() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let workspace = interrupt_rebase(&harness, &claim, "shared.txt");
    let path = &workspace.path;
    let onto = remote_head(&harness);
    let head = support::git(path, &["rev-parse", "HEAD"]);
    assert_eq!(support::git(path, &["rev-parse", "HEAD^"]), onto);
    assert_eq!(
        support::git(path, &["show", "HEAD:greeting.txt"]),
        "our greeting"
    );
    push_elsewhere(&harness.origin, "later.txt", "later");
    let expected = lane::Rebase::Onto { head, onto };
    assert_eq!(replay_rebase(&harness, &claim), expected);
    assert!(effects(&harness).iter().all(|row| row.3));
    std::fs::write(path.join(GREETING), "later work").unwrap();
    let (replayed, capture) = captured(|| replay_rebase(&harness, &claim));
    assert_eq!(replayed, expected);
    assert!(capture.named("git.run").is_empty());
    assert_eq!(
        std::fs::read_to_string(path.join(GREETING)).unwrap(),
        "later work"
    );
}

#[test]
fn a_claim_interrupted_in_a_conflict_gets_the_conflict_back_and_keeps_its_clean_branch() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let workspace = interrupt_rebase(&harness, &claim, GREETING);
    let path = &workspace.path;
    let original = support::git(path, &["rev-parse", "HEAD"]);
    assert_ne!(original, workspace.head);
    let onto = remote_head(&harness);
    let stopped = std::process::Command::new("git")
        .args(["rebase", &onto])
        .current_dir(path)
        .output()
        .unwrap();
    assert!(
        !stopped.status.success() && rebase_in_progress(path),
        "{stopped:?}"
    );
    push_elsewhere(&harness.origin, GREETING, "our greeting");
    let expected = lane::Rebase::Conflict {
        onto,
        dropped: Vec::new(),
    };
    assert_eq!(replay_rebase(&harness, &claim), expected);
    assert!(!rebase_in_progress(path));
    assert_eq!(
        support::git(path, &["rev-parse", "--abbrev-ref", "HEAD"]),
        workspace.branch
    );
    assert_eq!(support::git(path, &["rev-parse", "HEAD"]), original);
    assert_eq!(support::git(path, &["status", "--porcelain"]), "");
    assert_eq!(replay_rebase(&harness, &claim), expected);
}

#[test]
fn a_claim_cannot_start_a_rebase_over_uncommitted_work() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let file = workspace.path.join(GREETING);
    std::fs::write(&file, "uncommitted").unwrap();
    assert!(matches!(
        cx.rebase_onto_tip(&workspace),
        Err(lane::Stop::Broken(lane::Error::NotReadyToRebase { .. }))
    ));
    assert_eq!(std::fs::read_to_string(file).unwrap(), "uncommitted");
}

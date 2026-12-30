#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/pull_requests.rs"]
mod pull_requests;
mod support;

use jiff::SignedDuration;
use lane::{Cx, Merges, Mode, Outcome, PullRequest, Stop, Submitted};
use machines::unit::State;
use pull_requests::{
    EVERY, Lane, PASSED_TEST, REFUSAL, add, factory_merges, fix_review, opened_with_failing_checks,
    owner_merges, passes_the_gate, pull_request, reviewed_commits, says_conflicting,
    stack_lander_round, stacked, stacks, stuck_on, the_owner_commits_on_the_branch,
    the_owner_pushes_to_the_branch, unit,
};
use support::fake_gh::FakeGh;
use support::{GREETING, Harness, SessionPlan, fix_and_gate};
use tracker::{Cause, Unit};

fn with_no_rounds(cx: &mut Cx<'_>, unit: &Unit, merges: Merges) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                rounds: 0,
                conflict_rounds: 0,
                ..pull_request(merges)
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

fn stops_when_the_branch_moves_back_and_lands_once_cleaned(
    program: lane::Program,
    after_the_move: fn(&Harness, &FakeGh, &str),
) {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    stacks(&harness, &gh);
    let lane = Lane {
        owner_program: program,
        ..Lane::new(&harness, &gh)
    };
    let dropped = support::lands_what_will_be_dropped(&harness);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    assert_eq!(unit(&harness, id).state, State::Waiting);
    support::moves_the_branch_back(&harness.origin);
    after_the_move(&harness, &gh, &dropped);
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    let why = support::stuck_for(&harness, id, &dropped);
    let cause = stuck_on(&harness, id);
    assert!(
        !matches!(cause, Cause::FixRounds | Cause::ConflictRounds),
        "{cause:?}"
    );
    assert_eq!(gh.state_of(1), "OPEN");
    support::owner_runs_and_requeues(&harness, id, &why, support::KEEPS_ITS_OWN);
    let _ = std::fs::remove_file(gh.pr(1).join("mergeable"));
    harness.plan(SessionPlan::says(Submitted::Done, "already right"));
    lane.work(Mode::Once);
    assert_eq!(unit(&harness, id).state, State::Waiting);
    gh.owner_merges(1, "--merge");
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    assert_eq!(unit(&harness, id).state, State::Done);
    assert!(!support::remote_holds(&harness, support::DROPPED));
    assert_eq!(support::remote_file(&harness, GREETING), "hello, world");
}

#[test]
fn a_unit_waiting_on_its_pull_request_stops_when_the_branch_moves_back_and_lands_once_cleaned() {
    for program in [owner_merges, factory_merges, stacked] {
        stops_when_the_branch_moves_back_and_lands_once_cleaned(program, |_, _, _| {});
    }
}

#[test]
fn a_unit_with_no_rounds_left_still_names_the_dropped_commits_when_the_branch_moves_back() {
    stops_when_the_branch_moves_back_and_lands_once_cleaned(
        |cx, unit| with_no_rounds(cx, unit, Merges::Project),
        |_, _, _| {},
    );
    stops_when_the_branch_moves_back_and_lands_once_cleaned(
        |cx, unit| with_no_rounds(cx, unit, Merges::Factory),
        |_, gh, _| says_conflicting(gh, 1),
    );
    stops_when_the_branch_moves_back_and_lands_once_cleaned(
        |cx, unit| with_no_rounds(cx, unit, Merges::StackLander),
        |harness, gh, dropped| {
            std::fs::write(gh.state.join("moved_back_from"), dropped).unwrap();
            passes_the_gate(gh);
            assert_eq!(stack_lander_round(harness, gh).sent_back, [1]);
        },
    );
}

#[test]
fn a_unit_let_through_after_github_was_asked_is_handed_back_and_lands_without_a_fix_round() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    support::lands_what_will_be_dropped(&harness);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    support::moves_the_branch_back(&harness.origin);
    harness.clock.advance(EVERY);
    lane.ask_github();
    let let_through = format!(
        "{}:refs/wf/let-through/{}/{}",
        gh.head_of(1),
        harness.store_branch(1),
        support::remote_head(&harness)
    );
    support::git(&harness.root, &["push", "-q", "origin", &let_through]);
    let settled = lane.work(Mode::Once);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::HandedBack { .. })),
        "{settled:?}"
    );
    harness.plan(SessionPlan::says(Submitted::Done, "already right"));
    harness.clock.advance(SignedDuration::from_hours(1));
    lane.work(Mode::Once);
    assert_eq!(unit(&harness, id).state, State::Waiting);
    gh.owner_merges(1, "--merge");
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    assert_eq!(unit(&harness, id).state, State::Done);
    assert!(support::remote_holds(&harness, support::DROPPED));
}

const BEFORE_THE_GREETING: &str = "before-the-greeting";

fn with_one_reviewed_round(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                rounds: 1,
                gate: [support::check(BEFORE_THE_GREETING, BEFORE_THE_GREETING)]
                    .into_iter()
                    .chain(support::greeting_checks())
                    .collect(),
                review: Some(fix_review()),
                ..pull_request(Merges::Factory)
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum MovesBack {
    InTheFixSession,
    DuringItsChecks,
    AtItsReview,
}

fn keeps_a_fix_never_pushed_when_the_branch_moves_back(
    fix: (&str, &str),
    moves_back: MovesBack,
    owner_pushes_too: bool,
) {
    let harness = Harness::new();
    harness.check_ends(BEFORE_THE_GREETING, vec![support::exited(0)]);
    let gh = FakeGh::new(&harness);
    let lane = Lane {
        owner_program: with_one_reviewed_round,
        ..Lane::new(&harness, &gh)
    };
    let dropped = support::lands_what_will_be_dropped(&harness);
    let id = add(&harness, "owner");
    let opened = opened_with_failing_checks(&harness, &gh, &lane);
    let mut while_it_works = vec![moves_back_in_the_session(&harness)];
    if owner_pushes_too {
        let owners = the_owner_commits_on_the_branch(&harness, &gh);
        let branch = gh.branch_of(1);
        let push = [
            "-C",
            owners.to_str().unwrap(),
            "push",
            "-q",
            "origin",
            &branch,
        ];
        while_it_works.push(push.map(String::from).to_vec());
    }
    let mut writes = SessionPlan::writes(fix.0, fix.1);
    match moves_back {
        MovesBack::InTheFixSession => {
            writes.git_first = while_it_works;
            harness.plan(writes);
        }
        MovesBack::DuringItsChecks => {
            harness.plan(writes);
            harness.check_does(BEFORE_THE_GREETING, move |spec| {
                for args in &while_it_works {
                    let args: Vec<&str> = args.iter().map(String::as_str).collect();
                    support::git(&spec.dir, &args);
                }
                vec![support::exited(0)]
            });
        }
        MovesBack::AtItsReview => {
            harness.plan(writes);
            harness.plan(SessionPlan {
                git_first: while_it_works,
                ..SessionPlan::says(Submitted::Fix, REFUSAL)
            });
        }
    }
    lane.work(Mode::Once);
    assert_eq!(gh.head_of(1) == opened, !owner_pushes_too);
    harness.check_ends(BEFORE_THE_GREETING, vec![support::exited(0)]);
    let reviewed = usize::from(moves_back == MovesBack::AtItsReview);
    assert_eq!(reviewed_commits(&harness).len(), reviewed);
    let why = support::stuck_for(&harness, id, &dropped);
    assert!(why.contains("was never pushed"), "{why}");
    support::owner_runs_and_requeues(&harness, id, &why, support::KEEPS_ITS_OWN);
    let branch = harness.store_branch(1);
    let kept = |file: &str| support::git(&harness.root, &["show", &format!("{branch}:{file}")]);
    assert_eq!(kept(fix.0), fix.1);
    if owner_pushes_too {
        assert_eq!(kept("owner.txt"), "the owner's touch");
    }
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::UntilEmpty);
    assert_eq!(unit(&harness, id).state, State::Done);
    assert!(!support::remote_holds(&harness, support::DROPPED));
    assert_eq!(support::remote_file(&harness, GREETING), "hello, world");
    if fix.0 != GREETING {
        assert_eq!(support::remote_file(&harness, fix.0), fix.1);
    }
}

#[test]
fn a_fix_a_review_refused_in_the_last_round_is_kept_by_the_commands_when_the_branch_moves_back() {
    for owner_pushes_too in [false, true] {
        keeps_a_fix_never_pushed_when_the_branch_moves_back(
            ("notes.txt", "refused"),
            MovesBack::AtItsReview,
            owner_pushes_too,
        );
    }
}

#[test]
fn a_fix_stopped_at_its_first_check_is_kept_by_the_commands_with_what_the_owner_pushed() {
    for owner_pushes_too in [false, true] {
        keeps_a_fix_never_pushed_when_the_branch_moves_back(
            ("notes.txt", "never checked"),
            MovesBack::InTheFixSession,
            owner_pushes_too,
        );
    }
}

#[test]
fn a_fix_that_failed_the_gate_in_the_last_round_is_kept_by_the_commands_when_the_branch_moves_back()
{
    keeps_a_fix_never_pushed_when_the_branch_moves_back(
        (GREETING, "hello, wrld"),
        MovesBack::DuringItsChecks,
        false,
    );
}

fn moves_back_in_the_session(harness: &Harness) -> Vec<String> {
    let origin = harness.origin.to_str().unwrap();
    ["--git-dir", origin, "update-ref"]
        .into_iter()
        .chain(["refs/heads/main", "main~1"])
        .map(str::to_owned)
        .collect()
}

fn refuses_as_the_branch_moves_back(harness: &Harness) -> SessionPlan {
    SessionPlan {
        git_first: vec![moves_back_in_the_session(harness)],
        ..SessionPlan::says(Submitted::Fix, REFUSAL)
    }
}

fn with_one_conflict_round(cx: &mut Cx<'_>, unit: &Unit, rounds: u32) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                rounds,
                conflict_rounds: 1,
                review: Some(fix_review()),
                ..pull_request(Merges::Factory)
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

#[test]
fn a_refused_conflict_resolution_is_kept_by_the_commands_when_the_branch_moves_back() {
    let programs: [lane::Program; 2] = [
        |cx, unit| with_one_conflict_round(cx, unit, 0),
        |cx, unit| with_one_conflict_round(cx, unit, 1),
    ];
    for (corrections, owner_program) in programs.into_iter().enumerate() {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        let lane = Lane {
            owner_program,
            ..Lane::new(&harness, &gh)
        };
        let id = add(&harness, "owner");
        std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
        harness.plan(SessionPlan::done("hello, world"));
        lane.work(Mode::Once);
        let opened = gh.head_of(1);
        support::push_elsewhere(&harness.origin, GREETING, "hi");
        let dropped = support::remote_head(&harness);
        let notes = (String::from("notes.txt"), String::from("both sides"));
        harness.plan(SessionPlan {
            writes: vec![notes],
            ..SessionPlan::done("hello, world")
        });
        if corrections == 1 {
            harness.plan(SessionPlan::says(Submitted::Fix, REFUSAL));
            harness.plan(SessionPlan::writes("notes.txt", "corrected"));
        }
        harness.plan(refuses_as_the_branch_moves_back(&harness));
        harness.clock.advance(EVERY);
        lane.work(Mode::Once);
        assert_eq!(gh.head_of(1), opened);
        let why = support::stuck_for(&harness, id, &dropped);
        let merge = &reviewed_commits(&harness)[0];
        let carried = format!("what was written in {merge} is carried over");
        assert!(why.contains(&carried), "{why}");
        support::owner_runs_and_requeues(&harness, id, &why, support::KEEPS_ITS_OWN);
        let written = ["both sides", "corrected"][corrections];
        let notes = format!("{}:notes.txt", harness.store_branch(1));
        assert_eq!(support::git(&harness.root, &["show", &notes]), written);
        harness.plan(SessionPlan::says(Submitted::Done, "already right"));
        lane.work(Mode::UntilEmpty);
        assert_eq!(unit(&harness, id).state, State::Done);
        assert_eq!(support::remote_file(&harness, "notes.txt"), written);
        assert_eq!(support::remote_file(&harness, GREETING), "hello, world");
        let landed = support::git(&harness.origin, &["log", "--format=%H", "main"]);
        assert!(!landed.contains(&dropped), "{landed}");
    }
}

#[test]
fn a_refused_merge_that_could_bring_the_dropped_commit_back_is_named_as_lost_before_the_commands() {
    let harness = Harness::new();
    harness.check_ends(BEFORE_THE_GREETING, vec![support::exited(0)]);
    let gh = FakeGh::new(&harness);
    let lane = Lane {
        owner_program: with_one_reviewed_round,
        ..Lane::new(&harness, &gh)
    };
    let dropped = support::lands_what_will_be_dropped(&harness);
    let id = add(&harness, "owner");
    opened_with_failing_checks(&harness, &gh, &lane);
    let git = |args: &[&str]| args.iter().map(|&arg| arg.to_owned()).collect::<Vec<_>>();
    harness.plan(SessionPlan {
        git_first: vec![
            git(&["switch", "-q", "--detach", &format!("{dropped}~1")]),
            git(&["commit", "-q", "--allow-empty", "-m", "beside the dropped"]),
            git(&["switch", "-q", "--detach", "-"]),
            git(&["merge", "-q", "--no-ff", "--no-commit", "HEAD@{1}"]),
        ],
        ..SessionPlan::writes("notes.txt", "written in the merge")
    });
    harness.plan(refuses_as_the_branch_moves_back(&harness));
    lane.work(Mode::Once);
    let why = support::stuck_for(&harness, id, &dropped);
    let merge = &reviewed_commits(&harness)[0];
    let lost = format!("These commands lose what was written in the merges {merge}");
    let (before, _) = why.split_once(support::KEEPS_ITS_OWN).unwrap();
    assert!(before.contains(&lost), "{why}");
    let show = before.lines().find(|line| line.contains("--remerge-diff"));
    let shown = std::process::Command::new("sh")
        .args(["-ec", show.unwrap()])
        .output()
        .unwrap();
    let shown = String::from_utf8(shown.stdout).unwrap();
    assert!(shown.contains("+written in the merge"), "{shown}");
    support::owner_runs_and_requeues(&harness, id, &why, support::KEEPS_ITS_OWN);
    let branch = harness.store_branch(1);
    let kept = support::git(&harness.root, &["ls-tree", "--name-only", &branch]);
    assert!(!kept.contains(support::DROPPED), "{kept}");
}

fn is_not_overwritten_when_pushed_after_wf_stopped(
    pushes: fn(&Harness, &FakeGh) -> String,
    adds: &[&str],
) {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane::new(&harness, &gh);
    let dropped = support::lands_what_will_be_dropped(&harness);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    support::moves_the_branch_back(&harness.origin);
    harness.clock.advance(EVERY);
    lane.work(Mode::Once);
    let why = support::stuck_for(&harness, id, &dropped);
    let pushed_since = pushes(&harness, &gh);
    let (_, ran) = support::owner_runs(&why, support::KEEPS_ITS_OWN);
    assert!(!ran.status.success(), "{ran:?}");
    assert_eq!(gh.head_of(1), pushed_since);
    support::owner_runs_and_requeues(&harness, id, &why, support::ADDS_WHAT_WAS_PUSHED_SINCE);
    let pushed = gh.head_of(1);
    assert_ne!(pushed, pushed_since);
    let range = format!("main..{pushed}");
    let files = ["log", "--format=", "--name-only", &range];
    let files = support::git(&harness.origin, &files);
    let files: std::collections::BTreeSet<&str> =
        files.lines().filter(|line| !line.is_empty()).collect();
    let own = [GREETING].into_iter().chain(adds.iter().copied()).collect();
    assert_eq!(files, own);
    let branch = support::git(&harness.root, &["rev-parse", &harness.store_branch(1)]);
    assert_eq!(branch, pushed);
}

#[test]
fn a_commit_pushed_after_wf_stopped_refuses_the_push_and_is_added_by_the_next_commands() {
    is_not_overwritten_when_pushed_after_wf_stopped(the_owner_pushes_to_the_branch, &["owner.txt"]);
}

#[test]
fn the_default_branch_merged_in_after_wf_stopped_leaves_the_next_commands_nothing_to_add() {
    is_not_overwritten_when_pushed_after_wf_stopped(
        |harness, gh| {
            let origin = harness.origin.to_str().unwrap();
            let branch = gh.branch_of(1);
            let updates = harness.dir.path().join("updates");
            support::push_elsewhere(&harness.origin, "later.txt", "a later landing");
            let clone = ["clone", "-q", "-b", &branch, origin, "updates"];
            support::git(harness.dir.path(), &clone);
            support::git(&updates, &["merge", "-q", "--no-edit", "origin/main"]);
            support::git(&updates, &["push", "-q", "origin", &branch]);
            gh.head_of(1)
        },
        &[],
    );
}

#[test]
fn a_commit_pushed_just_before_the_merge_is_kept_by_the_commands_when_the_branch_moved_back() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane {
        owner_program: factory_merges,
        ..Lane::new(&harness, &gh)
    };
    let dropped = support::lands_what_will_be_dropped(&harness);
    let id = add(&harness, "owner");
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    harness.clock.advance(EVERY);
    lane.ask_github();
    support::moves_the_branch_back(&harness.origin);
    let owners = the_owner_pushes_to_the_branch(&harness, &gh);
    lane.work(Mode::Once);
    let why = support::stuck_for(&harness, id, &dropped);
    assert!(why.contains(&owners), "{why}");
    support::owner_runs_and_requeues(&harness, id, &why, support::KEEPS_ITS_OWN);
    let held = support::git(&harness.origin, &["ls-tree", "--name-only", &gh.head_of(1)]);
    assert!(held.contains("owner.txt"), "{held}");
    assert!(!held.contains(support::DROPPED), "{held}");
}

#[test]
fn a_dropped_commit_pushed_to_the_branch_is_seen_in_a_checkout_that_fetches_only_the_default_branch()
 {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let lane = Lane {
        owner_program: factory_merges,
        ..Lane::new(&harness, &gh)
    };
    let only_main = "+refs/heads/main:refs/remotes/origin/main";
    let config = ["config", "--replace-all", "remote.origin.fetch", only_main];
    support::git(&harness.root, &config);
    let dropped = support::lands_what_will_be_dropped(&harness);
    support::git(&harness.root, &["fetch", "-q", "origin"]);
    let id = add(&harness, "owner");
    let bad = harness.dir.path().join("bad");
    let origin = harness.origin.to_str().unwrap();
    support::git(harness.dir.path(), &["clone", "-q", origin, "bad"]);
    support::moves_the_branch_back(&harness.origin);
    harness.plan(SessionPlan::done("hello, world"));
    lane.work(Mode::Once);
    assert_eq!(unit(&harness, id).state, State::Waiting);
    support::git(&bad, &["fetch", "-q", "origin", &gh.branch_of(1)]);
    support::git(&bad, &["merge", "-q", "--no-edit", "FETCH_HEAD"]);
    let to_the_branch = format!("HEAD:refs/heads/{}", gh.branch_of(1));
    support::git(&bad, &["push", "-q", "origin", &to_the_branch]);
    std::fs::write(gh.state.join("checks"), PASSED_TEST).unwrap();
    for _ in ["the head moved", "its checks passed"] {
        harness.clock.advance(EVERY);
        lane.work(Mode::Once);
    }
    support::stuck_for(&harness, id, &dropped);
    assert_eq!(gh.state_of(1), "OPEN");
}

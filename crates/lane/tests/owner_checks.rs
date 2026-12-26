#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use lane::{
    Check, CheckRun, Clock, Cx, FilesOfRun, OnTheseFiles, OwnerCheckRun, Reuse, RunAsk, RunCheck,
    Said, Verdict,
};
use os::{End, How, Observed};
use support::owner_session::{
    FAILURES_BEHIND_CODE_0, GATE, NOTES, OwnerSession, PANICS_OF_A_PASSING_TEST, RUNNING, passed,
    reused, unit_judged,
};
use support::{Harness, SessionPlan, exited, git, run_check, starts_of};

fn session_in<'a>(harness: &'a Harness, checkout: &Path, holder: &str) -> OwnerSession<'a> {
    OwnerSession::new(harness, checkout, holder, run_check(GATE, GATE))
}

fn session(harness: &Harness) -> OwnerSession<'_> {
    OwnerSession::of(harness)
}

fn another_work_tree(harness: &Harness, name: &str, commit: &str) -> PathBuf {
    let tree = harness.dir.path().join(name);
    let path = tree.to_str().unwrap();
    git(
        &harness.root,
        &["worktree", "add", "-q", "--detach", path, commit],
    );
    tree
}

#[test]
fn a_check_answers_pass_fail_or_no_verdict_in_the_checkout_and_names_its_job_and_output() {
    for (code, verdict, says) in [
        (0, "pass", "the check gate passed."),
        (1, "fail", "the check gate failed: exit 1."),
        (
            127,
            "no_verdict",
            "the check gate gave no verdict: could not run: exit 127.",
        ),
    ] {
        let harness = Harness::new();
        harness.check_ends(GATE, vec![exited(code)]);
        let mut session = session(&harness);
        let run = session.runs();
        assert_eq!(run.verdict(), verdict);
        let words = run.in_words();
        let job = run.job().unwrap();
        assert!(words.starts_with(says), "{words}");
        let started = harness.os.starts();
        assert_eq!(started.len(), 1);
        assert_eq!(started[0].dir, harness.root);
        assert!(
            words.contains(&format!(
                "Full output for job {job} is in {}.",
                started[0].output.display()
            )),
            "{words}"
        );
    }
}

#[test]
fn a_pass_answers_for_the_unchanged_files_and_for_no_others() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![exited(0)]);
    let mut session = session(&harness);
    session.writes(NOTES, "one\n");
    let (first, reuse) = passed(&session.runs());
    assert_eq!(reuse, Reuse::WhileFilesStay);
    let again = session.runs();
    assert_eq!(reused(&again), first);
    assert!(
        again
            .in_words()
            .contains(&format!(", as job {first}. Its full output is in ")),
        "{}",
        again.in_words()
    );
    assert_eq!(session.started(), 1);

    session.writes(support::GREETING, "edited and not committed\n");
    let (edited, _) = passed(&session.runs());
    session.writes("untracked.txt", "new\n");
    let (untracked, _) = passed(&session.runs());
    assert!(first != edited && edited != untracked);
    assert_eq!(session.started(), 3);

    std::fs::remove_file(harness.root.join("untracked.txt")).unwrap();
    assert_eq!(reused(&session.runs()), edited);
    git(&harness.root, &["add", "-A"]);
    git(&harness.root, &["commit", "-q", "-m", "the same files"]);
    assert_eq!(reused(&session.runs()), edited);
    assert_eq!(session.started(), 3);
}

#[test]
fn reading_the_files_leaves_the_owners_index_as_it_was() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![exited(0)]);
    let mut session = session(&harness);
    session.writes("staged.txt", "staged\n");
    git(&harness.root, &["add", "staged.txt"]);
    session.writes("untracked.txt", "new\n");
    let before = git(&harness.root, &["status", "--porcelain"]);
    passed(&session.runs());
    assert_eq!(git(&harness.root, &["status", "--porcelain"]), before);
}

#[test]
fn a_pass_whose_files_changed_while_it_ran_is_not_reused() {
    let harness = Harness::new();
    harness.check_does(GATE, |spec| {
        let notes = spec.dir.join(NOTES);
        if !notes.exists() {
            std::fs::write(notes, "written while the check ran\n").unwrap();
        }
        vec![exited(0)]
    });
    let mut session = session(&harness);
    let run = session.runs();
    let (first, reuse) = passed(&run);
    assert_eq!(reuse, Reuse::FilesChanged);
    assert!(
        run.in_words().contains("This pass is not reused"),
        "{}",
        run.in_words()
    );
    let (second, reuse) = passed(&session.runs());
    assert_ne!(first, second);
    assert_eq!(reuse, Reuse::WhileFilesStay);

    std::fs::remove_file(harness.root.join(NOTES)).unwrap();
    let (third, _) = passed(&session.runs());
    assert!(
        third != second,
        "the files the changed run started on have no pass either"
    );
}

#[test]
fn restart_runs_a_passed_check_again_and_a_failure_then_ends_the_earlier_pass() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![exited(0)]);
    let mut session = session(&harness);
    let (first, _) = passed(&session.runs());
    let (second, _) = passed(&session.restarts());
    assert_ne!(first, second);
    assert_eq!(reused(&session.runs()), second);
    harness.check_ends(GATE, vec![exited(1)]);
    assert_eq!(session.restarts().verdict(), "fail");
    assert_eq!(session.runs().verdict(), "fail");
    assert_eq!(session.started(), 4);
}

#[test]
fn a_run_still_going_is_kept_waited_for_and_its_end_is_told_once() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING, RUNNING, RUNNING, exited(0)]);
    let mut session = session(&harness);
    let run = session.looks();
    assert_eq!(run.verdict(), "running");
    let job = run.job().unwrap();
    assert_eq!(passed(&session.runs()), (job, Reuse::WhileFilesStay));
    assert_eq!(reused(&session.runs()), job);
    assert_eq!(session.started(), 1);
}

#[test]
fn the_end_of_a_run_the_job_tool_already_told_still_reaches_run_check() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING, RUNNING, exited(0)]);
    let mut session = session(&harness);
    let job = session.looks().job().unwrap();
    session.with_runner(|scope, runner, _, unanswered| {
        scope
            .job(runner, job, SignedDuration::from_mins(5), unanswered)
            .unwrap()
    });
    assert_eq!(passed(&session.runs()).0, job);
    assert_eq!(session.started(), 1);
}

#[test]
fn restart_stops_the_run_in_flight() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING]);
    harness.os.on_stop(|_| Some(Observed::Absent));
    let mut session = session(&harness);
    let first = session.looks().job().unwrap();
    harness.check_ends(GATE, vec![exited(0)]);
    let (second, _) = passed(&session.restarts());
    assert_ne!(first, second);
    assert_eq!(session.started(), 2);
}

#[test]
fn restart_of_a_run_left_under_the_other_runner_is_refused_and_stops_and_starts_nothing() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING, RUNNING, RUNNING, exited(0)]);
    let mut session = session(&harness);
    let left = session.looks().job().unwrap();
    let restart = RunAsk {
        check: String::from(GATE),
        wait: SignedDuration::ZERO,
        restart: lane::Restart::Always,
    };
    let refused = session.refused_under_the_supervisor(|scope, runner, checks, unanswered| {
        scope.run_check(runner, &restart, checks, unanswered)
    });
    support::left_running_under_systemd(&harness, left, &refused);
    assert_eq!(passed(&session.runs()).0, left);
    assert_eq!(session.started(), 1);
}

#[test]
fn a_check_past_its_limit_is_stopped_and_failed() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING]);
    harness
        .os
        .on_stop(|_| Some(support::ended(os::How::Signaled { signal: 15 })));
    let mut session = session(&harness);
    session.scope.may_run[0].run.time_limit = SignedDuration::from_secs(30);
    let run = session.runs();
    assert_eq!(run.verdict(), "fail");
    assert!(
        run.in_words().contains("failed: ran past its limit of 30s"),
        "{}",
        run.in_words()
    );
}

#[test]
fn a_check_the_machine_slept_through_is_past_no_limit_for_a_server_that_finds_it() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING]);
    let left = session(&harness).looks().job().unwrap();
    let name = harness.os.starts().last().unwrap().name.clone();
    let slept = SignedDuration::from_hours(8);
    harness.clock.suspend(slept);
    harness.os.set_asleep(&name, slept.unsigned_abs());
    let mut found = session(&harness);
    let stopped =
        found.with_runner(|_, runner, _, _| lane::OwnerScope::stop_overrun(runner).unwrap());
    assert_eq!(stopped, []);
    assert_eq!(found.looks().verdict(), "running");
    assert_eq!(harness.os.stops(), []);

    harness.os.set_asleep(&name, std::time::Duration::ZERO);
    let stopped =
        found.with_runner(|_, runner, _, _| lane::OwnerScope::stop_overrun(runner).unwrap());
    assert_eq!(stopped, [left]);
}

#[test]
fn a_replaced_server_joins_the_run_left_going_and_its_pass_counts() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING, RUNNING, RUNNING, exited(0)]);
    let left = session(&harness).looks().job().unwrap();
    let mut replaced = session(&harness);
    assert_eq!(passed(&replaced.runs()), (left, Reuse::WhileFilesStay));
    assert_eq!(reused(&session(&harness).runs()), left);
    assert_eq!(replaced.started(), 1);
}

#[test]
fn a_run_no_kept_row_tells_the_files_of_is_never_reused() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING, RUNNING, RUNNING, exited(0)]);
    let left = session(&harness).looks().job().unwrap();
    harness
        .sql()
        .execute("DELETE FROM owner_check_run", [])
        .unwrap();
    let mut replaced = session(&harness);
    assert_eq!(passed(&replaced.runs()), (left, Reuse::FilesUnknown));
    harness.check_ends(GATE, vec![exited(0)]);
    assert_ne!(passed(&replaced.runs()).0, left);
}

#[test]
fn a_second_server_in_another_work_tree_with_the_same_files_answers_with_the_first_ones_pass() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![exited(0)]);
    let (first, _) = passed(&session(&harness).runs());
    let elsewhere = another_work_tree(&harness, "elsewhere", "HEAD");
    let mut second = session_in(&harness, &elsewhere, "claude-session-2");
    let answer = second.runs();
    assert_eq!(reused(&answer), first);
    let words = answer.in_words();
    assert!(words.contains("in a session with no unit"), "{words}");
    assert_eq!(second.started(), 1);
    second.writes(NOTES, "not the same files\n");
    assert_ne!(passed(&second.runs()).0, first);
}

#[test]
fn a_pass_followed_by_a_failure_on_the_same_files_answers_no_session_until_a_newer_pass() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![exited(0)]);
    let mut first = session(&harness);
    passed(&first.runs());
    harness.clock.advance(SignedDuration::from_secs(1));
    harness.check_ends(GATE, vec![exited(1)]);
    assert_eq!(first.restarts().verdict(), "fail");
    harness.clock.advance(SignedDuration::from_secs(1));
    harness.check_ends(GATE, vec![exited(0)]);
    let mut second = session_in(&harness, &harness.root, "claude-session-2");
    let (newer, _) = passed(&second.runs());
    assert_eq!(second.started(), 3);
    assert_eq!(reused(&first.runs()), newer);
    let kept: Vec<(String, String, bool)> = harness
        .sql()
        .prepare("SELECT session, verdict, started_on = ended_on FROM owner_check_run ORDER BY job")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let kept: Vec<_> = kept
        .iter()
        .map(|(session, verdict, same)| (session.as_str(), verdict.as_str(), *same))
        .collect();
    assert_eq!(
        kept,
        [
            ("claude-session-1", "pass", true),
            ("claude-session-1", "fail", true),
            ("claude-session-2", "pass", true),
        ]
    );
}

#[test]
fn a_failure_no_server_saw_end_still_ends_an_earlier_pass() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![exited(0)]);
    let mut first = session(&harness);
    passed(&first.runs());
    harness.clock.advance(SignedDuration::from_secs(1));
    harness.check_ends(GATE, vec![RUNNING, exited(1)]);
    let left = first.asks(SignedDuration::ZERO, true).job().unwrap();
    let mut store = harness.store();
    let seen = jobs::Jobs::new(&mut store, &*harness.os)
        .observe(left, harness.clock.now())
        .unwrap();
    assert!(machines::Machine::is_final(seen.state), "{seen:?}");
    harness.check_ends(GATE, vec![exited(0)]);
    let mut second = session_in(&harness, &harness.root, "claude-session-2");
    passed(&second.runs());
    assert_eq!(second.started(), 3);
}

const SUITE: &str = "suite";

fn suite() -> RunCheck {
    run_check(SUITE, SUITE)
}

fn gate_after(
    in_the_session: Vec<RunCheck>,
    owners: impl FnOnce(&Harness, &Path),
) -> (usize, Vec<CheckRun>) {
    let harness = Harness::new();
    harness.check_ends(SUITE, vec![exited(0)]);
    harness.plan(SessionPlan {
        runs_checks: in_the_session.iter().map(|it| it.name.clone()).collect(),
        ..SessionPlan::writes(NOTES, "one\n")
    });
    let claim = harness.claim("write the notes");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let ask = lane::Ask {
        may_run: in_the_session,
        ..support::ask("write the notes")
    };
    let Said::Done { candidate, .. } = cx.session(&workspace, &ask).unwrap() else {
        panic!("the session did not finish");
    };
    let checkout = another_work_tree(&harness, "owners", candidate.commit());
    harness.clock.advance(SignedDuration::from_secs(1));
    owners(&harness, &checkout);
    harness.clock.advance(SignedDuration::from_secs(1));
    harness.check_ends(SUITE, vec![exited(0)]);
    let before = starts_of(&harness, SUITE).len();
    let verdict = cx
        .check(&workspace, &candidate, &[Check::Run(suite())])
        .unwrap();
    assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
    let answers = harness.check_answers.lock().unwrap().clone();
    (starts_of(&harness, SUITE).len() - before, answers)
}

fn owner_runs(harness: &Harness, checkout: &Path, check: RunCheck, code: i32) {
    harness.clock.advance(SignedDuration::from_secs(1));
    harness.check_ends(SUITE, vec![exited(code)]);
    let run = OwnerSession::new(harness, checkout, "claude-session-1", check).restarts();
    assert_eq!(run.verdict(), if code == 0 { "pass" } else { "fail" });
}

#[test]
fn a_units_gate_takes_an_owners_pass_on_the_files_it_judges_under_limits_no_looser_than_its_own() {
    let limits = |time_limit, memory_max| RunCheck {
        time_limit,
        memory_max,
        ..suite()
    };
    let gates = suite().time_limit;
    let second = SignedDuration::from_secs(1);
    for (check, runs) in [
        (limits(gates, None), 0),
        (limits(gates - second, Some(1 << 20)), 0),
        (limits(gates + second, None), 1),
    ] {
        let shown = format!("{check:?}");
        let (ran, _) = gate_after(Vec::new(), |harness, checkout| {
            owner_runs(harness, checkout, check, 0);
        });
        assert_eq!(ran, runs, "{shown}");
    }
}

#[test]
fn a_units_gate_takes_no_owners_pass_whose_files_changed_while_it_ran() {
    let (ran, _) = gate_after(Vec::new(), |harness, checkout| {
        harness.check_does(SUITE, |spec| {
            std::fs::write(spec.dir.join("made.txt"), "by the check\n").unwrap();
            vec![exited(0)]
        });
        let run = OwnerSession::new(harness, checkout, "claude-session-1", suite()).runs();
        assert_eq!(passed(&run).1, Reuse::FilesChanged);
    });
    assert_eq!(ran, 1);
}

#[test]
fn a_units_gate_takes_no_pass_an_owners_run_on_the_same_files_failed_after() {
    let (ran, _) = gate_after(Vec::new(), |harness, checkout| {
        owner_runs(harness, checkout, suite(), 0);
        owner_runs(harness, checkout, suite(), 1);
    });
    assert_eq!(ran, 1, "the owner's own pass");
    let (ran, answers) = gate_after(vec![suite()], |harness, checkout| {
        owner_runs(harness, checkout, suite(), 1);
    });
    assert_eq!(answers[0].verdict(), "pass");
    assert_eq!(ran, 1, "the pass of the unit's session");
}

fn gate_and_owner(work: impl FnOnce(&Harness, &mut dyn FnMut() -> Verdict, &Path)) {
    let harness = Harness::new();
    harness.check_ends(SUITE, vec![exited(0)]);
    harness.plan(SessionPlan::writes(NOTES, "one\n"));
    let claim = harness.claim("write the notes");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx
        .session(&workspace, &support::ask("write the notes"))
        .unwrap()
    else {
        panic!("the session did not finish");
    };
    let checkout = another_work_tree(&harness, "owners", candidate.commit());
    let gate = [Check::Run(suite())];
    let mut judge = || cx.check(&workspace, &candidate, &gate).unwrap();
    work(&harness, &mut judge, &checkout);
}

fn exited_at(code: i32, at: Timestamp) -> Observed {
    Observed::Ended(End {
        how: How::Exited { code },
        ended_at: Some(at),
        memory_peak: None,
        cpu_ns: None,
        timed_out: false,
        asleep: None,
    })
}

#[test]
fn a_gate_that_passed_a_commit_judges_it_again_once_an_owners_run_failed_on_its_files() {
    gate_and_owner(|harness, judge, checkout| {
        for _ in 0..2 {
            let verdict = judge();
            assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
        }
        assert_eq!(starts_of(harness, SUITE).len(), 1);
        owner_runs(harness, checkout, suite(), 1);
        assert_eq!(starts_of(harness, SUITE).len(), 2);
        let verdict = judge();
        assert!(matches!(verdict, Verdict::Fail(_)), "{verdict:?}");
        assert_eq!(starts_of(harness, SUITE).len(), 3);
    });
}

#[test]
fn a_gate_step_that_took_a_pass_before_a_failure_was_seen_is_no_newer_than_the_pass_it_took() {
    let second = SignedDuration::from_secs(1);
    gate_and_owner(|harness, judge, checkout| {
        assert!(matches!(judge(), Verdict::Pass(_)));
        harness.clock.advance(second);
        let failed_at = harness.clock.now() + second;
        harness.check_ends(SUITE, vec![RUNNING, exited_at(1, failed_at)]);
        let mut owner = OwnerSession::new(harness, checkout, "claude-session-1", suite());
        assert_eq!(owner.asks(SignedDuration::ZERO, true).verdict(), "running");
        harness.clock.advance(second * 2);
        assert!(matches!(judge(), Verdict::Pass(_)));
        assert_eq!(
            starts_of(harness, SUITE).len(),
            2,
            "nobody has seen the failure yet, so the gate takes its earlier pass"
        );
        assert_eq!(owner.runs().verdict(), "fail");
        harness.clock.advance(second);
        let verdict = judge();
        assert!(matches!(verdict, Verdict::Fail(_)), "{verdict:?}");
        assert_eq!(starts_of(harness, SUITE).len(), 3);
    });
}

#[test]
fn a_gate_step_recorded_after_a_failure_does_not_count_when_its_own_run_passed_before_it() {
    let second = SignedDuration::from_secs(1);
    gate_and_owner(|harness, judge, checkout| {
        let passed_at = harness.clock.now() + second;
        harness.check_ends(SUITE, vec![RUNNING, exited_at(1, passed_at + second)]);
        let mut owner = OwnerSession::new(harness, checkout, "claude-session-1", suite());
        assert_eq!(owner.asks(SignedDuration::ZERO, true).verdict(), "running");
        harness.clock.advance(second * 3);
        harness.check_ends(SUITE, vec![exited_at(0, passed_at)]);
        assert!(matches!(judge(), Verdict::Pass(_)));
        assert_eq!(owner.runs().verdict(), "fail");
        assert_eq!(starts_of(harness, SUITE).len(), 2);
        harness.check_ends(SUITE, vec![exited(0)]);
        for _ in 0..2 {
            assert!(matches!(judge(), Verdict::Pass(_)));
            assert_eq!(
                starts_of(harness, SUITE).len(),
                3,
                "the check runs again once, and that newer pass is then taken"
            );
        }
    });
}

#[test]
fn a_units_session_is_answered_with_an_owners_pass_on_its_files() {
    let harness = Harness::new();
    harness.check_ends(SUITE, vec![exited(0)]);
    let checkout = another_work_tree(&harness, "owners", "HEAD");
    std::fs::write(checkout.join(NOTES), "one\n").unwrap();
    owner_runs(&harness, &checkout, suite(), 0);
    harness.plan(SessionPlan {
        runs_checks: vec![String::from(SUITE)],
        ..SessionPlan::writes(NOTES, "one\n")
    });
    let claim = harness.claim("write the notes");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let ask = lane::Ask {
        may_run: vec![suite()],
        ..support::ask("write the notes")
    };
    cx.session(&workspace, &ask).unwrap();
    let answers = harness.check_answers.lock().unwrap();
    assert_eq!(answers[0].verdict(), "already_passed", "{answers:?}");
    let words = answers[0].in_words();
    assert!(words.contains("in a session with no unit"), "{words}");
    assert_eq!(starts_of(&harness, SUITE).len(), 1);
}

#[test]
fn a_job_of_the_same_command_is_never_taken_for_the_checks_run() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING]);
    let mut session = session(&harness);
    let job = session
        .with_runner(|scope, runner, _, _| {
            scope
                .start_job(
                    runner,
                    "gate as a job",
                    SignedDuration::ZERO,
                    &mut lane::Unanswered::new(),
                )
                .unwrap()
        })
        .job()
        .unwrap();
    assert_ne!(session.looks().job(), Some(job));
}

#[test]
fn a_checkout_git_cannot_read_still_gets_a_verdict_and_never_a_reused_pass() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![exited(0)]);
    let mut session = session(&harness);
    let bare = harness.dir.path().join("not-a-repository");
    std::fs::create_dir(&bare).unwrap();
    session.scope.checkout = bare;
    for _ in 0..2 {
        assert_eq!(passed(&session.runs()).1, Reuse::FilesUnknown);
    }
    assert_eq!(session.started(), 2);
}

#[test]
fn a_name_that_is_no_check_is_refused_with_the_names_that_are() {
    let harness = Harness::new();
    let mut session = session(&harness);
    let ask = RunAsk {
        check: String::from("lint"),
        wait: SignedDuration::ZERO,
        restart: lane::Restart::WhenFilesChanged,
    };
    let refused = session.with_runner(|scope, runner, checks, unanswered| {
        scope
            .run_check(runner, &ask, checks, unanswered)
            .unwrap_err()
    });
    assert!(refused.to_string().ends_with("is one of: gate"));
}

#[test]
fn a_needed_check_has_the_verdict_run_check_would_answer_from() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![exited(0)]);
    let mut session = session(&harness);
    session.writes(NOTES, "one\n");
    assert_eq!(session.needs(), OnTheseFiles::NeverRan);
    let (job, _) = passed(&session.runs());
    let said = session.needs();
    assert!(
        matches!(&said, OnTheseFiles::Passed(run) if run.job == job),
        "{said:?}"
    );
    assert_eq!(reused(&session.runs()), job);

    session.writes(NOTES, "two\n");
    assert_eq!(session.needs(), OnTheseFiles::NeverRan);
    session.writes(NOTES, "one\n");
    harness.check_ends(GATE, vec![exited(1)]);
    let failed = session.restarts();
    let said = session.needs();
    assert!(
        matches!(&said, OnTheseFiles::Failed(run) if Some(run.job) == failed.job()),
        "{said:?}"
    );
    harness.check_ends(GATE, vec![exited(127)]);
    assert_eq!(session.restarts().verdict(), "no_verdict");
    assert!(
        matches!(session.needs(), OnTheseFiles::Failed(_)),
        "a run with no verdict brings no earlier pass back"
    );
}

#[test]
fn a_pass_set_aside_by_a_restart_stays_aside_until_a_new_verdict() {
    let harness = Harness::new();
    harness
        .os
        .set_available(os::Memory::Known { bytes: 100 << 30 });
    harness.check_ends(GATE, vec![exited(0)]);
    let mut session = session(&harness);
    session.scope.may_run[0].run.memory_needed = Some(1 << 30);
    session.writes(NOTES, "one\n");
    let (first, _) = passed(&session.runs());

    harness.os.set_available(os::Memory::Known { bytes: 0 });
    let no_room = session.asks(SignedDuration::ZERO, true);
    assert_eq!(no_room.verdict(), "waiting_for_room");
    let said = session.needs();
    assert!(
        matches!(&said, OnTheseFiles::PassSetAside(run) if run.job == first),
        "{said:?}"
    );
    assert_eq!(
        session.looks().verdict(),
        "waiting_for_room",
        "asked again, as the answer says, it tries again"
    );
    assert_eq!(session.started(), 1);

    harness
        .os
        .set_available(os::Memory::Known { bytes: 100 << 30 });
    let (second, _) = passed(&session.runs());
    assert_ne!(first, second);
    assert!(matches!(session.needs(), OnTheseFiles::Passed(run) if run.job == second));
    assert_eq!(reused(&session.runs()), second);

    harness.check_ends(GATE, vec![exited(127)]);
    assert_eq!(session.restarts().verdict(), "no_verdict");
    let said = session.needs();
    assert!(
        matches!(&said, OnTheseFiles::PassSetAside(run) if run.job == second),
        "{said:?}"
    );
    assert_eq!(session.runs().verdict(), "no_verdict");
    assert_eq!(session.started(), 4);
    harness.check_ends(GATE, vec![exited(1)]);
    let failed = session.runs().job();
    assert!(matches!(session.needs(), OnTheseFiles::Failed(run) if Some(run.job) == failed));
}

#[test]
fn a_pass_one_session_set_aside_still_answers_every_other_session() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![exited(0)]);
    let mut first = session(&harness);
    first.writes(NOTES, "one\n");
    let (job, _) = passed(&first.runs());
    harness.check_ends(GATE, vec![exited(127)]);
    assert_eq!(first.restarts().verdict(), "no_verdict");
    assert!(matches!(first.needs(), OnTheseFiles::PassSetAside(run) if run.job == job));

    let mut second = session_in(&harness, &harness.root, "claude-session-2");
    assert!(matches!(
        second.needs(),
        OnTheseFiles::Passed(run) if run.job == job && run.unit.is_none()
    ));
    assert_eq!(reused(&second.runs()), job);
}

#[test]
fn a_run_left_going_by_a_replaced_server_is_named_by_needed_checks_and_joined_by_run_check() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING]);
    let mut left = session(&harness);
    left.writes(NOTES, "one\n");
    let job = left.looks().job().unwrap();
    let mut replaced = session(&harness);
    let on = |started_on| OnTheseFiles::NotHeardYet { job, started_on };
    assert_eq!(replaced.needs(), on(FilesOfRun::AsTheyStand));
    let joined = replaced.looks();
    assert_eq!((joined.verdict(), joined.job()), ("running", Some(job)));
    assert_eq!(replaced.needs(), on(FilesOfRun::AsTheyStand));
    replaced.writes(NOTES, "two\n");
    assert_eq!(replaced.needs(), on(FilesOfRun::ChangedSince));
    harness
        .sql()
        .execute("DELETE FROM owner_check_run", [])
        .unwrap();
    assert_eq!(replaced.needs(), on(FilesOfRun::Unknown));
    assert_eq!(replaced.started(), 1);
}

#[test]
fn a_run_not_heard_of_yet_is_named_with_its_job() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING, RUNNING, RUNNING, exited(0)]);
    let mut session = session(&harness);
    session.writes(NOTES, "one\n");
    let job = session.looks().job().unwrap();
    let on = |started_on| OnTheseFiles::NotHeardYet { job, started_on };
    assert_eq!(session.needs(), on(FilesOfRun::AsTheyStand));
    session.writes(NOTES, "two\n");
    assert_eq!(session.needs(), on(FilesOfRun::ChangedSince));
    session.writes(NOTES, "one\n");
    assert_eq!(passed(&session.runs()).0, job);
    assert!(matches!(session.needs(), OnTheseFiles::Passed(_)));
}

#[test]
fn a_units_verdict_on_these_files_answers_a_session_that_ran_nothing() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![exited(0)]);
    let mut ran = session(&harness);
    ran.writes(NOTES, "other files\n");
    let (job, _) = passed(&ran.runs());
    let mut session = session(&harness);
    session.writes(NOTES, "one\n");
    assert_eq!(session.needs(), OnTheseFiles::NeverRan);

    git(&harness.root, &["add", "-A"]);
    let files = git(&harness.root, &["write-tree"]);
    let claim = harness.claim("a unit with the same files");
    let judged = |seq: i64, verdict: &str| {
        unit_judged(
            &harness,
            &claim,
            seq,
            &[GATE],
            &serde_json::json!({"tree": files, "verdict": verdict, "job": job}),
        );
    };
    judged(0, "pass");
    assert!(matches!(
        session.needs(),
        OnTheseFiles::Passed(run) if run.job == job && run.unit == Some(claim.unit.id)
    ));
    let answer = session.runs();
    assert_eq!(reused(&answer), job);
    assert!(
        answer
            .in_words()
            .contains(&format!("for unit {}", claim.unit.id)),
        "{}",
        answer.in_words()
    );
    assert_eq!(session.started(), 1);

    harness.check_ends(GATE, vec![exited(127)]);
    assert_eq!(session.restarts().verdict(), "no_verdict");
    assert!(matches!(session.needs(), OnTheseFiles::PassSetAside(run) if run.job == job));
    assert_eq!(
        session.runs().verdict(),
        "no_verdict",
        "a unit's pass that was set aside is not brought back"
    );
    harness.check_ends(GATE, vec![exited(0)]);

    judged(1, "fail");
    assert!(matches!(session.needs(), OnTheseFiles::Failed(_)));
    assert_ne!(passed(&session.runs()).0, job);
}

#[test]
fn a_passing_check_with_a_long_output_answers_in_under_1000_bytes_and_names_the_file() {
    let harness = Harness::new();
    let printed: String = (0..6_000)
        .map(|test| format!("test holds_{test} ... ok\n"))
        .collect();
    harness.check_does(GATE, move |spec| {
        std::fs::write(&spec.output, &printed).unwrap();
        vec![exited(0)]
    });
    let run = session(&harness).runs();
    let words = run.in_words();
    assert!(words.len() < 1000, "{}: {words}", words.len());
    let output = &harness.os.starts()[0].output;
    assert!(words.contains(output.to_str().unwrap()), "{words}");
    let OwnerCheckRun::Ended(finished) = run else {
        panic!("{run:?}");
    };
    assert_eq!(finished.output_tail.len(), 4000);
}

const FAILS_AND_GOES_ON: &str = "running 2 tests
test holds ... ok
test tests::adds_up ... FAILED

failures:

---- tests::adds_up stdout ----

thread 'tests::adds_up' (42) panicked at src/lib.rs:7:9:
one and one made three


failures:
    tests::adds_up

test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out
";

fn owner_told_of(output: String, code: i32) -> String {
    let harness = Harness::new();
    harness.check_does(GATE, move |spec| {
        std::fs::write(&spec.output, &output).unwrap();
        vec![exited(code)]
    });
    session(&harness).runs().in_words()
}

#[test]
fn a_failed_check_is_answered_with_the_failure_however_much_was_printed_after_it() {
    let output = format!("{FAILS_AND_GOES_ON}{}", support::and_more(0..6_000));
    let words = owner_told_of(output.clone(), 1);
    assert!(
        words.starts_with("the check gate failed: exit 1."),
        "{words}"
    );
    let (_, answer) = words.split_once('\n').unwrap();
    assert!(
        answer.starts_with("The output shows 1 failure (the test results in it count 2 run):\n- tests::adds_up at src/lib.rs:7\n    one and one made three\n"),
        "{words}"
    );
    assert!(answer.ends_with("and more\n"), "{words}");
    assert!(answer.len() <= 4000, "{}", answer.len());
    let passed = owner_told_of(output.clone(), 0);
    assert!(passed.starts_with("the check gate passed."), "{passed}");
    assert!(
        passed.contains("Its output shows 1 failure (the test results in it count 2 run), though it ended with code 0."),
        "{passed}"
    );
    assert!(
        passed.ends_with(&format!(
            "\nThe output ends:\n{}",
            support::and_more(5_995..6_000)
        )),
        "{passed}"
    );
    assert!(!passed.contains("tests::adds_up"), "{passed}");
}

#[test]
fn a_passed_check_says_that_its_output_shows_a_failure_no_test_is_named_for() {
    let more: String = (0..200)
        .map(|s| format!("test result: ok. 1 passed; 0 failed; 0 ignored; finished in {s}s\n"))
        .collect();
    let counted = format!("test result: FAILED. 3 passed; 1 failed; 0 ignored\n{more}");
    let words = owner_told_of(counted, 0);
    assert!(
        words.contains("Its output shows 1 failure (the test results in it count 204 run), though it ended with code 0."),
        "{words}"
    );
    assert!(!words.contains("FAILED"), "{words}");
    let more = support::and_more(0..600);
    for (printed, said) in FAILURES_BEHIND_CODE_0 {
        let words = owner_told_of(format!("{printed}{more}"), 0);
        assert!(words.starts_with("the check gate passed."), "{words}");
        assert!(words.contains(&format!(" {said} ")), "{words}");
    }
    let words = owner_told_of(format!("{}{more}", PANICS_OF_A_PASSING_TEST), 0);
    assert!(!words.contains("shows"), "{words}");
}

#[test]
fn a_failed_check_in_no_known_format_is_answered_with_the_end_of_its_output_alone() {
    let output = format!("error: made up\n{}", support::and_more(0..6_000));
    let words = owner_told_of(output.clone(), 1);
    let (_, answer) = words.split_once('\n').unwrap();
    assert_eq!(answer, &output[output.len() - 4000..]);
}

struct CalledOffAsItSleeps<'a> {
    clock: &'a dyn Clock,
    slept: std::cell::Cell<bool>,
}

impl Clock for CalledOffAsItSleeps<'_> {
    fn now(&self) -> Timestamp {
        self.clock.now()
    }

    fn awake(&self) -> SignedDuration {
        self.clock.awake()
    }

    fn sleep(&self, duration: SignedDuration) {
        assert!(
            !self.slept.replace(true),
            "it waits on after it was called off"
        );
        self.clock.sleep(duration);
    }

    fn is_called_off(&self) -> bool {
        self.slept.get()
    }
}

#[test]
fn a_check_called_off_answers_at_once_whether_it_waits_for_room_or_runs() {
    for (available, verdict, begun) in [(0, "waiting_for_room", 0), (100 << 30, "running", 1)] {
        let harness = Harness::new();
        harness
            .os
            .set_available(os::Memory::Known { bytes: available });
        harness.check_ends(GATE, vec![RUNNING]);
        let mut session = session(&harness);
        session.scope.may_run[0].run.memory_needed = Some(1 << 30);
        let clock = CalledOffAsItSleeps {
            clock: &*harness.clock,
            slept: std::cell::Cell::new(false),
        };
        let ask = RunAsk {
            check: String::from(GATE),
            wait: SignedDuration::from_hours(8),
            restart: lane::Restart::WhenFilesChanged,
        };
        let told = std::cell::Cell::new(0);
        let run = session.with_runner(|scope, runner, checks, unanswered| {
            let mut runner = lane::CheckRunner {
                clock: &clock,
                store: &mut *runner.store,
                ..*runner
            };
            scope
                .run_check_telling(&mut runner, &ask, checks, unanswered, &|_| {
                    told.set(told.get() + 1);
                })
                .unwrap()
                .run
        });
        assert_eq!(run.verdict(), verdict);
        assert_eq!(
            told.get(),
            begun,
            "{verdict}: told once when the job starts"
        );
        assert_eq!(session.started(), begun, "{verdict}");
    }
}

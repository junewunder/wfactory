#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::channel;

use jiff::SignedDuration;
use jobs::JobId;
use lane::{
    AllNeededAsk, Became, FinishedCheck, NeededWait, OwnerCheckRun, Repo, Restart, Reuse, SharedRun,
};
use os::{Memory, Observed};
use support::owner_session::{GATE, NOTES, OwnerSession, RUNNING, passed};
use support::{Harness, exited, git, run_check};

const FIRST: &str = "claude-session-1";
const SECOND: &str = "claude-session-2";
const THIRD: &str = "claude-session-3";

fn session<'a>(harness: &'a Harness, holder: &str) -> OwnerSession<'a> {
    session_in(harness, &harness.root, holder)
}

fn session_in<'a>(harness: &'a Harness, checkout: &Path, holder: &str) -> OwnerSession<'a> {
    OwnerSession::new(harness, checkout, holder, run_check(GATE, GATE))
}

fn that_runs() -> Harness {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING]);
    harness.os.on_stop(|_| Some(Observed::Absent));
    harness
}

fn a_run_ends(harness: &Harness, nth: usize, code: i32) {
    let name = harness.os.starts()[nth].name.clone();
    harness.os.set(&name, exited(code));
}

fn another_work_tree(harness: &Harness) -> PathBuf {
    let tree = harness.dir.path().join("elsewhere");
    let path = tree.to_str().unwrap();
    git(
        &harness.root,
        &["worktree", "add", "-q", "--detach", path, "HEAD"],
    );
    tree
}

fn ends(session: &mut OwnerSession<'_>) -> Vec<JobId> {
    session.with_runner(|scope, runner, _, _| scope.stop_started(runner).unwrap())
}

fn job_of(run: &OwnerCheckRun) -> JobId {
    assert_eq!(run.verdict(), "running", "{run:?}");
    run.job().unwrap()
}

fn shared(run: &OwnerCheckRun) -> Option<&SharedRun> {
    match run {
        OwnerCheckRun::Running { shared, .. }
        | OwnerCheckRun::Ended(FinishedCheck { shared, .. }) => shared.as_deref(),
        other => panic!("{other:?}"),
    }
}

fn its_server_was_killed(harness: &Harness, holder: &str) {
    let sql = harness.sql();
    sql.execute_batch("DROP TRIGGER IF EXISTS check_wait_keeps_who_waits")
        .unwrap();
    let changed = sql
        .execute(
            "UPDATE check_wait SET process_started = process_started - 1 WHERE holder = ?1",
            [holder],
        )
        .unwrap();
    assert!(changed > 0);
}

#[test]
fn two_sessions_on_the_same_files_start_one_job_and_both_hear_its_verdict() {
    for (code, verdict) in [(0, "pass"), (1, "fail")] {
        let harness = that_runs();
        let (mut first, mut second) = (session(&harness, FIRST), session(&harness, SECOND));
        let began = first.looks();
        assert_eq!(shared(&began), None);
        let joined = second.looks();
        assert_eq!(job_of(&joined), job_of(&began));
        let whose = shared(&joined).unwrap();
        assert_eq!(whose.started_by, FIRST);
        let words = joined.in_words();
        let says = format!(
            "is still running: the session {FIRST} started it at {}, ",
            whose.since
        );
        assert!(words.contains(&says), "{words}");
        a_run_ends(&harness, 0, code);
        let heard = [first.looks(), second.looks()];
        for run in &heard {
            assert_eq!((run.verdict(), run.job()), (verdict, began.job()));
        }
        let words = heard[1].in_words();
        assert!(
            words.contains(&format!("This is the run the session {FIRST} started")),
            "{words}"
        );
        assert_eq!(first.started(), 1);
    }
}

#[test]
fn a_pass_another_session_heard_first_is_not_said_to_hold_for_files_edited_since() {
    for (first_hears, in_two_trees) in [(true, false), (false, false), (false, true)] {
        let harness = that_runs();
        let checkout = match in_two_trees {
            true => another_work_tree(&harness),
            false => harness.root.clone(),
        };
        let mut starter = session(&harness, FIRST);
        let mut joiner = session_in(&harness, &checkout, SECOND);
        let job = job_of(&starter.looks());
        assert_eq!(job_of(&joiner.looks()), job);
        a_run_ends(&harness, 0, 0);
        let (hears, asks_later) = match first_hears {
            true => (&mut starter, &mut joiner),
            false => (&mut joiner, &mut starter),
        };
        assert_eq!(passed(&hears.looks()), (job, Reuse::WhileFilesStay));
        asks_later.writes(NOTES, "edited after the pass was heard\n");
        assert_eq!(
            passed(&asks_later.looks()),
            (job, Reuse::FilesChanged),
            "the starter hears first: {first_hears}, in two work trees: {in_two_trees}"
        );
    }
}

#[test]
fn sessions_that_ask_at_the_same_moment_start_one_job() {
    let harness = that_runs();
    let jobs: Vec<JobId> = std::thread::scope(|threads| {
        let asked: Vec<_> = [FIRST, SECOND, THIRD]
            .map(|holder| {
                let harness = &harness;
                threads.spawn(move || job_of(&session(harness, holder).looks()))
            })
            .into_iter()
            .collect();
        asked.into_iter().map(|one| one.join().unwrap()).collect()
    });
    assert_eq!(harness.os.starts().len(), 1, "{jobs:?}");
}

#[test]
fn a_run_outlives_the_session_that_started_it_while_another_waits_and_stops_with_the_last() {
    let harness = that_runs();
    let (mut first, mut second) = (session(&harness, FIRST), session(&harness, SECOND));
    let job = job_of(&first.looks());
    job_of(&second.looks());
    assert_eq!(ends(&mut first), []);
    first.with_runner(|scope, runner, _, _| {
        let left = scope.stop_what_the_ended_server_still_started(runner);
        assert_eq!(left.unwrap(), []);
    });
    assert_eq!(harness.os.stops(), []);
    assert_eq!(job_of(&second.looks()), job);

    let mut third = session(&harness, THIRD);
    assert_eq!(job_of(&third.looks()), job);
    assert_eq!(ends(&mut third), []);
    a_run_ends(&harness, 0, 0);
    assert_eq!(passed(&second.looks()), (job, Reuse::WhileFilesStay));
    assert_eq!(second.started(), 1);

    let harness = that_runs();
    let (mut first, mut second) = (session(&harness, FIRST), session(&harness, SECOND));
    let job = job_of(&first.looks());
    job_of(&second.looks());
    assert_eq!(ends(&mut second), []);
    assert_eq!(ends(&mut first), [job]);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "reads from /proc whether the process of a session still runs"
)]
fn a_server_that_was_killed_counts_as_gone_and_one_that_replaces_it_as_waiting() {
    let harness = that_runs();
    let (mut first, mut second) = (session(&harness, FIRST), session(&harness, SECOND));
    let job = job_of(&first.looks());
    job_of(&second.looks());
    its_server_was_killed(&harness, FIRST);
    let mut replaced = session(&harness, FIRST);
    replaced.with_runner(|scope, runner, _, _| scope.goes_on_waiting(runner).unwrap());
    assert_eq!(ends(&mut second), []);
    assert_eq!(job_of(&replaced.looks()), job);

    let mut second = session(&harness, SECOND);
    assert_eq!(job_of(&second.looks()), job);
    its_server_was_killed(&harness, FIRST);
    assert_eq!(ends(&mut second), [job]);
}

#[test]
fn a_replaced_server_goes_on_with_the_run_its_session_joined() {
    let harness = that_runs();
    let (mut first, mut second) = (session(&harness, FIRST), session(&harness, SECOND));
    let job = job_of(&first.looks());
    job_of(&second.looks());
    assert_eq!(ends(&mut first), []);
    second.writes(NOTES, "changed since it joined\n");
    let mut replaced = session(&harness, SECOND);
    let resumed = replaced.with_runner(|scope, runner, _, _| {
        let now = runner.clock.now();
        scope
            .jobs_of_session(runner.store, runner.os, None, |_| false, now)
            .unwrap()
    });
    let running: Vec<_> = resumed.running.iter().map(|one| one.job).collect();
    assert_eq!(running, [job], "a session is told of the run it joined");
    let kept = replaced.answers(SignedDuration::ZERO, Restart::Never);
    assert_eq!(job_of(&kept.run), job);
    assert_eq!(replaced.started(), 1);
    assert_eq!(ends(&mut replaced), [job]);
}

#[test]
fn a_restart_starts_its_own_run_and_leaves_the_others_alone_whichever_session_asks() {
    for by_the_one_that_started_it in [true, false] {
        let harness = that_runs();
        let (mut first, mut second) = (session(&harness, FIRST), session(&harness, SECOND));
        let shared_job = job_of(&first.looks());
        job_of(&second.looks());
        let (restarts, stays) = match by_the_one_that_started_it {
            true => (&mut first, &mut second),
            false => (&mut second, &mut first),
        };
        let own = job_of(&restarts.asks(SignedDuration::ZERO, true));
        assert_ne!(own, shared_job);
        assert_eq!(harness.os.stops(), []);
        assert_eq!(job_of(&restarts.looks()), own);
        assert_eq!(job_of(&stays.looks()), shared_job);
        a_run_ends(&harness, 1, 1);
        assert_eq!(restarts.looks().verdict(), "fail");
        assert_eq!(ends(restarts), []);
        assert_eq!(ends(stays), [shared_job]);
    }
}

#[test]
fn a_check_started_again_after_an_edit_leaves_the_outdated_run_to_the_session_that_waits_for_it() {
    let harness = that_runs();
    let (mut first, mut second) = (session(&harness, FIRST), session(&harness, SECOND));
    first.writes(NOTES, "one\n");
    let outdated = job_of(&first.looks());
    assert_eq!(job_of(&second.looks()), outdated);
    first.writes(NOTES, "two\n");
    let repo = Repo::new(&harness.root);
    let ask = AllNeededAsk {
        wait: SignedDuration::ZERO,
        go_on: false,
    };
    let run = first.with_runner(|scope, runner, checks, unanswered| {
        scope
            .run_all_needed(runner, &repo, ask, checks, unanswered)
            .unwrap()
    });
    let Some(NeededWait::For(fresh)) = &run.waits else {
        panic!("{run:?}");
    };
    assert_ne!(job_of(fresh), outdated);
    assert_eq!(run.not_counted.len(), 1);
    assert!(run.not_counted[0].left_to_others);
    assert!(
        run.in_words()
            .contains("goes on for another session that waits for it"),
        "{}",
        run.in_words()
    );
    assert_eq!(harness.os.stops(), []);
    a_run_ends(&harness, 0, 0);
    assert_eq!(passed(&second.looks()), (outdated, Reuse::FilesChanged));
}

#[test]
fn a_call_after_an_edit_leaves_the_run_to_another_session_and_joins_it_again_once_undone() {
    let harness = that_runs();
    let elsewhere = another_work_tree(&harness);
    let mut first = session(&harness, FIRST);
    let mut second = session_in(&harness, &elsewhere, SECOND);
    let shared_job = job_of(&first.looks());
    assert_eq!(job_of(&second.looks()), shared_job);
    first.writes(NOTES, "edited\n");
    let answer = first.answers(SignedDuration::ZERO, Restart::WhenFilesChanged);
    let own = job_of(&answer.run);
    assert_ne!(own, shared_job);
    assert_eq!(
        answer.on_earlier_files.unwrap().became,
        Became::LeftToOthers
    );
    assert_eq!(harness.os.stops(), []);
    assert_eq!(job_of(&second.looks()), shared_job);

    std::fs::remove_file(harness.root.join(NOTES)).unwrap();
    let answer = first.answers(SignedDuration::ZERO, Restart::WhenFilesChanged);
    assert_eq!(job_of(&answer.run), shared_job);
    let outdated = answer.on_earlier_files.unwrap();
    assert_eq!((outdated.job, outdated.became), (own, Became::Stopped));
    assert_eq!(harness.os.starts().len(), 2);
}

#[test]
fn work_trees_share_a_run_only_while_their_files_are_the_same() {
    let harness = that_runs();
    let elsewhere = another_work_tree(&harness);
    let mut first = session(&harness, FIRST);
    let mut second = session_in(&harness, &elsewhere, SECOND);
    second.writes(NOTES, "one file differs\n");
    let here = job_of(&first.looks());
    let there = job_of(&second.looks());
    assert_ne!(here, there);

    let mut third = session_in(&harness, &elsewhere, THIRD);
    std::fs::remove_file(elsewhere.join(NOTES)).unwrap();
    let joined = third.looks();
    assert_eq!(job_of(&joined), here);
    assert_eq!(
        shared(&joined).unwrap().elsewhere.as_ref(),
        Some(&harness.root)
    );
    third.writes(NOTES, "changed while it waited\n");
    a_run_ends(&harness, 0, 0);
    assert_eq!(passed(&third.looks()), (here, Reuse::FilesChanged));
    assert_eq!(passed(&first.looks()), (here, Reuse::WhileFilesStay));
}

#[test]
fn a_run_with_stricter_limits_is_not_joined_and_a_joined_one_keeps_its_own_limit() {
    let harness = that_runs();
    let mut first = session(&harness, FIRST);
    let limit = SignedDuration::from_mins(10);
    first.scope.may_run[0].run.time_limit = limit;
    first.scope.may_run[0].run.memory_max = Some(2 << 30);
    let job = job_of(&first.looks());
    for (time_limit, memory_max, joins) in [
        (limit * 2, Some(1 << 30), false),
        (limit, Some(3 << 30), false),
        (limit, None, false),
        (limit / 10, Some(1 << 30), true),
    ] {
        let mut other = session(&harness, SECOND);
        other.scope.may_run[0].run.time_limit = time_limit;
        other.scope.may_run[0].run.memory_max = memory_max;
        let found = other.looks();
        assert_eq!(job_of(&found) == job, joins, "{time_limit} {memory_max:?}");
        if joins {
            let run = other.asks(limit / 2, false);
            assert_eq!(job_of(&run), job, "stopped only at its own limit");
        }
        ends(&mut other);
    }
}

#[test]
fn a_session_that_waits_for_room_joins_the_run_another_starts_meanwhile() {
    let harness = that_runs();
    let needs = 4 << 30;
    let holds = |bytes| Memory::Known { bytes };
    let with_a_need = |holder| {
        let mut session = session(&harness, holder);
        session.scope.may_run[0].run.memory_needed = Some(needs);
        session
    };
    let (asleep, is_asleep) = channel();
    let (go_on, may_go_on) = channel::<()>();
    let may_go_on = Mutex::new(may_go_on);
    harness.clock.on_sleep(move |_| {
        if asleep.send(()).is_ok() {
            let _ = may_go_on.lock().unwrap().recv();
        }
    });
    harness.os.set_available(holds(needs / 4));
    std::thread::scope(|threads| {
        let waits = threads.spawn(|| with_a_need(SECOND).asks(SignedDuration::from_mins(1), false));
        is_asleep.recv().unwrap();
        harness.os.set_available(holds(needs * 4));
        let job = job_of(&with_a_need(FIRST).looks());
        go_on.send(()).unwrap();
        is_asleep.recv().unwrap();
        a_run_ends(&harness, 0, 0);
        drop((is_asleep, go_on));
        assert_eq!(passed(&waits.join().unwrap()).0, job);
    });
    assert_eq!(harness.os.starts().len(), 1);
}

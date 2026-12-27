#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::{Arc, Mutex};

use jiff::SignedDuration;
use jobs::JobId;
use lane::{
    AllNeededAsk, Began, CheckFix, Clock, FollowedWith, JobNow, JobStart, OperatorCheck, Repo, Run,
};
use os::JobSpec;
use support::owner_session::{GATE, OwnerSession, RUNNING, passed};
use support::{Harness, exited, git, run_check};

const FORMAT: &str = "format";
const LONG: SignedDuration = SignedDuration::from_mins(5);

fn format_run() -> Run {
    Run::from(&run_check(FORMAT, FORMAT))
}

fn on(patterns: &[&str]) -> CheckFix {
    CheckFix::from(format_run())
        .on_changed_files(patterns.iter().copied())
        .unwrap()
}

fn gate() -> OperatorCheck {
    OperatorCheck::from(run_check(GATE, GATE))
}

fn on_a_branch() -> Harness {
    let harness = Harness::new();
    for name in ["old.rs", "gone.rs", "outside.rs"] {
        std::fs::write(harness.root.join(name), "bad").unwrap();
    }
    git(&harness.root, &["add", "-A"]);
    git(&harness.root, &["commit", "-q", "-m", "files"]);
    git(&harness.root, &["push", "-q", "origin", "main"]);
    git(&harness.root, &["checkout", "-q", "-b", "work"]);
    harness
}

fn session(harness: &Harness, check: OperatorCheck) -> OwnerSession<'_> {
    let mut session = OwnerSession::of(harness);
    session.scope = session.scope.with_checks([check]);
    session
}

fn mends_what_it_is_given(spec: &JobSpec) -> Vec<os::Observed> {
    for file in &spec.command[1..] {
        std::fs::write(spec.dir.join(file), "good").unwrap();
    }
    vec![exited(0)]
}

fn starts(session: &mut OwnerSession<'_>) -> Result<JobStart, String> {
    let repo = Repo::new(&session.harness.root);
    session.with_runner(|scope, runner, _, unanswered| {
        scope
            .start_fix(runner, &repo, FORMAT, LONG, unanswered)
            .map_err(|error| error.to_string())
    })
}

fn started(session: &mut OwnerSession<'_>) -> JobId {
    starts(session).unwrap().job().unwrap()
}

fn files_given(harness: &Harness) -> Vec<String> {
    let starts = harness.os.starts();
    let last = starts.last().unwrap();
    assert_eq!(last.command[0], FORMAT);
    last.command[1..].to_vec()
}

fn ended(session: &mut OwnerSession<'_>, job: JobId) -> String {
    let now = session.harness.clock.now();
    session.with_runner(|scope, runner, _, unanswered| {
        let ran = scope.job(runner, job, LONG, unanswered).unwrap();
        assert!(matches!(ran, JobNow::Ended { .. }), "{ran:?}");
        assert!(ran.in_words().contains("the job format (job "), "{ran:?}");
        scope
            .changed_by_fix(runner.store, runner.os, job, now)
            .unwrap()
            .unwrap()
            .in_words()
    })
}

#[test]
fn a_fix_is_given_the_files_of_the_change_that_it_takes_and_its_check_covers_and_no_others() {
    let harness = on_a_branch();
    harness.check_does(
        "format ./-leading dash.rs ./deep/new.rs ./old.rs ./with space.rs",
        mends_what_it_is_given,
    );
    let check = gate().covers(["*.rs", "deep/**"]).unwrap();
    let mut session = session(&harness, check.fixed_by(on(&["**/*.rs"])));
    session.writes("old.rs", "bad again");
    git(&harness.root, &["commit", "-q", "-a", "-m", "committed"]);
    std::fs::remove_file(harness.root.join("gone.rs")).unwrap();
    std::fs::create_dir_all(harness.root.join("deep")).unwrap();
    std::fs::create_dir_all(harness.root.join("elsewhere")).unwrap();
    std::os::unix::fs::symlink("outside.rs", harness.root.join("link.rs")).unwrap();
    for name in [
        "-leading dash.rs",
        "with space.rs",
        "deep/new.rs",
        "deep/page.md",
        "elsewhere/not_covered.rs",
    ] {
        session.writes(name, "bad");
    }
    let job = started(&mut session);
    let given = ["-leading dash.rs", "deep/new.rs", "old.rs", "with space.rs"];
    assert_eq!(files_given(&harness), given.map(|name| format!("./{name}")));
    let told = ended(&mut session, job);
    let listed: Vec<&str> = told
        .lines()
        .filter_map(|line| line.strip_prefix("- "))
        .collect();
    assert_eq!(listed, given, "{told}");
    let read = |name: &str| std::fs::read_to_string(harness.root.join(name)).unwrap();
    assert_eq!(read("outside.rs"), "bad");
}

#[test]
fn a_change_with_no_file_for_the_fix_starts_nothing_rather_than_the_bare_command() {
    let harness = on_a_branch();
    let mut session = session(&harness, gate().fixed_by(on(&["**/*.rs"])));
    session.writes("page.md", "bad");
    let refused = starts(&mut session).unwrap_err();
    assert!(
        refused.contains("the fix format was not started") && refused.contains("the check gate"),
        "{refused}"
    );
    assert_eq!(session.started(), 0);
}

#[test]
fn a_fix_that_takes_no_files_runs_as_declared() {
    let harness = on_a_branch();
    harness.check_does(FORMAT, |spec| {
        std::fs::write(spec.dir.join("outside.rs"), "good").unwrap();
        vec![exited(0)]
    });
    let mut session = session(&harness, gate().fixed_by(format_run()));
    let job = started(&mut session);
    assert!(files_given(&harness).is_empty());
    let told = ended(&mut session, job);
    assert!(told.contains("\n- outside.rs\n"), "{told}");
}

#[test]
fn a_failure_names_the_fix_and_starts_nothing_and_the_check_runs_again_after_it() {
    let harness = on_a_branch();
    harness.check_does("format ./old.rs", mends_what_it_is_given);
    harness.check_does(GATE, |spec| {
        let text = std::fs::read_to_string(spec.dir.join("old.rs")).unwrap();
        vec![exited(i32::from(text != "good"))]
    });
    let mut session = session(&harness, gate().fixed_by(on(&[])));
    session.writes("old.rs", "bad again");
    let names_it = |said: &str| said.contains("start_job with name format runs `format`");

    let failed = session.runs();
    assert_eq!(failed.verdict(), "fail");
    assert!(names_it(&failed.in_words()), "{}", failed.in_words());
    let repo = Repo::new(&harness.root);
    let all = AllNeededAsk {
        wait: LONG,
        go_on: false,
    };
    let mut needed = || {
        session.with_runner(|scope, runner, checks, unanswered| {
            scope
                .run_all_needed(runner, &repo, all, checks, unanswered)
                .unwrap()
        })
    };
    let still_failed = needed().in_words();
    assert!(names_it(&still_failed), "{still_failed}");
    assert_eq!(harness.os.starts().len(), 1);

    let job = started(&mut session);
    ended(&mut session, job);
    let again = session.runs();
    passed(&again);
    assert!(!names_it(&again.in_words()), "{}", again.in_words());
    assert_eq!(session.started(), 3);
}

#[test]
fn running_every_needed_check_names_the_fix_of_the_one_that_fails() {
    let harness = on_a_branch();
    harness.check_does(GATE, |_| vec![exited(1)]);
    for (check, names) in [(gate(), false), (gate().fixed_by(on(&[])), true)] {
        let mut session = session(&harness, check);
        session.writes("old.rs", &format!("bad {names}"));
        let repo = Repo::new(&harness.root);
        let all = AllNeededAsk {
            wait: LONG,
            go_on: false,
        };
        let said = session.with_runner(|scope, runner, checks, unanswered| {
            scope
                .run_all_needed(runner, &repo, all, checks, unanswered)
                .unwrap()
                .in_words()
        });
        assert_eq!(said.contains("start_job"), names, "{said}");
    }
}

#[test]
fn a_fix_still_running_is_not_started_again_and_is_told_as_a_job_and_not_as_a_check() {
    let harness = on_a_branch();
    harness.check_does("format ./old.rs", |_| vec![RUNNING]);
    let mut session = session(&harness, gate().fixed_by(on(&[])));
    session.writes("old.rs", "bad again");
    let job = started(&mut session);
    session.writes("another.rs", "bad");
    let again = starts(&mut session).unwrap();
    assert!(
        matches!(&again, JobStart::Started { job: same, began: Began::Before { .. }, .. } if *same == job),
        "{again:?}"
    );
    let held = session
        .scope
        .jobs_of_session(
            &mut harness.store(),
            &*harness.os,
            None,
            |_| false,
            harness.clock.now(),
        )
        .unwrap();
    let [runs] = held.running.as_slice() else {
        panic!("{held:?}");
    };
    assert_eq!((runs.name.as_str(), runs.job), (FORMAT, job));
    assert_eq!(runs.followed_with, FollowedWith::Job);
}

#[test]
fn a_pattern_that_does_not_parse_is_refused_naming_the_fix() {
    let refused = CheckFix::from(format_run())
        .on_changed_files(["src/{a"])
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("the fix format") && refused.contains("src/{a"),
        "{refused}"
    );
}

#[test]
fn a_fix_asked_for_again_while_the_first_call_waits_for_room_runs_once_though_the_files_changed() {
    let harness = Arc::new(on_a_branch());
    harness.os.on_start(|_| vec![RUNNING]);
    harness.os.set_available(os::Memory::Known { bytes: 0 });
    let needs_room = Run {
        memory_needed: Some(1 << 30),
        ..format_run()
    };
    let mut first = session(&harness, gate().fixed_by(CheckFix::from(needs_room)));
    first.writes("old.rs", "bad again");
    let other_call = Mutex::new(Some(first.scope.clone()));
    let began = Arc::new(Mutex::new(None));
    let (hooked, heard) = (Arc::downgrade(&harness), Arc::clone(&began));
    harness.clock.on_sleep(move |_| {
        let (Some(harness), Some(scope)) = (hooked.upgrade(), other_call.lock().unwrap().take())
        else {
            return;
        };
        harness
            .os
            .set_available(os::Memory::Known { bytes: 1 << 40 });
        let mut second = OwnerSession::of(&harness);
        second.scope = scope;
        second.writes("another.rs", "bad");
        *heard.lock().unwrap() = Some(started(&mut second));
    });
    let job = started(&mut first);
    assert_eq!(*began.lock().unwrap(), Some(job));
    assert_eq!(first.started(), 1);
}

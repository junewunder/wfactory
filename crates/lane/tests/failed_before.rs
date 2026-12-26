#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;

use failures::Told;
use jiff::SignedDuration;
use lane::{
    BeforeAsk, BeforeRun, BeforeTheChange, Clock, FailedBefore, FilesCopies, JobsOfSession,
    NotRead, OnTheseFiles, OwnerCheckRun, OwnerScope, Repo, Unread,
};
use machines::Machine;
use support::owner_session::{GATE, NOTES, OwnerSession, RUNNING};
use support::{Harness, exited, git};

const OLD_AND_YOUNG: &str = "test old ... FAILED\ntest young ... FAILED\n";

struct Prints {
    text: String,
    code: i32,
}

fn prints(text: &str, code: i32) -> Prints {
    Prints {
        text: text.to_owned(),
        code,
    }
}

fn on_a_changed_branch(before: Prints, with: Prints) -> Harness {
    let harness = Harness::new();
    git(&harness.root, &["checkout", "-q", "-b", "work"]);
    std::fs::write(harness.root.join(NOTES), "changed\n").unwrap();
    let root = harness.root.clone();
    harness.check_does(GATE, move |spec| {
        let side = match spec.dir == root {
            true => &with,
            false => &before,
        };
        std::fs::write(&spec.output, &side.text).unwrap();
        vec![exited(side.code)]
    });
    harness
}

fn asks(session: &mut OwnerSession<'_>, wait: SignedDuration, restart: bool) -> BeforeRun {
    let repo = Repo::new(&session.harness.root);
    let ask = BeforeAsk {
        check: String::from(GATE),
        wait,
        restart,
    };
    let mut copies = FilesCopies::new();
    session.with_runner(|scope, runner, checks, unanswered| {
        scope
            .run_before_the_change(runner, &repo, &ask, (checks, &mut copies, unanswered), None)
            .unwrap()
    })
}

fn compares(session: &mut OwnerSession<'_>) -> FailedBefore {
    compares_again(session, false)
}

fn compares_again(session: &mut OwnerSession<'_>, restart: bool) -> FailedBefore {
    match asks(session, SignedDuration::from_mins(5), restart) {
        BeforeRun::Told(told) => told,
        other => panic!("{other:?}"),
    }
}

fn fails(session: &mut OwnerSession<'_>) -> FailedBefore {
    let OwnerCheckRun::Ended(finished) = session.runs() else {
        panic!("the check did not end");
    };
    assert!(matches!(finished.judged, lane::Judged::Fail { .. }));
    let repo = Repo::new(&session.harness.root);
    session
        .scope
        .failed_before(&mut session.harness.store(), &repo, &finished)
        .unwrap()
}

fn told(before: &FailedBefore) -> Result<Vec<(&str, Told)>, Unread> {
    let BeforeTheChange::Ran { told, .. } = &before.before else {
        panic!("{before:?}");
    };
    match told {
        Ok(told) => Ok(told
            .iter()
            .map(|(name, told)| (name.as_str(), *told))
            .collect()),
        Err(unread) => Err(*unread),
    }
}

fn cut(output: &Path) {
    let note = "wf took 9000 bytes out of the start of this output at 2027-01-15T08:00:00Z, and its last 4000 bytes follow\n";
    assert!(jobs::is_cut_note(note.trim_end()));
    std::fs::write(output, format!("{note}test young ... FAILED\n")).unwrap();
}

fn trees_beside(root: &Path) -> usize {
    git(root, &["worktree", "list"]).lines().count() - 1
}

#[test]
fn a_failure_on_both_sides_is_earlier_and_one_only_with_the_change_is_new_in_one_answer() {
    let harness = on_a_changed_branch(
        prints("test old ... FAILED\ntest young ... ok\n", 1),
        prints(OLD_AND_YOUNG, 1),
    );
    let mut session = OwnerSession::of(&harness);
    let first = fails(&mut session);
    assert_eq!(first.before, BeforeTheChange::NoVerdictKept);
    assert!(
        first
            .in_words(None)
            .contains("call the tool failed_before with check gate"),
        "{}",
        first.in_words(None)
    );

    let expected = Ok(vec![("old", Told::Earlier), ("young", Told::New)]);
    let compared = compares(&mut session);
    assert_eq!(told(&compared), expected);
    assert_eq!(session.started(), 2);
    assert_eq!(trees_beside(&harness.root), 0);
    assert!(matches!(session.needs(), OnTheseFiles::Failed(_)));

    assert_eq!(compares(&mut session), compared);
    assert_eq!(
        session.started(),
        2,
        "a verdict that is kept is not run again"
    );

    let again = fails(&mut session);
    assert_eq!(told(&again), expected);
    assert!(matches!(session.needs(), OnTheseFiles::Failed(_)));
}

#[test]
fn when_the_check_passed_before_every_failure_is_new_and_the_check_stays_failed() {
    let harness = on_a_changed_branch(prints("all quiet\n", 0), prints(OLD_AND_YOUNG, 1));
    let mut session = OwnerSession::of(&harness);
    fails(&mut session);
    let compared = compares(&mut session);
    assert_eq!(
        told(&compared),
        Ok(vec![("old", Told::New), ("young", Told::New)])
    );
    assert!(matches!(session.needs(), OnTheseFiles::Failed(_)));
}

#[test]
fn names_that_cannot_be_read_before_the_change_are_could_not_tell_though_both_exits_are_the_same() {
    for before in ["it broke\n", "test old ... ok\n"] {
        let harness = on_a_changed_branch(prints(before, 1), prints(OLD_AND_YOUNG, 1));
        let mut session = OwnerSession::of(&harness);
        fails(&mut session);
        let compared = compares(&mut session);
        assert_eq!(
            told(&compared),
            Err(Unread::BeforeTheChange(NotRead::NoNames))
        );
        let said = compared.in_words(None);
        assert!(said.contains("\nCould not tell which failures"), "{said}");
        assert!(
            said.contains("call the tool failed_before with check gate and restart"),
            "{said}"
        );
        assert!(said.ends_with("whichever failures were there before."));
        assert!(matches!(session.needs(), OnTheseFiles::Failed(_)));
    }
}

#[test]
fn names_that_cannot_be_read_with_the_change_start_nothing_and_no_rerun_there_is_advised() {
    let harness = on_a_changed_branch(prints(OLD_AND_YOUNG, 1), prints("it broke\n", 1));
    let mut session = OwnerSession::of(&harness);
    let first = fails(&mut session);
    for before in [
        first,
        compares(&mut session),
        compares_again(&mut session, true),
    ] {
        assert_eq!(
            before.before,
            BeforeTheChange::NothingToCompare(NotRead::NoNames)
        );
        let said = before.in_words(None);
        assert!(said.starts_with("Could not tell which failures"), "{said}");
        assert!(!said.contains("failed_before"), "{said}");
        assert!(!said.contains("restart"), "{said}");
        assert!(said.ends_with("The check is still failed."), "{said}");
    }
    assert_eq!(session.started(), 1);
    assert!(matches!(session.needs(), OnTheseFiles::Failed(_)));
}

#[test]
fn an_output_with_the_change_that_was_cut_starts_nothing_and_asks_for_the_check_here_again() {
    let harness = on_a_changed_branch(
        prints("test old ... FAILED\ntest young ... ok\n", 1),
        prints(OLD_AND_YOUNG, 1),
    );
    let mut session = OwnerSession::of(&harness);
    let runs_and_is_cut = |session: &mut OwnerSession<'_>| {
        let OwnerCheckRun::Ended(finished) = session.runs() else {
            panic!("the check did not end");
        };
        cut(&finished.output);
    };
    runs_and_is_cut(&mut session);
    let compared = compares(&mut session);
    assert_eq!(
        compared.before,
        BeforeTheChange::NothingToCompare(NotRead::NotKeptWhole)
    );
    let said = compared.in_words(Some(Path::new("/a/tree")));
    assert!(
        said.contains("Call run_check with check gate and directory /a/tree to run it"),
        "{said}"
    );
    assert!(!said.contains("restart"), "{said}");
    assert_eq!(session.started(), 1);

    fails(&mut session);
    assert_eq!(
        told(&compares(&mut session)),
        Ok(vec![("old", Told::Earlier), ("young", Told::New)])
    );

    runs_and_is_cut(&mut session);
    let started = session.started();
    let compared = compares_again(&mut session, true);
    assert_eq!(
        told(&compared),
        Err(Unread::WithTheChange(NotRead::NotKeptWhole))
    );
    assert!(!compared.in_words(None).contains("restart"));
    assert_eq!(session.started(), started);
}

#[test]
fn a_run_that_gives_no_verdict_before_the_change_could_not_tell() {
    let harness = on_a_changed_branch(prints("", 127), prints(OLD_AND_YOUNG, 1));
    let mut session = OwnerSession::of(&harness);
    fails(&mut session);
    let ran = asks(&mut session, SignedDuration::from_mins(5), false);
    assert!(matches!(ran, BeforeRun::CouldNotTell { .. }), "{ran:?}");
    assert!(ran.in_words(None).starts_with("Could not tell which"));
    assert_eq!(trees_beside(&harness.root), 0);
}

#[test]
fn with_no_change_or_no_failure_nothing_is_run() {
    let harness = on_a_changed_branch(prints("", 0), prints(OLD_AND_YOUNG, 1));
    let mut session = OwnerSession::of(&harness);
    assert!(matches!(
        asks(&mut session, SignedDuration::from_mins(5), false),
        BeforeRun::NothingFailed { .. }
    ));
    assert_eq!(session.started(), 0);
    std::fs::remove_file(harness.root.join(NOTES)).unwrap();
    assert_eq!(fails(&mut session).before, BeforeTheChange::NothingChanged);
    assert_eq!(
        compares(&mut session).before,
        BeforeTheChange::NothingChanged
    );
    assert_eq!(session.started(), 1);
}

#[test]
fn a_kept_output_that_was_cut_is_not_read_and_the_check_is_run_there_again() {
    let harness = on_a_changed_branch(
        prints("test old ... FAILED\ntest young ... ok\n", 1),
        prints(OLD_AND_YOUNG, 1),
    );
    let mut session = OwnerSession::of(&harness);
    fails(&mut session);
    let BeforeTheChange::Ran {
        output: Some(output),
        ..
    } = compares(&mut session).before
    else {
        panic!("nothing ran");
    };
    cut(&output);
    assert_eq!(
        told(&fails(&mut session)),
        Err(Unread::BeforeTheChange(NotRead::NotKeptWhole))
    );
    let started = session.started();
    assert_eq!(
        told(&compares(&mut session)),
        Ok(vec![("old", Told::Earlier), ("young", Told::New)])
    );
    assert_eq!(session.started(), started + 1);
}

#[test]
fn an_edit_since_the_failure_is_said_and_the_failure_is_still_compared() {
    let harness = on_a_changed_branch(
        prints("test old ... FAILED\ntest young ... ok\n", 1),
        prints(OLD_AND_YOUNG, 1),
    );
    let mut session = OwnerSession::of(&harness);
    fails(&mut session);
    session.writes(NOTES, "changed again\n");
    let compared = compares(&mut session);
    assert_eq!(
        told(&compared),
        Ok(vec![("old", Told::Earlier), ("young", Told::New)])
    );
    assert!(
        compared
            .in_words(None)
            .contains("The files have changed since")
    );
}

#[test]
fn a_run_before_the_change_is_joined_and_never_taken_for_the_checks_own_run() {
    let harness = Harness::new();
    git(&harness.root, &["checkout", "-q", "-b", "work"]);
    std::fs::write(harness.root.join(NOTES), "changed\n").unwrap();
    let root = harness.root.clone();
    harness.check_does(GATE, move |spec| {
        std::fs::write(&spec.output, OLD_AND_YOUNG).unwrap();
        match spec.dir == root {
            true => vec![exited(1)],
            false => vec![
                RUNNING,
                RUNNING,
                RUNNING,
                RUNNING,
                RUNNING,
                RUNNING,
                exited(1),
            ],
        }
    });
    let mut session = OwnerSession::of(&harness);
    fails(&mut session);
    let BeforeRun::Running { job, .. } = asks(&mut session, SignedDuration::ZERO, false) else {
        panic!("it did not go on running");
    };
    let OwnerCheckRun::Ended(own) = session.runs() else {
        panic!("the check waited for the run before the change");
    };
    assert_ne!(own.job, job);
    let started = session.started();
    let compared = compares(&mut session);
    assert_eq!(
        told(&compared),
        Ok(vec![("old", Told::Earlier), ("young", Told::Earlier)])
    );
    assert_eq!(session.started(), started);
}

fn told_after_a_compaction(session: &OwnerSession<'_>) -> JobsOfSession {
    let harness = session.harness;
    let scope = OwnerScope {
        server: String::from("another"),
        ..session.scope.clone()
    };
    scope
        .jobs_of_session(
            &mut harness.store(),
            &*harness.os,
            None,
            |_| false,
            harness.clock.now(),
        )
        .unwrap()
}

#[test]
fn a_compacted_session_is_not_told_of_a_run_before_the_change_as_the_checks_own() {
    let harness = Harness::new();
    git(&harness.root, &["checkout", "-q", "-b", "work"]);
    std::fs::write(harness.root.join(NOTES), "changed\n").unwrap();
    let root = harness.root.clone();
    harness.check_does(GATE, move |spec| {
        std::fs::write(&spec.output, OLD_AND_YOUNG).unwrap();
        match spec.dir == root {
            true => vec![exited(1)],
            false => vec![RUNNING, RUNNING, RUNNING, RUNNING, exited(0)],
        }
    });
    let mut session = OwnerSession::of(&harness);
    let OwnerCheckRun::Ended(own) = session.runs() else {
        panic!("the check did not end");
    };
    let only_its_own = |told: JobsOfSession| {
        assert_eq!(told.running, []);
        let ended: Vec<_> = told.ended.iter().map(|ended| ended.job).collect();
        assert_eq!(ended, [own.job]);
    };
    let has_ended = |job| {
        jobs::load_job(&harness.sql(), job)
            .unwrap()
            .state
            .is_final()
    };
    let BeforeRun::Running { job, .. } = asks(&mut session, SignedDuration::ZERO, false) else {
        panic!("it did not go on running");
    };
    only_its_own(told_after_a_compaction(&session));
    assert!(!has_ended(job));
    compares(&mut session);
    assert!(has_ended(job));
    only_its_own(told_after_a_compaction(&session));
}

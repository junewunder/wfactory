#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::{BeganHere, FinishedCheck, Judged, NeededWait, OwnerCheckRun, Reuse, RunsHere};
use os::Observed;
use support::owner_session::{GATE, NOTES, OwnerSession, RUNNING, passed};
use support::{Harness, exited, run_check};

const OTHER: &str = "claude-session-2";

fn with_a_long_check() -> Harness {
    let harness = Harness::new();
    harness.check_does(GATE, |_| vec![RUNNING]);
    harness.os.on_stop(|_| Some(Observed::Absent));
    harness
}

fn settles(session: &mut OwnerSession<'_>, runs_here: RunsHere) -> BeganHere {
    session.with_runner(|scope, runner, checks, unanswered| {
        let wait = SignedDuration::ZERO;
        scope
            .settles_what_began_here(runner, runs_here, wait, checks, unanswered)
            .unwrap()
    })
}

fn begins(session: &mut OwnerSession<'_>) {
    session.writes(NOTES, "given\n");
    assert_eq!(session.looks().verdict(), "running");
}

fn ends(harness: &Harness, code: i32) {
    let name = harness.os.starts()[0].name.clone();
    harness.os.set(&name, exited(code));
}

fn only(began: BeganHere) -> FinishedCheck {
    match began {
        BeganHere::WentOnToTheEnd(mut ended) if ended.len() == 1 => ended.remove(0),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_run_goes_on_though_it_changed_files_and_its_pass_is_judged_before_they_are_put_back() {
    let harness = with_a_long_check();
    let mut session = OwnerSession::of(&harness);
    begins(&mut session);
    session.writes(NOTES, "formatted\n");
    match settles(&mut session, RunsHere::GoOn) {
        BeganHere::Waits(waits) => assert!(
            matches!(*waits, NeededWait::For(OwnerCheckRun::Running { .. })),
            "{waits:?}"
        ),
        other => panic!("{other:?}"),
    }
    assert!(harness.os.stops().is_empty());

    ends(&harness, 0);
    let ended = only(settles(&mut session, RunsHere::GoOn));
    assert_eq!(ended.judged, Judged::Pass);
    assert_eq!(ended.reuse, Some(Reuse::FilesChanged));
    assert_eq!(
        settles(&mut session, RunsHere::GoOn),
        BeganHere::NothingLeft
    );
    session.writes(NOTES, "given\n");
    assert_eq!(session.looks().verdict(), "running");
    assert_eq!(session.started(), 2, "the pass is not one on these files");
}

#[test]
fn a_run_that_kept_a_file_only_while_it_ran_passes_on_the_files_it_was_given() {
    let harness = with_a_long_check();
    let mut session = OwnerSession::of(&harness);
    begins(&mut session);
    session.writes("running.txt", "kept while it runs\n");
    settles(&mut session, RunsHere::GoOn);
    std::fs::remove_file(harness.root.join("running.txt")).unwrap();
    ends(&harness, 0);
    let ended = only(settles(&mut session, RunsHere::GoOn));
    let run = OwnerCheckRun::Ended(ended);
    assert_eq!(passed(&run).1, Reuse::WhileFilesStay);
    assert_eq!(session.looks().verdict(), "already_passed");
    assert_eq!(session.started(), 1);
}

#[test]
fn a_run_is_stopped_before_its_files_are_put_back_for_another_commit() {
    let harness = with_a_long_check();
    let mut session = OwnerSession::of(&harness);
    begins(&mut session);
    assert_eq!(
        settles(&mut session, RunsHere::Stop),
        BeganHere::NothingLeft
    );
    assert_eq!(harness.os.stops(), [harness.os.starts()[0].name.clone()]);
    assert_eq!(session.looks().verdict(), "running");
    assert_eq!(session.started(), 2);
}

#[test]
fn an_end_nobody_heard_gives_no_pass_once_the_files_are_put_back() {
    let harness = with_a_long_check();
    let mut session = OwnerSession::of(&harness);
    begins(&mut session);
    session.writes(NOTES, "formatted\n");
    ends(&harness, 0);
    let mut other = OwnerSession::new(&harness, &harness.root, OTHER, run_check(GATE, GATE));
    assert_eq!(settles(&mut other, RunsHere::GoOn), BeganHere::NothingLeft);
    session.writes(NOTES, "given\n");
    session.looks();
    assert_eq!(session.looks().verdict(), "running");
    assert_eq!(session.started(), 2);
}

#[test]
fn a_run_another_session_waits_for_is_waited_for_and_not_stopped() {
    let harness = with_a_long_check();
    let mut session = OwnerSession::of(&harness);
    begins(&mut session);
    let mut other = OwnerSession::new(&harness, &harness.root, OTHER, run_check(GATE, GATE));
    for runs_here in [RunsHere::GoOn, RunsHere::Stop] {
        match settles(&mut other, runs_here) {
            BeganHere::Waits(waits) => assert!(
                matches!(&*waits, NeededWait::ToStop(run) if run.left_to_others),
                "{waits:?}"
            ),
            settled => panic!("{settled:?}"),
        }
    }
    assert!(harness.os.stops().is_empty());
}

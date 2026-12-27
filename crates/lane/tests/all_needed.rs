#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use jobs::JobId;
use lane::{
    AllNeededAsk, AllNeededRun, CheckAnswer, Judged, NeededWait, OnTheseFiles, OperatorCheck,
    OwnerCheckRun, Repo, RunAsk,
};
use os::Observed;
use support::owner_session::{GATE, NOTES, OwnerSession, RUNNING};
use support::{Harness, exited, git, run_check, starts_of};

const SLOW: &str = "slow";
const FAST: &str = "fast";
const NEW: &str = "new";

fn after(polls: usize, code: i32) -> Vec<Observed> {
    let mut seen = vec![RUNNING; polls];
    seen.push(exited(code));
    seen
}

fn on_a_changed_branch() -> Harness {
    let harness = Harness::new();
    git(&harness.root, &["checkout", "-q", "-b", "work"]);
    std::fs::write(harness.root.join(NOTES), "one\n").unwrap();
    harness
        .os
        .on_stop(|_| Some(support::ended(os::How::Signaled { signal: 15 })));
    harness
}

fn session<'a>(harness: &'a Harness, checks: &[&str]) -> OwnerSession<'a> {
    let mut session = OwnerSession::of(harness);
    session.scope = session
        .scope
        .with_checks(checks.iter().map(|name| run_check(name, name)));
    session
}

fn asks(session: &mut OwnerSession<'_>, wait: SignedDuration, go_on: bool) -> AllNeededRun {
    let repo = Repo::new(&session.harness.root);
    let ask = AllNeededAsk { wait, go_on };
    session.with_runner(|scope, runner, checks, unanswered| {
        scope
            .run_all_needed(runner, &repo, ask, checks, unanswered)
            .unwrap()
    })
}

fn waits_long(session: &mut OwnerSession<'_>) -> AllNeededRun {
    asks(session, SignedDuration::from_mins(5), false)
}

fn looks(session: &mut OwnerSession<'_>) -> AllNeededRun {
    asks(session, SignedDuration::ZERO, false)
}

fn by_name(session: &mut OwnerSession<'_>, check: &str) -> OwnerCheckRun {
    let ask = RunAsk {
        check: check.to_owned(),
        wait: SignedDuration::from_mins(5),
        restart: lane::Restart::WhenFilesChanged,
    };
    session.with_runner(|scope, runner, checks, unanswered| {
        scope
            .run_check(runner, &ask, checks, unanswered)
            .unwrap()
            .run
    })
}

fn started(harness: &Harness) -> Vec<String> {
    harness
        .os
        .starts()
        .into_iter()
        .map(|spec| spec.command[0].clone())
        .collect()
}

fn ended(run: &AllNeededRun) -> Vec<(&str, &str)> {
    run.ended
        .iter()
        .map(|ended| {
            let verdict = match ended.judged {
                Judged::Pass => "pass",
                Judged::Fail { .. } => "fail",
                Judged::NoVerdict { .. } => "no_verdict",
            };
            (ended.check.as_str(), verdict)
        })
        .collect()
}

fn running(run: &AllNeededRun) -> (&str, JobId) {
    match &run.waits {
        Some(NeededWait::For(OwnerCheckRun::Running { check, job, .. })) => (check, *job),
        other => panic!("{other:?}"),
    }
}

fn each_passed_once(harness: &Harness) {
    harness.check_ends(SLOW, after(20, 0));
    harness.check_ends(FAST, after(2, 0));
    harness.check_ends(NEW, after(1, 0));
    let mut session = session(harness, &[SLOW, FAST]);
    session.writes(NOTES, "timed\n");
    by_name(&mut session, SLOW);
    by_name(&mut session, FAST);
    session.writes(NOTES, "one\n");
}

#[test]
fn the_check_whose_passes_are_quicker_runs_first_and_its_failure_keeps_the_slow_one_from_starting()
{
    let harness = on_a_changed_branch();
    each_passed_once(&harness);
    let mut session = session(&harness, &[NEW, SLOW, FAST]);
    harness.check_ends(FAST, after(2, 1));
    let run = waits_long(&mut session);
    assert_eq!(ended(&run), [(FAST, "fail")]);
    assert_eq!(run.left, [SLOW, NEW], "one that never passed goes last");
    assert_eq!(started(&harness), [SLOW, FAST, FAST]);
    assert!(!run.all_passed());
    let words = run.in_words();
    assert!(
        words.contains("- the check fast failed: exit 1.")
            && words.contains("- left, in this order: slow, new."),
        "{words}"
    );

    let again = waits_long(&mut session);
    assert!(ended(&again).is_empty(), "{again:?}");
    assert!(
        again
            .in_words()
            .contains("the check fast was not run again: it already failed on exactly these files"),
        "{}",
        again.in_words()
    );
    assert_eq!(started(&harness).len(), 3);

    let all = asks(&mut session, SignedDuration::from_mins(5), true);
    assert_eq!(ended(&all), [(SLOW, "pass"), (NEW, "pass")]);
    assert!(all.left.is_empty() && !all.all_passed());

    session.writes(NOTES, "mended\n");
    harness.check_ends(FAST, after(2, 0));
    let mended = waits_long(&mut session);
    assert_eq!(
        ended(&mended),
        [(NEW, "pass"), (FAST, "pass"), (SLOW, "pass")]
    );
    assert!(mended.all_passed(), "{mended:?}");
}

#[test]
fn asked_to_go_on_it_runs_the_rest_in_the_same_call() {
    let harness = on_a_changed_branch();
    each_passed_once(&harness);
    harness.check_ends(FAST, after(2, 1));
    let mut session = session(&harness, &[SLOW, FAST]);
    let run = asks(&mut session, SignedDuration::from_mins(5), true);
    assert_eq!(ended(&run), [(FAST, "fail"), (SLOW, "pass")]);
    assert!(run.left.is_empty());
}

#[test]
fn a_check_that_passed_on_these_files_is_named_and_not_run_and_one_not_called_for_is_left_out() {
    let harness = on_a_changed_branch();
    harness.check_ends(FAST, after(0, 0));
    harness.check_ends(SLOW, after(0, 0));
    let mut session = session(&harness, &[FAST, SLOW]);
    session.scope.may_run.push(
        OperatorCheck::from(run_check(GATE, GATE))
            .covers(["src/**"])
            .unwrap(),
    );
    let passed = by_name(&mut session, FAST).job().unwrap();
    let run = waits_long(&mut session);
    assert_eq!(ended(&run), [(SLOW, "pass")]);
    assert_eq!(started(&harness), [FAST, SLOW]);
    assert!(run.all_passed());
    let words = run.in_words();
    let named = format!(", as job {passed}. Its full output is in ");
    assert!(
        words.contains("- the check fast was not run: it already passed on exactly these files")
            && words.contains(&named),
        "{words}"
    );
    assert_eq!(
        CheckAnswer::each_in_words(&words)
            .into_iter()
            .map(|(check, line)| (check, CheckAnswer::in_words(line).unwrap()))
            .collect::<Vec<_>>(),
        [
            (SLOW, CheckAnswer::Passed),
            (FAST, CheckAnswer::AlreadyPassed)
        ]
    );
}

#[test]
fn when_the_wait_ends_the_answer_names_the_running_check_and_the_next_call_goes_on_from_it() {
    let harness = on_a_changed_branch();
    each_passed_once(&harness);
    let mut session = session(&harness, &[SLOW, FAST]);
    let first = looks(&mut session);
    let (check, job) = running(&first);
    assert_eq!((check, first.left.as_slice()), (FAST, &[SLOW.into()][..]));
    let words = first.in_words();
    assert!(
        words.contains("- the check fast is still running: it started at ")
            && words.contains("- left, in this order: slow."),
        "{words}"
    );
    assert_eq!(started(&harness).len(), 3, "one at a time");
    let rest = waits_long(&mut session);
    assert_eq!(ended(&rest), [(FAST, "pass"), (SLOW, "pass")]);
    assert_eq!(rest.ended[0].job, job);
    assert!(rest.all_passed());
    assert_eq!(started(&harness).len(), 4);
}

#[test]
fn an_edit_between_two_calls_runs_again_what_passed_and_stops_what_still_ran() {
    let harness = on_a_changed_branch();
    each_passed_once(&harness);
    let mut session = session(&harness, &[SLOW, FAST]);
    let first = asks(&mut session, SignedDuration::from_secs(10), false);
    assert_eq!(ended(&first), [(FAST, "pass")]);
    let (check, stale) = running(&first);
    assert_eq!(check, SLOW);

    session.writes(NOTES, "edited\n");
    let second = waits_long(&mut session);
    assert_eq!(second.not_counted.len(), 1);
    assert_eq!(second.not_counted[0].job, stale);
    let words = second.in_words();
    assert!(
        words.contains(&format!(
            "- job {stale} of the check slow started on other files than these: it does not count"
        )),
        "{words}"
    );
    assert_eq!(CheckAnswer::not_counted_in_words(&words), [SLOW]);
    assert_eq!(ended(&second), [(FAST, "pass"), (SLOW, "pass")]);
    assert_ne!(second.ended[1].job, stale);
    assert!(second.all_passed());
    assert_eq!(starts_of(&harness, SLOW).len(), 3);
}

#[test]
fn no_check_starts_while_one_on_other_files_is_still_stopping() {
    let harness = on_a_changed_branch();
    harness.check_ends(SLOW, vec![RUNNING]);
    harness.os.on_stop(|_| None);
    let mut session = session(&harness, &[SLOW, FAST]);
    let (_, stale) = {
        let first = looks(&mut session);
        let (check, job) = running(&first);
        (check.to_owned(), job)
    };
    session.writes(NOTES, "edited\n");
    for _ in 0..2 {
        let run = looks(&mut session);
        assert!(
            matches!(&run.waits, Some(NeededWait::ToStop(run)) if run.job == stale),
            "{run:?}"
        );
        assert_eq!(run.left, [SLOW, FAST]);
        assert_eq!(started(&harness), [SLOW]);
        assert!(run.in_words().contains("which started on other files,"));
    }
}

#[test]
fn a_check_on_other_files_left_under_the_other_runner_is_named_and_neither_stopped_nor_waited_for()
{
    let harness = on_a_changed_branch();
    harness.check_ends(SLOW, vec![RUNNING]);
    harness.check_ends(FAST, after(0, 0));
    let mut session = session(&harness, &[SLOW, FAST]);
    let left = running(&looks(&mut session)).1;
    session.writes(NOTES, "edited\n");
    let repo = Repo::new(&harness.root);
    let ask = AllNeededAsk {
        wait: SignedDuration::from_mins(5),
        go_on: false,
    };
    let mut refused = || {
        session.refused_under_the_supervisor(|scope, runner, checks, unanswered| {
            scope.run_all_needed(runner, &repo, ask, checks, unanswered)
        })
    };
    for _ in 0..2 {
        support::left_running_under_systemd(&harness, left, &refused());
    }

    harness.os.on_stop(|_| None);
    let stopping = looks(&mut session);
    assert!(
        matches!(&stopping.waits, Some(NeededWait::ToStop(run)) if run.job == left),
        "{stopping:?}"
    );
    let refused = session.refused_under_the_supervisor(|scope, runner, checks, unanswered| {
        scope.run_all_needed(runner, &repo, ask, checks, unanswered)
    });
    assert!(
        refused.contains("started under the job runner systemd"),
        "{refused}"
    );
}

fn has_stopped_at_last(harness: &Harness) {
    let name = harness.os.stops().remove(0);
    harness
        .os
        .set(&name, support::ended(os::How::Signaled { signal: 15 }));
}

#[test]
fn a_run_past_its_limit_is_heard_as_a_failure_though_a_call_came_while_it_was_stopping() {
    for calls_while_stopping in [0, 1, 2] {
        let harness = on_a_changed_branch();
        harness.check_ends(SLOW, vec![RUNNING]);
        harness.check_ends(FAST, after(0, 0));
        harness.os.on_stop(|_| None);
        let mut session = session(&harness, &[SLOW, FAST]);
        let job = running(&looks(&mut session)).1;
        harness.clock.advance(SignedDuration::from_mins(6));
        assert_eq!(running(&looks(&mut session)), (SLOW, job));
        assert_eq!(harness.os.stops().len(), 1);
        for _ in 0..calls_while_stopping {
            let run = looks(&mut session);
            assert_eq!(running(&run), (SLOW, job));
            assert_eq!(run.left, [FAST]);
        }
        has_stopped_at_last(&harness);
        let run = waits_long(&mut session);
        assert_eq!(ended(&run), [(SLOW, "fail")]);
        assert_eq!(run.ended[0].job, job);
        assert!(run.not_counted.is_empty());
        assert_eq!(run.left, [FAST]);
        let again = waits_long(&mut session);
        assert!(ended(&again).is_empty(), "{again:?}");
        assert_eq!(started(&harness), [SLOW]);
    }
}

#[test]
fn a_stopping_run_is_said_to_be_on_other_files_only_while_it_is() {
    let harness = on_a_changed_branch();
    harness.check_ends(SLOW, vec![RUNNING]);
    harness.check_ends(FAST, after(0, 0));
    harness.os.on_stop(|_| None);
    let mut session = session(&harness, &[SLOW, FAST]);
    let stale = running(&looks(&mut session)).1;
    session.writes(NOTES, "edited\n");
    looks(&mut session);
    session.writes(NOTES, "one\n");
    let run = looks(&mut session);
    let words = run.in_words();
    assert!(
        words.contains(&format!(
            "once job {stale} of slow, which was told to stop, has stopped"
        )) && !words.contains("other files"),
        "{words}"
    );
    has_stopped_at_last(&harness);
    harness.check_ends(SLOW, after(0, 0));
    let run = waits_long(&mut session);
    assert_eq!(ended(&run).len(), 2);
    assert!(run.all_passed(), "{run:?}");
}

#[test]
fn a_check_the_session_started_by_name_is_waited_for_before_another_starts() {
    let harness = on_a_changed_branch();
    each_passed_once(&harness);
    let mut session = session(&harness, &[SLOW, FAST]);
    let ask = RunAsk {
        check: String::from(SLOW),
        wait: SignedDuration::ZERO,
        restart: lane::Restart::WhenFilesChanged,
    };
    let job = session
        .with_runner(|scope, runner, checks, unanswered| {
            scope
                .run_check(runner, &ask, checks, unanswered)
                .unwrap()
                .run
        })
        .job()
        .unwrap();
    let run = looks(&mut session);
    assert_eq!(running(&run), (SLOW, job));
    assert_eq!(run.left, [FAST]);
    let run = waits_long(&mut session);
    assert_eq!(ended(&run), [(SLOW, "pass"), (FAST, "pass")]);
}

#[test]
fn a_run_with_no_verdict_stops_the_rest_and_is_tried_again_by_the_next_call() {
    let harness = on_a_changed_branch();
    harness.check_ends(FAST, after(0, 127));
    harness.check_ends(SLOW, after(0, 0));
    let mut session = session(&harness, &[FAST, SLOW]);
    let run = waits_long(&mut session);
    assert_eq!(ended(&run), [(FAST, "no_verdict")]);
    assert_eq!(run.left, [FAST, SLOW]);
    harness.check_ends(FAST, after(0, 0));
    let run = waits_long(&mut session);
    assert_eq!(ended(&run), [(FAST, "pass"), (SLOW, "pass")]);
}

#[test]
fn a_check_that_changes_the_files_runs_once_a_call_and_is_not_told_as_passed_on_them() {
    let harness = on_a_changed_branch();
    harness.check_does(FAST, |spec| {
        let grown = spec.dir.join("grown.txt");
        let was = std::fs::read_to_string(&grown).unwrap_or_default();
        std::fs::write(grown, format!("{was}more\n")).unwrap();
        vec![exited(0)]
    });
    let mut session = session(&harness, &[FAST]);
    let run = waits_long(&mut session);
    assert_eq!(ended(&run), [(FAST, "pass")]);
    assert_eq!(run.needed.checks[0].on_these_files, OnTheseFiles::NeverRan);
    assert!(!run.all_passed());
    assert!(
        run.in_words()
            .contains("The files changed while they ran: call run_check with needed"),
        "{}",
        run.in_words()
    );
    assert_eq!(started(&harness), [FAST]);
}

#[test]
fn an_unchanged_checkout_starts_nothing() {
    let harness = Harness::new();
    let mut session = session(&harness, &[FAST]);
    let run = waits_long(&mut session);
    assert!(run.in_words().contains("no check is called for"));
    assert!(started(&harness).is_empty());
}

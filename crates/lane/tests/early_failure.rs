#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use jiff::{SignedDuration, Timestamp};
use lane::{AllNeededAsk, Clock, OwnerCheckRun, Repo, Restart, RunAsk, Unanswered};
use os::Observed;
use support::owner_session::{GATE, NOTES, OwnerSession, RUNNING};
use support::{Harness, exited, open_session};

const FAILED: &str = "running 3 tests\ntest holds ... ok\ntest tells ... FAILED\n";
const ANOTHER_FAILED: &str = "test adds_up ... FAILED\n";
const BEGINS_TO_SAY_WHY: &str = "running 1 test
test tells ... FAILED

failures:

---- tells stdout ----
thread 'tells' (42) panicked at src/lib.rs:7:9:
it told noth";
const SAYS_THE_REST: &str = "ing
and nothing after

failures:
    tells

test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out
";
const WAIT: SignedDuration = SignedDuration::from_mins(2);

type Writes = Vec<(i64, &'static str)>;

fn that_prints(command: &str, writes: Writes) -> Harness {
    let harness = Harness::new();
    let output: Arc<Mutex<Option<(Timestamp, PathBuf)>>> = Arc::default();
    let started = Arc::clone(&output);
    let began = harness.clock.now();
    harness.check_does(command, move |spec| {
        std::fs::write(&spec.output, "").unwrap();
        *started.lock().unwrap() = Some((began, spec.output.clone()));
        vec![RUNNING]
    });
    harness.os.on_stop(|_| Some(Observed::Absent));
    let left = Mutex::new(writes);
    harness.clock.on_sleep(move |now| {
        let Some((began, output)) = output.lock().unwrap().clone() else {
            return;
        };
        left.lock().unwrap().retain(|(after, text)| {
            let is_due = now.duration_since(began) >= SignedDuration::from_secs(*after);
            if is_due {
                let mut file = std::fs::OpenOptions::new()
                    .append(true)
                    .open(&output)
                    .unwrap();
                file.write_all(text.as_bytes()).unwrap();
            }
            !is_due
        });
    });
    harness
}

fn ends(harness: &Harness, code: i32) {
    let name = harness.os.starts()[0].name.clone();
    harness.os.set(&name, exited(code));
}

fn waited(harness: &Harness, call: impl FnOnce() -> String) -> (String, SignedDuration) {
    let before = harness.clock.now();
    let words = call();
    (words, harness.clock.now().duration_since(before))
}

fn assert_told_early(words: &str, took: SignedDuration, again: &str) {
    for said in [
        "is still running: ",
        "- tells\n",
        "The run goes on and has no verdict yet",
        again,
    ] {
        assert!(words.contains(said), "{said:?} is not in {words}");
    }
    assert!(took < SignedDuration::from_secs(15), "{took:#}: {words}");
}

fn assert_waits_on(words: &str, took: SignedDuration) {
    assert_eq!(took, WAIT, "{words}");
    assert!(words.contains("is still running: "), "{words}");
    assert!(!words.contains("already shows a failure"), "{words}");
}

fn two_failures() -> Writes {
    vec![(3, FAILED), (60, ANOTHER_FAILED)]
}

#[test]
fn an_owners_check_is_answered_at_its_first_failure_alone_and_judged_by_its_exit_code() {
    for (code, verdict) in [(0, "pass"), (1, "fail")] {
        let harness = that_prints(GATE, two_failures());
        let mut session = OwnerSession::of(&harness);
        let (words, took) = waited(&harness, || session.asks(WAIT, false).in_words());
        assert_told_early(&words, took, "Call run_check with the same check");
        assert_eq!(harness.os.stops().len(), 0);
        let (words, took) = waited(&harness, || session.asks(WAIT, false).in_words());
        assert_waits_on(&words, took);
        ends(&harness, code);
        let ended = session.asks(WAIT, false);
        assert_eq!(ended.verdict(), verdict);
        let words = ended.in_words();
        assert!(words.contains("2 failures"), "{words}");
        assert_eq!(session.started(), 1);
    }
}

#[test]
fn a_job_is_answered_at_its_first_failure_alone() {
    let harness = that_prints(GATE, two_failures());
    let mut session = OwnerSession::of(&harness);
    let job = session.with_runner(|scope, runner, _, unanswered| {
        let name = format!("{GATE} as a job");
        let started = scope.start_job(runner, &name, SignedDuration::ZERO, unanswered);
        started.unwrap().job().unwrap()
    });
    let mut asks = || {
        session.with_runner(|scope, runner, _, unanswered| {
            scope.job(runner, job, WAIT, unanswered).unwrap()
        })
    };
    let (words, took) = waited(&harness, || asks().in_owner_words());
    assert_told_early(&words, took, "Call `job` again to keep waiting");
    let (words, took) = waited(&harness, || asks().in_owner_words());
    assert_waits_on(&words, took);
    ends(&harness, 0);
    let words = asks().in_owner_words();
    assert!(words.contains("succeeded (exit 0)"), "{words}");
}

#[test]
fn a_units_check_is_answered_at_its_first_failure_alone_and_judged_by_its_exit_code() {
    let harness = that_prints(GATE, two_failures());
    let claim = harness.claim("fix the greeting");
    let ask = lane::Ask {
        may_run: vec![support::run_check(GATE, GATE)],
        ..support::ask("fix it")
    };
    let effect = open_session(&harness, &claim, &ask);
    let scope = lane::session_scope(
        &harness.store(),
        &harness.state_dir,
        claim.unit.id,
        claim.attempt,
        effect,
    )
    .unwrap();
    let mut unanswered = Unanswered::new();
    let mut asks = || {
        let mut store = harness.store();
        let env = std::collections::BTreeMap::new();
        let mut runner = support::runner(&mut store, &harness, &env);
        let ask = RunAsk {
            check: String::from(GATE),
            wait: WAIT,
            restart: Restart::WhenFilesChanged,
        };
        scope.run_check(&mut runner, &ask, &mut unanswered).unwrap()
    };
    let (words, took) = waited(&harness, || asks().in_words());
    assert_told_early(&words, took, "Call run_check with the same check");
    let (words, took) = waited(&harness, || asks().in_words());
    assert_waits_on(&words, took);
    ends(&harness, 0);
    assert_eq!(asks().verdict(), "pass");
}

#[test]
fn a_failure_that_arrives_in_two_writes_is_given_whole() {
    let harness = that_prints(GATE, vec![(3, BEGINS_TO_SAY_WHY), (9, SAYS_THE_REST)]);
    let mut session = OwnerSession::of(&harness);
    let (words, took) = waited(&harness, || session.asks(WAIT, false).in_words());
    assert!(
        words.contains("- tells at src/lib.rs:7\n    it told nothing\n    and nothing after\n"),
        "{words}"
    );
    assert!(took < SignedDuration::from_secs(15), "{took:#}");
}

#[test]
fn a_failure_cut_off_for_good_is_still_told_within_seconds() {
    let harness = that_prints(GATE, vec![(3, BEGINS_TO_SAY_WHY)]);
    let mut session = OwnerSession::of(&harness);
    let (words, took) = waited(&harness, || session.asks(WAIT, false).in_words());
    assert!(words.contains("- tells at src/lib.rs:7\n"), "{words}");
    assert!(took < SignedDuration::from_secs(15), "{took:#}");
}

#[test]
fn an_output_no_failure_can_be_read_from_is_waited_for_as_long_as_asked() {
    let harness = that_prints(GATE, vec![(3, "FEHLER in tells\n"), (9, "3 of 9 kaputt\n")]);
    let mut session = OwnerSession::of(&harness);
    let (words, took) = waited(&harness, || session.asks(WAIT, false).in_words());
    assert_waits_on(&words, took);
}

#[test]
fn a_failure_told_of_a_run_on_earlier_files_is_said_once() {
    let harness = that_prints(GATE, vec![(3, FAILED)]);
    let mut session = OwnerSession::of(&harness);
    session.looks();
    session.writes(NOTES, "edited\n");
    let words = session.answers(WAIT, Restart::Never).in_words();
    assert_eq!(words.matches("- tells\n").count(), 1, "{words}");
    assert!(words.contains("may still hold"), "{words}");
}

#[test]
fn a_failure_told_of_the_run_after_an_edit_is_kept_apart_from_what_the_stopped_run_showed() {
    for (stopped_printed, stopped_failed) in
        [(ANOTHER_FAILED, true), ("test holds ... ok\n", false)]
    {
        let harness = that_prints(GATE, vec![(3, FAILED)]);
        let mut session = OwnerSession::of(&harness);
        let first = session.looks().job().unwrap();
        let stopped_output = harness.os.starts()[0].output.clone();
        std::fs::write(&stopped_output, stopped_printed).unwrap();
        session.writes(NOTES, "edited\n");
        let (words, took) = waited(&harness, || {
            let answer = session.answers(WAIT, Restart::WhenFilesChanged);
            answer.in_words()
        });
        assert_told_early(&words, took, "Call run_check with the same check");
        let (of_the_new, of_the_stopped) = words
            .split_once(&format!("Job {first}, the run of this check"))
            .unwrap();
        assert!(!of_the_new.contains("adds_up"), "{words}");
        assert!(of_the_stopped.contains("was stopped"), "{words}");
        assert!(!of_the_stopped.contains("- tells\n"), "{words}");
        for said in [
            "- adds_up",
            "may still hold",
            &stopped_output.display().to_string(),
        ] {
            assert_eq!(
                of_the_stopped.contains(said),
                stopped_failed,
                "{said:?}: {words}"
            );
        }
        assert_eq!(session.started(), 2);
    }
}

#[test]
fn all_needed_checks_are_answered_at_the_first_failure_of_the_one_that_runs() {
    let harness = that_prints(GATE, vec![(3, FAILED)]);
    let mut session = OwnerSession::of(&harness);
    session.writes(NOTES, "edited\n");
    let repo = Repo::new(&harness.root);
    let ask = AllNeededAsk {
        wait: WAIT,
        go_on: false,
    };
    let (words, took) = waited(&harness, || {
        session.with_runner(|scope, runner, checks, unanswered| {
            scope
                .run_all_needed(runner, &repo, ask, checks, unanswered)
                .unwrap()
                .in_words()
        })
    });
    assert_told_early(&words, took, "call run_check with needed");
}

#[test]
fn a_look_without_a_wait_tells_a_whole_failure_it_finds() {
    let harness = that_prints(GATE, vec![]);
    let mut session = OwnerSession::of(&harness);
    session.looks();
    std::fs::write(&harness.os.starts()[0].output, FAILED).unwrap();
    let told = |run: &OwnerCheckRun| run.failed_so_far().is_some();
    assert!(told(&session.looks()));
    assert!(!told(&session.looks()));
}

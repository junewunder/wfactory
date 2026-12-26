#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use jobs::JobId;
use lane::{Became, OwnerCheckAnswer, OwnerCheckRun, Restart, Reuse, RunOnEarlierFiles};
use os::Observed;
use support::owner_session::{GATE, NOTES, OwnerSession, RUNNING, passed, reused};
use support::{Harness, exited, git};

const IGNORED: &str = "ignored.log";
const A_FAILURE: &str = "running 2 tests
test holds ... ok
test tells ... FAILED

failures:

---- tells stdout ----
thread 'tells' (42) panicked at src/lib.rs:7:9:
it told nothing

";
const NO_FAILURE: &str = "running 2 tests
test holds ... ok
test tells has been running for over 60 seconds
";

fn that_prints(printed: &'static str) -> Harness {
    let harness = Harness::new();
    harness.check_does(GATE, move |spec| {
        std::fs::write(&spec.output, printed).unwrap();
        vec![RUNNING]
    });
    harness.os.on_stop(|_| Some(Observed::Absent));
    harness
}

fn looks(session: &mut OwnerSession<'_>, restart: Restart) -> OwnerCheckAnswer {
    session.harness.clock.advance(SignedDuration::from_secs(30));
    session.answers(SignedDuration::ZERO, restart)
}

fn looks_again(session: &mut OwnerSession<'_>) -> OwnerCheckAnswer {
    looks(session, Restart::WhenFilesChanged)
}

fn running(answer: &OwnerCheckAnswer) -> JobId {
    assert_eq!(answer.run.verdict(), "running", "{answer:?}");
    answer.run.job().unwrap()
}

fn earlier(answer: &OwnerCheckAnswer) -> &RunOnEarlierFiles {
    answer.on_earlier_files.as_ref().unwrap()
}

fn a_run_ends(harness: &Harness, nth: usize, code: i32) {
    let name = harness.os.starts()[nth].name.clone();
    harness.os.set(&name, exited(code));
}

#[test]
fn a_call_after_an_edit_stops_the_run_and_starts_another_whose_pass_holds_for_the_new_files() {
    let harness = that_prints(NO_FAILURE);
    let mut session = OwnerSession::of(&harness);
    let first = running(&looks_again(&mut session));
    session.writes(NOTES, "edited\n");
    let answer = looks_again(&mut session);
    let second = running(&answer);
    assert_ne!(first, second);
    assert_eq!(harness.os.stops(), [harness.os.starts()[0].name.clone()]);
    let outdated = earlier(&answer);
    assert_eq!((outdated.job, outdated.became), (first, Became::Stopped));
    assert_eq!(outdated.changed.names(), [NOTES]);
    assert_eq!(outdated.failures, None, "a test not finished is no failure");
    let words = answer.in_words();
    assert!(
        words.starts_with("the check gate is still running")
            && words.contains(&format!("Job {first}, the run"))
            && words.contains(NOTES),
        "{words}"
    );

    assert_eq!(looks_again(&mut session).on_earlier_files, None);
    a_run_ends(&harness, 1, 0);
    let heard = looks_again(&mut session);
    assert_eq!(passed(&heard.run), (second, Reuse::WhileFilesStay));
    assert_eq!(heard.on_earlier_files, None);
    assert_eq!(session.started(), 2);
}

#[test]
fn an_edit_undone_before_the_call_and_one_to_an_ignored_file_keep_the_run() {
    let harness = that_prints(NO_FAILURE);
    let mut session = OwnerSession::of(&harness);
    session.writes(".gitignore", "*.log\n");
    session.writes(NOTES, "one\n");
    let first = running(&looks_again(&mut session));
    session.writes(NOTES, "two\n");
    session.writes(NOTES, "one\n");
    let undone = looks_again(&mut session);
    session.writes(IGNORED, "printed\n");
    let ignored = looks_again(&mut session);
    for answer in [undone, ignored] {
        assert_eq!(running(&answer), first);
        assert_eq!(answer.on_earlier_files, None);
    }
    git(&harness.root, &["add", "-A"]);
    git(&harness.root, &["commit", "-q", "-m", "the same files"]);
    assert_eq!(running(&looks_again(&mut session)), first);
    assert_eq!(session.started(), 1);
}

#[test]
fn untracked_finder_files_neither_spoil_a_run_nor_displace_its_pass() {
    let harness = that_prints(NO_FAILURE);
    let mut session = OwnerSession::of(&harness);
    git(&harness.root, &["config", "core.excludesFile", "/dev/null"]);
    session.writes(".DS_Store", "before");
    let first = running(&looks_again(&mut session));
    session.writes(".DS_Store", "changed while running");
    session.writes("._notes.txt", "sidecar");
    a_run_ends(&harness, 0, 0);
    let answer = looks_again(&mut session);
    assert_eq!(passed(&answer.run), (first, Reuse::WhileFilesStay));
    std::fs::create_dir(harness.root.join("src")).unwrap();
    session.writes("src/.DS_Store", "appeared later");
    assert_eq!(reused(&looks_again(&mut session).run), first);
    session.writes("src/DS_Store.txt", "source");
    assert_ne!(running(&looks_again(&mut session)), first);
}

#[test]
fn restart_false_keeps_the_run_and_its_verdict_names_what_it_does_not_cover() {
    for (code, verdict) in [(0, "pass"), (1, "fail")] {
        let harness = that_prints(NO_FAILURE);
        let mut session = OwnerSession::of(&harness);
        let first = running(&looks_again(&mut session));
        session.writes(NOTES, "edited\n");
        let kept = looks(&mut session, Restart::Never);
        assert_eq!(running(&kept), first);
        assert_eq!(earlier(&kept).became, Became::GoesOn);
        assert_eq!(earlier(&kept).changed.names(), [NOTES]);

        a_run_ends(&harness, 0, code);
        let heard = looks(&mut session, Restart::Never);
        assert_eq!(
            (heard.run.verdict(), heard.run.job()),
            (verdict, Some(first))
        );
        let words = heard.in_words();
        assert!(
            words.contains(&format!("not covered by this verdict: {NOTES}.")),
            "{words}"
        );
        let OwnerCheckRun::Ended(finished) = &heard.run else {
            panic!("{heard:?}");
        };
        let not_reused = (code == 0).then_some(Reuse::FilesChanged);
        assert_eq!(finished.reuse, not_reused);
        assert_eq!(harness.os.stops().len(), 0);
        assert_ne!(running(&looks(&mut session, Restart::Never)), first);
    }
}

#[test]
fn a_failure_the_run_on_earlier_files_already_shows_is_given_with_the_answer() {
    for (restart, became) in [
        (Restart::WhenFilesChanged, Became::Stopped),
        (Restart::Never, Became::GoesOn),
    ] {
        let harness = that_prints(A_FAILURE);
        let mut session = OwnerSession::of(&harness);
        let first = looks_again(&mut session);
        assert_eq!(first.on_earlier_files, None);
        session.writes(NOTES, "edited\n");
        let answer = looks(&mut session, restart);
        let outdated = earlier(&answer);
        assert_eq!((outdated.job, outdated.became), (running(&first), became));
        let failures = outdated.failures.as_deref().unwrap();
        assert!(failures.contains("tells"), "{failures}");
        let words = answer.in_words();
        assert!(
            words.contains("may still hold") && words.contains(failures),
            "{words}"
        );
    }
}

#[test]
fn an_edit_back_to_files_that_passed_stops_the_run_and_answers_with_that_pass() {
    let harness = that_prints(NO_FAILURE);
    let mut session = OwnerSession::of(&harness);
    let first = running(&looks_again(&mut session));
    a_run_ends(&harness, 0, 0);
    assert_eq!(passed(&looks_again(&mut session).run).0, first);
    session.writes(NOTES, "edited\n");
    let second = running(&looks_again(&mut session));
    std::fs::remove_file(harness.root.join(NOTES)).unwrap();
    let answer = looks_again(&mut session);
    assert_eq!(reused(&answer.run), first);
    assert_eq!(earlier(&answer).job, second);
    assert_eq!(harness.os.stops().len(), 1);
}

#[test]
fn a_run_goes_on_when_the_files_cannot_be_read_now_or_were_not_when_it_started() {
    let harness = that_prints(NO_FAILURE);
    let mut session = OwnerSession::of(&harness);
    let first = running(&looks_again(&mut session));
    session.writes(NOTES, "edited\n");
    let git_dir = harness.root.join(".git");
    let away = harness.dir.path().join("git-away");
    std::fs::rename(&git_dir, &away).unwrap();
    let unreadable = looks_again(&mut session);
    std::fs::rename(&away, &git_dir).unwrap();
    assert_eq!(running(&unreadable), first);
    assert_eq!(unreadable.on_earlier_files, None);

    harness
        .sql()
        .execute("DELETE FROM owner_check_run", [])
        .unwrap();
    assert_eq!(running(&looks_again(&mut session)), first);
    assert_eq!(session.started(), 1);
}

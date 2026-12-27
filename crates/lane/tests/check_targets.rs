#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::{
    AllNeededAsk, BeforeAsk, CheckTarget, FilesCopies, FollowedWith, Judged, ListedTargets,
    MustRunTests, NO_TEST_RAN, OnTheseFiles, OperatorCheck, OwnerCheckRun, Repo, Restart, RunAsk,
    TESTS_NOT_COUNTED, TargetsOf,
};
use os::{JobSpec, Observed, RunsWithInput};
use support::owner_session::{GATE, NOTES, OwnerSession, RUNNING, passed, reused};
use support::{Harness, exited, run_check};

const GOOD: &str = "good";
const BAD: &str = "bad";
const NONE_SUCH: &str = "none such";
const WHOLE: &str = "whole";
const LONG: SignedDuration = SignedDuration::from_mins(5);

fn takes_a_target() -> OperatorCheck {
    OperatorCheck::from(run_check(GATE, GATE)).on_a_target(CheckTarget {
        description: String::from("good or bad"),
        args: |_, target| match target {
            GOOD | BAD => Ok(vec![String::from("--only"), target.to_owned()]),
            WHOLE => Ok(Vec::new()),
            _ => Err(format!("{target:?} is not one of good, bad")),
        },
    })
}

fn session(harness: &Harness) -> OwnerSession<'_> {
    let mut session = OwnerSession::of(harness);
    session.scope = session.scope.with_checks([takes_a_target()]);
    session.writes(NOTES, "changed\n");
    session
}

fn is_on(spec: &JobSpec, target: &str) -> bool {
    spec.command.last().is_some_and(|last| last == target)
}

fn does(harness: &Harness, behave: fn(&JobSpec) -> Vec<Observed>) {
    let on = |target| format!("{GATE} --only {target}");
    for command in [String::from(GATE), on(GOOD), on(BAD)] {
        harness.check_does(&command, behave);
    }
}

fn the_fault_is_in_bad(spec: &JobSpec) -> Vec<Observed> {
    vec![exited(i32::from(!is_on(spec, GOOD)))]
}

fn tries(
    session: &mut OwnerSession<'_>,
    target: Option<&str>,
    wait: SignedDuration,
    restart: bool,
) -> Result<OwnerCheckRun, String> {
    let ask = RunAsk {
        check: String::from(GATE),
        wait,
        restart: if restart {
            lane::Restart::Always
        } else {
            lane::Restart::WhenFilesChanged
        },
    };
    session.with_runner(|scope, runner, checks, unanswered| {
        scope
            .run_check_on(runner, &ask, target, checks, unanswered)
            .map(|answer| answer.run)
            .map_err(|error| error.to_string())
    })
}

fn on(session: &mut OwnerSession<'_>, target: &str) -> OwnerCheckRun {
    tries(session, Some(target), LONG, false).unwrap()
}

fn on_again(session: &mut OwnerSession<'_>, target: &str) -> OwnerCheckRun {
    tries(session, Some(target), LONG, true).unwrap()
}

#[test]
fn a_pass_of_one_target_never_answers_for_the_check_or_another_target() {
    let harness = Harness::new();
    does(&harness, the_fault_is_in_bad);
    let mut session = session(&harness);
    let run = on(&mut session, GOOD);
    let (job, _) = passed(&run);
    let words = run.in_words();
    assert!(
        words.starts_with("the check gate on `good` alone passed.")
            && words.contains("the rest of the check has not been run")
            && !words.contains("gate can take it"),
        "{words}"
    );
    assert_eq!(session.needs(), OnTheseFiles::NeverRan);

    let again = on(&mut session, GOOD);
    assert_eq!(reused(&again), job);
    let words = again.in_words();
    assert!(
        words.contains("the rest of the check has not been run"),
        "{words}"
    );
    assert_eq!(session.started(), 1);

    assert_eq!(on(&mut session, BAD).verdict(), "fail");
    let whole = session.runs();
    assert_eq!(whole.verdict(), "fail");
    assert!(!whole.in_words().contains("alone"), "{}", whole.in_words());
    assert_eq!(session.started(), 3);
    assert!(matches!(session.needs(), OnTheseFiles::Failed(_)));
    assert_eq!(reused(&on(&mut session, GOOD)), job);

    session.writes(NOTES, "changed again\n");
    assert_ne!(passed(&on(&mut session, GOOD)).0, job);
}

#[test]
fn a_pass_of_the_whole_check_answers_for_each_target_that_need_not_run_tests_and_is_named() {
    let harness = Harness::new();
    does(&harness, |_| vec![exited(0)]);
    let mut session = session(&harness);
    says_of_tests(&mut session, MustRunTests::Never);
    let (whole, _) = passed(&session.runs());
    let answer = on(&mut session, GOOD);
    assert_eq!(reused(&answer), whole);
    let words = answer.in_words();
    assert!(
        words.contains(&format!("as job {whole}. That run was of the whole check."))
            && !words.contains("has not been run"),
        "{words}"
    );
    assert_eq!(session.started(), 1);

    harness.clock.advance(SignedDuration::from_secs(1));
    does(&harness, |_| vec![exited(1)]);
    assert_eq!(on_again(&mut session, GOOD).verdict(), "fail");
    assert_eq!(on(&mut session, GOOD).verdict(), "fail");
    assert_eq!(session.started(), 3);
}

#[test]
fn a_restart_on_a_target_sets_every_pass_that_answers_for_it_aside_and_no_pass_of_the_check() {
    let harness = Harness::new();
    does(&harness, |_| vec![exited(0)]);
    let mut session = session(&harness);
    says_of_tests(&mut session, MustRunTests::Never);
    passed(&on(&mut session, GOOD));
    let (whole, _) = passed(&session.runs());
    does(&harness, |_| vec![exited(127)]);
    assert_eq!(on_again(&mut session, GOOD).verdict(), "no_verdict");
    assert_eq!(on(&mut session, GOOD).verdict(), "no_verdict");
    assert_eq!(reused(&session.runs()), whole);
    assert_eq!(reused(&on(&mut session, BAD)), whole);

    assert_eq!(session.restarts().verdict(), "no_verdict");
    assert_eq!(
        on(&mut session, BAD).verdict(),
        "no_verdict",
        "a pass of the whole check that was set aside answers for no target"
    );
}

#[test]
fn a_target_that_is_refused_or_not_taken_starts_nothing_and_says_why() {
    let harness = Harness::new();
    let mut session = session(&harness);
    let refused = |session: &mut OwnerSession<'_>, target| {
        tries(session, Some(target), LONG, false).unwrap_err()
    };
    let why = refused(&mut session, NONE_SUCH);
    assert!(
        why.contains("\"none such\" is not one of good, bad"),
        "{why}"
    );
    let why = refused(&mut session, WHOLE);
    assert!(why.contains("call run_check with no target"), "{why}");
    session.scope = session.scope.clone().with_checks([run_check(GATE, GATE)]);
    let why = refused(&mut session, GOOD);
    assert!(why.contains("the check gate takes no target"), "{why}");
    assert_eq!(session.started(), 0);
}

#[test]
fn a_run_of_a_target_under_way_is_followed_by_that_target_alone() {
    let harness = Harness::new();
    does(&harness, |spec| match is_on(spec, GOOD) {
        true => vec![RUNNING, RUNNING, RUNNING, RUNNING, RUNNING, exited(0)],
        false => vec![exited(1)],
    });
    let mut session = session(&harness);
    let looked = tries(&mut session, Some(GOOD), SignedDuration::ZERO, false).unwrap();
    let words = looked.in_words();
    assert!(
        words.starts_with("the check gate on `good` alone is still running")
            && words.contains("Call run_check with the same check and target"),
        "{words}"
    );
    assert_eq!(session.needs(), OnTheseFiles::NeverRan);
    let held = session.with_runner(|scope, runner, _, _| {
        let now = runner.clock.now();
        scope
            .jobs_of_session(runner.store, runner.os, None, |_| false, now)
            .unwrap()
    });
    assert_eq!(held.running.len(), 1, "{held:?}");
    assert_eq!(
        held.running[0].followed_with,
        FollowedWith::RunOwnersCheckOnATarget
    );
    let ask = AllNeededAsk {
        wait: LONG,
        go_on: false,
    };
    let repo = Repo::new(&harness.root);
    let needed = session.with_runner(|scope, runner, checks, unanswered| {
        scope
            .run_all_needed(runner, &repo, ask, checks, unanswered)
            .unwrap()
    });
    assert!(needed.not_counted.is_empty(), "{needed:?}");
    assert!(
        matches!(&needed.ended[..], [whole] if matches!(whole.judged, Judged::Fail { .. })),
        "{needed:?}"
    );
    assert_eq!(passed(&on(&mut session, GOOD)).0, looked.job().unwrap());
    assert_eq!(session.started(), 2);
}

const NONE_RAN: &str = "\nrunning 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.00s\n";
const ONE_IGNORED: &str = "\nrunning 1 test\ntest a ... ignored\n\ntest result: ok. 0 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
const THREE_RAN: &str = "\nrunning 3 tests\ntest a ... ok\ntest b ... ok\ntest c ... ok\n\ntest result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";

fn prints(harness: &Harness, output: &str) {
    for command in [String::from(GATE), format!("{GATE} --only {GOOD}")] {
        let output = output.to_owned();
        harness.check_does(&command, move |spec| {
            std::fs::write(&spec.output, &output).unwrap();
            vec![exited(0)]
        });
    }
}

fn says_of_tests(session: &mut OwnerSession<'_>, must_run_tests: MustRunTests) {
    let mut check = takes_a_target();
    check.run.must_run_tests = must_run_tests;
    session.scope = session.scope.clone().with_checks([check]);
}

#[test]
fn a_target_on_which_no_test_ran_gives_no_verdict_and_is_not_kept_as_a_pass() {
    for output in [NONE_RAN, ONE_IGNORED] {
        let harness = Harness::new();
        prints(&harness, output);
        let mut session = session(&harness);
        let run = on(&mut session, GOOD);
        assert_eq!(run.verdict(), "no_verdict", "{output}");
        let words = run.in_words();
        assert!(
            words.starts_with(&format!(
                "the check gate on `good` alone gave no verdict: {NO_TEST_RAN}."
            )),
            "{words}"
        );
        assert_eq!(on(&mut session, GOOD).verdict(), "no_verdict");
        assert_eq!(session.started(), 2, "nothing was kept to answer with");
        let kept: Vec<String> = harness
            .sql()
            .prepare("SELECT verdict FROM owner_check_run")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(kept, ["no_verdict", "no_verdict"]);
    }
}

#[test]
fn a_target_passes_when_any_part_of_it_ran_a_test() {
    let harness = Harness::new();
    prints(&harness, &format!("{NONE_RAN}{THREE_RAN}{NONE_RAN}"));
    let mut session = session(&harness);
    let run = on(&mut session, GOOD);
    let (job, _) = passed(&run);
    let words = run.in_words();
    assert!(!words.contains(TESTS_NOT_COUNTED), "{words}");
    assert_eq!(reused(&on(&mut session, GOOD)), job);
}

#[test]
fn a_target_whose_tests_cannot_be_counted_passes_and_says_so() {
    let harness = Harness::new();
    prints(&harness, "all good\n");
    let mut session = session(&harness);
    let run = on(&mut session, GOOD);
    passed(&run);
    let words = run.in_words();
    assert!(words.contains(TESTS_NOT_COUNTED), "{words}");
}

#[test]
fn a_whole_check_must_run_tests_only_if_its_factory_says_so_and_a_target_unless_it_says_not() {
    for (said, whole, target) in [
        (MustRunTests::OnATarget, "pass", "no_verdict"),
        (MustRunTests::Always, "no_verdict", "no_verdict"),
        (MustRunTests::Never, "pass", "pass"),
    ] {
        let harness = Harness::new();
        prints(&harness, NONE_RAN);
        let mut session = session(&harness);
        says_of_tests(&mut session, said);
        assert_eq!(on(&mut session, GOOD).verdict(), target, "{said:?}");
        let run = session.runs();
        assert_eq!(run.verdict(), whole, "{said:?}");
        let words = run.in_words();
        assert!(!words.contains(TESTS_NOT_COUNTED), "{words}");
        assert_eq!(
            matches!(session.needs(), OnTheseFiles::Passed(_)),
            whole == "pass"
        );

        session.writes(NOTES, "changed again\n");
        assert_eq!(session.runs().verdict(), whole, "{said:?}");
        assert_eq!(
            on(&mut session, GOOD).verdict(),
            target.replace("pass", "already_passed"),
            "{said:?}: the whole check ran first"
        );
    }
}

#[test]
fn a_target_that_matches_no_test_gives_no_verdict_even_after_the_whole_check_ran_tests_and_passed()
{
    for said in [MustRunTests::OnATarget, MustRunTests::Always] {
        let harness = Harness::new();
        does(&harness, |spec| {
            let output = match is_on(spec, GOOD) {
                true => NONE_RAN,
                false => THREE_RAN,
            };
            std::fs::write(&spec.output, output).unwrap();
            vec![exited(0)]
        });
        let mut session = session(&harness);
        says_of_tests(&mut session, said);
        let (whole, _) = passed(&session.runs());
        assert_eq!(on(&mut session, GOOD).verdict(), "no_verdict", "{said:?}");
        let (matched, _) = passed(&on(&mut session, BAD));
        assert_ne!(matched, whole);
        assert_eq!(session.started(), 3);
        assert_eq!(reused(&session.runs()), whole, "the check keeps its pass");
        assert_eq!(reused(&on(&mut session, BAD)), matched);
    }
}

#[test]
fn a_pass_kept_before_the_check_had_to_run_tests_does_not_answer_once_it_must() {
    let harness = Harness::new();
    prints(&harness, NONE_RAN);
    let mut session = session(&harness);
    passed(&session.runs());
    says_of_tests(&mut session, MustRunTests::Always);
    assert_eq!(session.needs(), OnTheseFiles::NeverRan);
    assert_eq!(session.runs().verdict(), "no_verdict");
}

#[test]
fn a_check_that_runs_only_on_a_target_is_called_for_by_no_change_and_never_runs_whole() {
    let harness = Harness::new();
    harness.check_does(&format!("{GATE} notes.txt"), |_| vec![exited(0)]);
    let mut session = session(&harness);
    let mut check = run_check(GATE, GATE);
    check.command.push(String::from(lane::TARGET_PLACE));
    check.must_run_tests = MustRunTests::Never;
    let of = TargetsOf::Check(String::from(GATE));
    let on_files =
        OperatorCheck::from(check).on_a_listed_target(ListedTargets::matching(of, "*.txt"));
    session.scope = session.scope.clone().with_checks([on_files]);
    session.writes("notes.txt", "changed\n");
    let repo = Repo::new(&harness.root);
    let needed = session.with_runner(|scope, runner, checks, _| {
        let now = runner.clock.now();
        scope
            .needed_checks(runner.store, runner.os, now, &repo, checks)
            .unwrap()
    });
    assert!(needed.checks.is_empty(), "{needed:?}");
    assert!(
        needed
            .covered_by_no_check
            .contains(&String::from("notes.txt")),
        "{needed:?}"
    );
    let why = tries(&mut session, None, LONG, false).unwrap_err();
    assert!(why.contains("needs a target"), "{why}");
    assert_eq!(session.started(), 0);
    let (job, _) = passed(&on(&mut session, "notes.txt"));
    assert_eq!(reused(&on(&mut session, "notes.txt")), job);
}

struct Listing(tempfile::TempDir);

impl Listing {
    fn of_good() -> Listing {
        let listing = Listing(tempfile::tempdir().unwrap());
        listing.now_prints(GOOD);
        listing
    }

    fn now_prints(&self, target: &str) {
        std::fs::write(self.0.path().join("targets"), format!("{target}\n")).unwrap();
    }

    fn now_fails(&self) {
        std::fs::remove_file(self.0.path().join("targets")).unwrap();
    }

    fn times(&self) -> usize {
        let times = std::fs::read_to_string(self.0.path().join("times"));
        times.unwrap_or_default().lines().count()
    }

    fn check(&self) -> OperatorCheck {
        let mut check = run_check(GATE, GATE);
        check.command.push(String::from(lane::TARGET_PLACE));
        check.must_run_tests = MustRunTests::Never;
        let folder = self.0.path().to_str().unwrap();
        let script = "echo listed >> \"$1/times\"; cat \"$1/targets\"";
        let command = ["sh", "-c", script, "sh", folder].map(String::from);
        OperatorCheck::from(check).on_a_listed_target(ListedTargets::printed_by(
            TargetsOf::Check(String::from(GATE)),
            command.to_vec(),
            &RunsWithInput::default(),
        ))
    }

    fn session<'a>(&self, harness: &'a Harness) -> OwnerSession<'a> {
        let mut session = session(harness);
        session.scope = session.scope.clone().with_checks([self.check()]);
        session
    }
}

fn asks_with(
    session: &mut OwnerSession<'_>,
    wait: SignedDuration,
    restart: Restart,
) -> Result<OwnerCheckRun, String> {
    let ask = RunAsk {
        check: String::from(GATE),
        wait,
        restart,
    };
    session.with_runner(|scope, runner, checks, unanswered| {
        scope
            .run_check_on(runner, &ask, Some(GOOD), checks, unanswered)
            .map(|answer| answer.run)
            .map_err(|error| error.to_string())
    })
}

fn goes_on_for_a_while(harness: &Harness) {
    harness.check_does(&format!("{GATE} {GOOD}"), |_| {
        vec![RUNNING, RUNNING, RUNNING, RUNNING, RUNNING, exited(0)]
    });
}

#[test]
fn a_run_under_way_is_heard_though_its_target_can_no_longer_be_listed() {
    for no_longer_lists_it in [Listing::now_fails, |listing: &Listing| {
        listing.now_prints(BAD);
    }] {
        let harness = Harness::new();
        goes_on_for_a_while(&harness);
        let listing = Listing::of_good();
        let mut session = listing.session(&harness);
        let first = asks_with(
            &mut session,
            SignedDuration::ZERO,
            Restart::WhenFilesChanged,
        )
        .unwrap();
        assert_eq!(first.verdict(), "running");
        no_longer_lists_it(&listing);
        let again = asks_with(
            &mut session,
            SignedDuration::ZERO,
            Restart::WhenFilesChanged,
        )
        .unwrap();
        assert_eq!((again.verdict(), again.job()), ("running", first.job()));
        session.writes(NOTES, "changed while it runs\n");
        let heard = asks_with(&mut session, LONG, Restart::Never).unwrap();
        assert_eq!((heard.verdict(), heard.job()), ("pass", first.job()));
        assert_eq!((listing.times(), session.started()), (1, 1));
    }
}

#[test]
fn a_run_is_not_stopped_for_a_new_one_whose_target_cannot_be_listed() {
    for restart in [Restart::Always, Restart::WhenFilesChanged] {
        let harness = Harness::new();
        goes_on_for_a_while(&harness);
        let listing = Listing::of_good();
        let mut session = listing.session(&harness);
        let first = asks_with(&mut session, SignedDuration::ZERO, restart).unwrap();
        let job = first.job().unwrap();
        session.writes(NOTES, "changed while it runs\n");
        listing.now_fails();
        let unread = asks_with(&mut session, LONG, restart).unwrap();
        assert_eq!((unread.verdict(), unread.job()), ("no_verdict", None));
        let words = unread.in_words();
        assert!(
            words.contains("No such file") && words.contains(&format!("job {job}, was left")),
            "{words}"
        );
        listing.now_prints(BAD);
        let refused = asks_with(&mut session, LONG, restart).unwrap_err();
        assert!(refused.contains("restart false to hear it"), "{refused}");
        let heard = asks_with(&mut session, LONG, Restart::Never).unwrap();
        assert_eq!((heard.verdict(), heard.job()), ("pass", Some(job)));
        assert_eq!(session.started(), 1);

        listing.now_prints(GOOD);
        let anew = asks_with(&mut session, LONG, restart).unwrap();
        assert_ne!(passed(&anew).0, job);
    }
}

#[test]
fn a_failure_on_a_listed_target_is_compared_with_its_pass_without_listing_again() {
    let harness = Harness::new();
    let does = |code| harness.check_does(&format!("{GATE} {GOOD}"), move |_| vec![exited(code)]);
    does(0);
    let listing = Listing::of_good();
    let mut session = listing.session(&harness);
    let (pass, _) = passed(&on(&mut session, GOOD));
    harness.clock.advance(SignedDuration::from_secs(1));
    does(1);
    session.writes(NOTES, "changed again\n");
    let OwnerCheckRun::Ended(failed) = on(&mut session, GOOD) else {
        panic!("the check did not end");
    };
    assert_eq!(listing.times(), 2);
    listing.now_fails();
    let repo = Repo::new(&harness.root);
    let since = session
        .scope
        .since_its_pass(&mut harness.store(), &repo, &failed)
        .unwrap();
    assert_eq!(since.job, Some(pass));
    assert_eq!(listing.times(), 2);
}

#[test]
fn a_check_that_runs_only_on_a_target_is_refused_by_failed_before() {
    let harness = Harness::new();
    let listing = Listing::of_good();
    let mut session = listing.session(&harness);
    let repo = Repo::new(&harness.root);
    let ask = BeforeAsk {
        check: String::from(GATE),
        wait: LONG,
        restart: false,
    };
    let mut copies = FilesCopies::new();
    let refused = session.with_runner(|scope, runner, checks, unanswered| {
        let followed = (&*checks, &mut copies, unanswered);
        let compared = scope.run_before_the_change(runner, &repo, &ask, followed, None);
        compared.unwrap_err().to_string()
    });
    assert!(refused.contains("runs only on a target"), "{refused}");
    assert_eq!(session.started(), 0);
}

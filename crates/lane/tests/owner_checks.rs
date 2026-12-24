#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;

use jiff::SignedDuration;
use lane::{
    CheckRunner, Clock, FilesOfRun, Judged, OnTheseFiles, OwnerCheckRun, OwnerChecks, OwnerScope,
    PassReuse, Repo, RunAsk,
};
use os::Observed;
use support::{Harness, exited, git, run_check};

const GATE: &str = "gate";
const NOTES: &str = "notes.txt";
const RUNNING: Observed = Observed::Running {
    pid: 9,
    memory_in_use: None,
};

struct Session<'a> {
    harness: &'a Harness,
    scope: OwnerScope,
    checks: OwnerChecks,
    unanswered: lane::Unanswered,
}

impl<'a> Session<'a> {
    fn of(harness: &'a Harness) -> Session<'a> {
        let scope = OwnerScope::new(
            harness.root.clone(),
            vec![lane::Run::from(&run_check("gate as a job", GATE))],
            Some(String::from("claude-session-1")),
        )
        .with_checks(vec![run_check(GATE, GATE)]);
        Session {
            harness,
            scope,
            checks: OwnerChecks::new(),
            unanswered: lane::Unanswered::new(),
        }
    }

    fn with_runner<T>(
        &mut self,
        work: impl FnOnce(
            &OwnerScope,
            &mut CheckRunner<'_>,
            &mut OwnerChecks,
            &mut lane::Unanswered,
        ) -> T,
    ) -> T {
        let mut store = self.harness.store();
        let env = BTreeMap::new();
        let mut runner = CheckRunner {
            store: &mut store,
            os: &*self.harness.os,
            clock: &*self.harness.clock,
            state_dir: &self.harness.state_dir,
            passed_env: &env,
            memory_reserve: 0,
            machine_file: None,
            stop_timeout: std::time::Duration::from_secs(10),
            poll: SignedDuration::from_secs(1),
            room_poll: SignedDuration::from_secs(1),
            prepare: None,
            max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
        };
        work(
            &self.scope,
            &mut runner,
            &mut self.checks,
            &mut self.unanswered,
        )
    }

    fn asks(&mut self, wait: SignedDuration, restart: bool) -> OwnerCheckRun {
        let ask = RunAsk {
            check: String::from(GATE),
            wait,
            restart,
        };
        self.with_runner(|scope, runner, checks, unanswered| {
            scope.run_check(runner, &ask, checks, unanswered).unwrap()
        })
    }

    fn runs(&mut self) -> OwnerCheckRun {
        self.asks(SignedDuration::from_mins(5), false)
    }

    fn looks(&mut self) -> OwnerCheckRun {
        self.asks(SignedDuration::ZERO, false)
    }

    fn restarts(&mut self) -> OwnerCheckRun {
        self.asks(SignedDuration::from_mins(5), true)
    }

    fn needs(&self) -> OnTheseFiles {
        let needed = self
            .scope
            .needed_checks(
                &mut self.harness.store(),
                &*self.harness.os,
                self.harness.clock.now(),
                &Repo::new(&self.harness.root),
                &self.checks,
            )
            .unwrap();
        assert_eq!(needed.checks.len(), 1, "{needed:?}");
        needed.checks[0].on_these_files.clone()
    }

    fn writes(&self, file: &str, text: &str) {
        std::fs::write(self.harness.root.join(file), text).unwrap();
    }

    fn started(&self) -> usize {
        self.harness.os.starts().len()
    }
}

fn passed(run: &OwnerCheckRun) -> (jobs::JobId, PassReuse) {
    match run {
        OwnerCheckRun::Ended {
            job,
            judged: Judged::Pass,
            reuse: Some(reuse),
            ..
        } => (*job, *reuse),
        other => panic!("{other:?}"),
    }
}

fn reused(run: &OwnerCheckRun) -> jobs::JobId {
    match run {
        OwnerCheckRun::AlreadyPassed { earlier, .. } => earlier.job,
        other => panic!("{other:?}"),
    }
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
        let mut session = Session::of(&harness);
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
    let mut session = Session::of(&harness);
    session.writes(NOTES, "one\n");
    let (first, reuse) = passed(&session.runs());
    assert_eq!(reuse, PassReuse::WhileFilesStay);
    let again = session.runs();
    assert_eq!(reused(&again), first);
    assert!(
        again.in_words().contains(&format!("as job {first} at ")),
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
    let mut session = Session::of(&harness);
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
    let mut session = Session::of(&harness);
    let run = session.runs();
    let (first, reuse) = passed(&run);
    assert_eq!(reuse, PassReuse::FilesChanged);
    assert!(
        run.in_words().contains("This pass is not reused"),
        "{}",
        run.in_words()
    );
    let (second, reuse) = passed(&session.runs());
    assert_ne!(first, second);
    assert_eq!(reuse, PassReuse::WhileFilesStay);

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
    let mut session = Session::of(&harness);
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
    let mut session = Session::of(&harness);
    let run = session.looks();
    assert_eq!(run.verdict(), "running");
    let job = run.job().unwrap();
    assert_eq!(passed(&session.runs()), (job, PassReuse::WhileFilesStay));
    assert_eq!(reused(&session.runs()), job);
    assert_eq!(session.started(), 1);
}

#[test]
fn the_end_of_a_run_the_job_tool_already_told_still_reaches_run_check() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING, RUNNING, exited(0)]);
    let mut session = Session::of(&harness);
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
    let mut session = Session::of(&harness);
    let first = session.looks().job().unwrap();
    harness.check_ends(GATE, vec![exited(0)]);
    let (second, _) = passed(&session.restarts());
    assert_ne!(first, second);
    assert_eq!(session.started(), 2);
}

#[test]
fn a_check_past_its_limit_is_stopped_and_failed() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING]);
    harness
        .os
        .on_stop(|_| Some(support::ended(os::How::Signaled { signal: 15 })));
    let mut session = Session::of(&harness);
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
fn a_replaced_server_joins_the_run_left_going_but_does_not_reuse_its_pass() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING, RUNNING, RUNNING, exited(0)]);
    let left = Session::of(&harness).looks().job().unwrap();
    let mut replaced = Session::of(&harness);
    assert_eq!(passed(&replaced.runs()), (left, PassReuse::FilesUnknown));
    harness.check_ends(GATE, vec![exited(0)]);
    assert_ne!(passed(&replaced.runs()).0, left);
}

#[test]
fn a_job_of_the_same_command_is_never_taken_for_the_checks_run() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING]);
    let mut session = Session::of(&harness);
    let job = session
        .with_runner(|scope, runner, _, _| {
            scope
                .start_job(runner, "gate as a job", SignedDuration::ZERO)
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
    let mut session = Session::of(&harness);
    let bare = harness.dir.path().join("not-a-repository");
    std::fs::create_dir(&bare).unwrap();
    session.scope.checkout = bare;
    for _ in 0..2 {
        assert_eq!(passed(&session.runs()).1, PassReuse::FilesUnknown);
    }
    assert_eq!(session.started(), 2);
}

#[test]
fn a_name_that_is_no_check_is_refused_with_the_names_that_are() {
    let harness = Harness::new();
    let mut session = Session::of(&harness);
    let ask = RunAsk {
        check: String::from("lint"),
        wait: SignedDuration::ZERO,
        restart: false,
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
    let mut session = Session::of(&harness);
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
    let mut session = Session::of(&harness);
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
fn a_run_left_going_by_a_replaced_server_is_named_by_needed_checks_and_joined_by_run_check() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING]);
    let mut left = Session::of(&harness);
    left.writes(NOTES, "one\n");
    let job = left.looks().job().unwrap();
    let mut replaced = Session::of(&harness);
    let not_heard = OnTheseFiles::NotHeardYet {
        job,
        started_on: FilesOfRun::Unknown,
    };
    assert_eq!(replaced.needs(), not_heard);
    let joined = replaced.looks();
    assert_eq!((joined.verdict(), joined.job()), ("running", Some(job)));
    assert_eq!(replaced.needs(), not_heard);
    assert_eq!(replaced.started(), 1);
}

#[test]
fn a_run_not_heard_of_yet_is_named_with_its_job() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING, RUNNING, RUNNING, exited(0)]);
    let mut session = Session::of(&harness);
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
    let mut ran = Session::of(&harness);
    ran.writes(NOTES, "one\n");
    let (job, _) = passed(&ran.runs());
    let mut session = Session::of(&harness);
    assert_eq!(session.needs(), OnTheseFiles::NeverRan);

    git(&harness.root, &["add", "-A"]);
    let files = git(&harness.root, &["write-tree"]);
    let claim = harness.claim("a unit with the same files");
    let judged = |seq: i64, verdict: &str| {
        let input = serde_json::json!({"name": GATE, "command": [GATE], "commit": "c1"});
        let result =
            serde_json::json!({"check": GATE, "tree": files, "verdict": verdict, "job": job});
        let sql = harness.sql();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, ?3, 'check', ?4, 0)",
            rusqlite::params![claim.unit.id.0, claim.attempt, seq, input.to_string()],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = ?1, ended_at = ?2 WHERE id = ?3",
            rusqlite::params![
                result.to_string(),
                harness.clock.now().as_millisecond(),
                sql.last_insert_rowid()
            ],
        )
        .unwrap();
    };
    judged(0, "pass");
    assert!(matches!(session.needs(), OnTheseFiles::Passed(run) if run.job == job));
    assert_eq!(reused(&session.runs()), job);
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
    Session::of(&harness).runs().in_words()
}

#[test]
fn a_failed_check_is_answered_with_the_failure_however_much_was_printed_after_it() {
    let output = format!("{FAILS_AND_GOES_ON}{}", "and more\n".repeat(6_000));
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
    assert!(passed.ends_with(&output[output.len() - 4000..]), "{passed}");
    assert!(!passed.contains("tests::adds_up"), "{passed}");
}

#[test]
fn a_failed_check_in_no_known_format_is_answered_with_the_end_of_its_output_alone() {
    let output = format!("error: made up\n{}", "and more\n".repeat(6_000));
    let words = owner_told_of(output.clone(), 1);
    let (_, answer) = words.split_once('\n').unwrap();
    assert_eq!(answer, &output[output.len() - 4000..]);
}

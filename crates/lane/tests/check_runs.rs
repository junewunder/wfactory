#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jiff::SignedDuration;
use jobs::{Job, Jobs, Policy, Request, WaitForRoom};
use lane::{
    Ask, CheckRun, CheckRunTag, CheckRunner, Clock, Cx, Error, FinishedCheck, Judged, RESTARTED,
    RunAsk, RunCheck, SESSION_ENDED, SESSION_SUBMITTED, Said, Submitted, Unanswered, session_scope,
    work_tree,
};
use machines::job::State;
use os::{Memory, Observed};
use support::{Harness, SessionPlan, ask, captured, exited, open_session, run_check, starts_of};
use tracker::Claim;

const GIB: u64 = 1 << 30;
const LIMITS: &str = "machine.toml";

fn check(name: &str, command: &str, limit: SignedDuration) -> RunCheck {
    RunCheck {
        time_limit: limit,
        ..run_check(name, command)
    }
}

fn asked(checks: Vec<RunCheck>) -> Ask {
    Ask {
        may_run: checks,
        time_limit: SignedDuration::from_hours(1),
        ..ask("fix it")
    }
}

fn wait(check: &str, seconds: i64) -> RunAsk {
    RunAsk {
        check: check.to_owned(),
        wait: SignedDuration::from_secs(seconds),
        restart: lane::Restart::WhenFilesChanged,
    }
}

fn run(
    harness: &Harness,
    claim: &Claim,
    effect: i64,
    ask: &RunAsk,
    unanswered: &mut Unanswered,
) -> Result<CheckRun, Error> {
    run_under(&*harness.os, harness, (claim, effect), ask, unanswered)
}

fn run_under(
    os: &dyn os::Os,
    harness: &Harness,
    (claim, effect): (&Claim, i64),
    ask: &RunAsk,
    unanswered: &mut Unanswered,
) -> Result<CheckRun, Error> {
    let mut store = harness.store();
    let scope = session_scope(
        &store,
        &harness.state_dir,
        claim.unit.id,
        claim.attempt,
        effect,
    )?;
    let env = BTreeMap::from([(String::from("PATH"), String::from("/usr/bin"))]);
    let machine_file = harness.dir.path().join(LIMITS);
    let mut runner = CheckRunner {
        inside_hold: None,
        store: &mut store,
        os,
        clock: &*harness.clock,
        state_dir: &harness.state_dir,
        passed_env: &env,
        memory_reserve: 3 * GIB,
        slot_limits: const { &std::collections::BTreeMap::new() },
        machine_file: Some(&machine_file),
        stop_timeout: Duration::from_secs(10),
        poll: SignedDuration::from_secs(10),
        room_poll: SignedDuration::from_secs(15),
        prepare: None,
        max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
    };
    scope.run_check(&mut runner, ask, unanswered)
}

fn runs(harness: &Harness) -> Vec<Job> {
    let mut store = harness.store();
    Jobs::new(&mut store, &*harness.os).list(None).unwrap()
}

fn stop_notes(harness: &Harness, job: &Job) -> Vec<String> {
    let mut store = harness.store();
    Jobs::new(&mut store, &*harness.os)
        .show(job.id)
        .unwrap()
        .1
        .into_iter()
        .filter(|transition| transition.event == "stop")
        .map(|transition| transition.note)
        .collect()
}

fn effects(harness: &Harness) -> i64 {
    harness
        .sql()
        .query_row("SELECT count(*) FROM effect", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn a_check_run_is_a_job_of_its_own_with_the_variables_a_steps_check_gets_and_writes_no_step() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.check_does("fast-tests", |spec| {
        std::fs::write(&spec.output, "all good\n").unwrap();
        vec![
            Observed::Running {
                pid: 7,
                memory_in_use: None,
            },
            exited(0),
        ]
    });
    let ask = asked(vec![RunCheck {
        memory_max: Some(GIB),
        ..check("tests", "fast-tests", SignedDuration::from_mins(5))
    }]);
    let effect = open_session(&harness, &claim, &ask);
    let before = effects(&harness);
    let answer = run(
        &harness,
        &claim,
        effect,
        &wait("tests", 540),
        &mut Unanswered::new(),
    )
    .unwrap();
    assert!(
        matches!(
            &answer,
            CheckRun::Ended(FinishedCheck {
                judged: Judged::Pass,
                ..
            })
        ),
        "{answer:?}"
    );
    let words = answer.in_words();
    assert!(
        words.starts_with("the check tests passed. It ran 10s. This run is advisory"),
        "{words}"
    );
    assert!(words.ends_with("all good\n"), "{words}");
    let started = harness.os.starts();
    assert_eq!(started.len(), 1);
    let spec = &started[0];
    assert_eq!(
        CheckRunTag::parse(&runs(&harness)[0].tag.clone().unwrap()),
        Some(CheckRunTag {
            unit: claim.unit.id,
            attempt: claim.attempt,
            effect,
            check: 0,
            run: 1
        })
    );
    assert_eq!(spec.env["WF_UNIT"], claim.unit.id.to_string());
    assert_eq!(spec.env["WF_ATTEMPT"], claim.attempt.to_string());
    assert_eq!(
        spec.env["WF_STATE_DIR"],
        harness.state_dir.display().to_string()
    );
    assert_eq!(spec.env["PATH"], "/usr/bin");
    assert_eq!(spec.memory_max, Some(GIB));
    assert_eq!(
        spec.dir,
        work_tree(&harness.state_dir, claim.unit.id, claim.attempt)
    );
    assert!(spec.output.starts_with(harness.state_dir.join("jobs")));
    assert_eq!(effects(&harness), before);
}

#[test]
fn a_long_check_answers_still_running_and_the_next_call_waits_for_that_same_run() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.check_does("long-tests", |spec| {
        std::fs::write(&spec.output, "compiling 3 of 90\n").unwrap();
        vec![Observed::Running {
            pid: 7,
            memory_in_use: None,
        }]
    });
    let ask = asked(vec![check(
        "tests",
        "long-tests",
        SignedDuration::from_mins(30),
    )]);
    let effect = open_session(&harness, &claim, &ask);
    let mut unanswered = Unanswered::new();
    let started = harness.clock.now();
    let first = run(
        &harness,
        &claim,
        effect,
        &wait("tests", 540),
        &mut unanswered,
    )
    .unwrap();
    assert_eq!(
        harness.clock.now(),
        started + SignedDuration::from_secs(540)
    );
    let words = first.in_words();
    assert!(
        words.starts_with(&format!(
            "the check tests is still running: it started at {started}, 9m ago, and is stopped at its limit of 30m. Call run_check with the same check to keep waiting for this run; do not poll it with sleep in Bash."
        )),
        "{words}"
    );
    assert!(words.ends_with("compiling 3 of 90\n"), "{words}");
    assert!(
        words.contains(
            " Its command has no earlier good run. How much processor time it used cannot be read: "
        ),
        "{words}"
    );
    let second = run(
        &harness,
        &claim,
        effect,
        &wait("tests", 60),
        &mut unanswered,
    )
    .unwrap();
    assert!(matches!(second, CheckRun::Running { .. }), "{second:?}");
    assert_eq!(
        harness.os.starts().len(),
        1,
        "the second call started a second run"
    );
    let job = runs(&harness)[0].clone();
    let where_to_read = format!(
        "Full output for job {} is in {}",
        job.id,
        job.spec.output.display()
    );
    assert!(
        words.contains(&where_to_read),
        "Show the running check's own log so the session can read earlier output: {words}"
    );
    std::fs::write(&job.spec.output, "test result: FAILED\n").unwrap();
    harness.os.set(&job.name, exited(101));
    let third = run(
        &harness,
        &claim,
        effect,
        &wait("tests", 540),
        &mut unanswered,
    )
    .unwrap();
    assert!(
        third
            .in_words()
            .starts_with("the check tests failed: exit 101. It ran 10m. This run is advisory"),
        "{}",
        third.in_words()
    );
    assert!(
        third.in_words().contains(&where_to_read),
        "Keep the same job and log in the final verdict"
    );
    assert_eq!(harness.os.starts().len(), 1);
}

#[test]
fn a_call_with_no_wait_starts_the_check_and_answers_at_once() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.check_ends(
        "long-tests",
        vec![Observed::Running {
            pid: 7,
            memory_in_use: None,
        }],
    );
    let ask = asked(vec![check(
        "tests",
        "long-tests",
        SignedDuration::from_mins(30),
    )]);
    let effect = open_session(&harness, &claim, &ask);
    let started = harness.clock.now();
    let answer = run(
        &harness,
        &claim,
        effect,
        &wait("tests", 0),
        &mut Unanswered::new(),
    )
    .unwrap();
    assert!(matches!(answer, CheckRun::Running { .. }), "{answer:?}");
    assert_eq!(harness.clock.now(), started);
    assert_eq!(harness.os.starts().len(), 1);
}

#[test]
fn restart_stops_the_run_in_flight_and_starts_a_fresh_one() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.check_ends(
        "long-tests",
        vec![Observed::Running {
            pid: 7,
            memory_in_use: None,
        }],
    );
    harness.os.on_stop(|_| Some(Observed::Absent));
    let ask = asked(vec![check(
        "tests",
        "long-tests",
        SignedDuration::from_mins(30),
    )]);
    let effect = open_session(&harness, &claim, &ask);
    let mut unanswered = Unanswered::new();
    run(&harness, &claim, effect, &wait("tests", 0), &mut unanswered).unwrap();
    let restart = RunAsk {
        restart: lane::Restart::Always,
        ..wait("tests", 0)
    };
    run(&harness, &claim, effect, &restart, &mut unanswered).unwrap();
    let jobs = runs(&harness);
    assert_eq!(jobs.len(), 2);
    assert_eq!(harness.os.stops(), vec![jobs[0].name.clone()]);
    assert_eq!(stop_notes(&harness, &jobs[0]), [RESTARTED]);
    assert_eq!(
        CheckRunTag::parse(jobs[1].tag.as_deref().unwrap())
            .unwrap()
            .run,
        2
    );
    assert_eq!(jobs[1].state, State::Running);
}

#[test]
fn restart_of_a_run_left_under_the_other_runner_is_refused_and_stops_and_starts_nothing() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.check_ends("long-tests", vec![support::owner_session::RUNNING]);
    let ask = asked(vec![check(
        "tests",
        "long-tests",
        SignedDuration::from_mins(30),
    )]);
    let effect = open_session(&harness, &claim, &ask);
    let mut unanswered = Unanswered::new();
    run(&harness, &claim, effect, &wait("tests", 0), &mut unanswered).unwrap();
    let left = runs(&harness)[0].id;
    let restart = RunAsk {
        restart: lane::Restart::Always,
        ..wait("tests", 0)
    };
    let supervisor = test_services::Scripted::called(os::JOB_SUPERVISOR);
    let refused = run_under(
        &supervisor,
        &harness,
        (&claim, effect),
        &restart,
        &mut unanswered,
    )
    .unwrap_err();
    support::left_running_under_systemd(&harness, left, &refused.to_string());
    assert!(supervisor.starts().is_empty());
    assert_eq!(runs(&harness).len(), 1);
}

#[test]
fn a_check_that_needs_more_memory_than_is_left_answers_that_it_waits_for_room_and_leaves_no_job() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.os.set_available(Memory::Known { bytes: 5 * GIB });
    let ask = asked(vec![RunCheck {
        memory_needed: Some(10 * GIB),
        ..check("build", "big-build", SignedDuration::from_mins(30))
    }]);
    let effect = open_session(&harness, &claim, &ask);
    let started = harness.clock.now();
    let (answer, capture) = captured(|| {
        run(
            &harness,
            &claim,
            effect,
            &wait("build", 60),
            &mut Unanswered::new(),
        )
        .unwrap()
    });
    assert_eq!(harness.clock.now(), started + SignedDuration::from_secs(60));
    assert!(
        capture.named(jobs::REFUSED_EVENT).is_empty(),
        "a call that waits out its minute asks more than once and logs no refusal per ask"
    );
    let waits = capture.named(jobs::WAITS_FOR_ROOM_EVENT);
    assert_eq!(waits.len(), 1, "{waits:?}");
    let left = capture.named(jobs::LEFT_WITHOUT_ROOM_EVENT);
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0]["wait"], waits[0]["wait"]);
    assert_eq!(left[0]["waited_ms"], "60000");
    assert_eq!(
        left[0]["why"],
        lane::no_room_within(SignedDuration::from_secs(60))
    );
    let words = answer.in_words();
    assert!(
        words.starts_with(
            "the check build has not started: no room: it needs 10.0 GiB free, and 2.0 GiB is left"
        ),
        "{words}"
    );
    assert!(
        words.ends_with("A check that is also in the gate is run there after you submit, where waiting costs this session nothing."),
        "{words}"
    );
    assert!(runs(&harness).is_empty());
    assert!(harness.os.starts().is_empty());
}

#[test]
fn a_session_that_calls_again_for_a_check_still_goes_before_one_that_asked_after_its_first_call() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let limits = harness.dir.path().join(LIMITS);
    std::fs::write(&limits, "[slots]\nheavy = 1\n").unwrap();
    let running = Observed::Running {
        pid: 9,
        memory_in_use: None,
    };
    harness.check_ends("sleeper", vec![running]);
    harness.check_ends("full-suite", vec![exited(0)]);
    let ask = asked(vec![RunCheck {
        slots: vec![String::from("heavy")],
        ..check("suite", "full-suite", SignedDuration::from_mins(30))
    }]);
    let effect = open_session(&harness, &claim, &ask);
    let calls = || {
        run(
            &harness,
            &claim,
            effect,
            &wait("suite", 60),
            &mut Unanswered::new(),
        )
        .unwrap()
    };
    let mut store = harness.store();
    let mut lane = Jobs::new(&mut store, &*harness.os).with_policy(Policy {
        machine_file: Some(limits),
        ..Policy::default()
    });
    let heavy = Request {
        slots: vec![String::from("heavy")],
        ..sleeper_request(&harness, None, harness.dir.path())
    };
    let holder = lane.launch(&heavy, "lane", harness.clock.now()).unwrap();
    let first = calls();
    assert!(
        matches!(first, CheckRun::WaitingForRoom { .. }),
        "{first:?}"
    );
    let mut later = WaitForRoom::new();
    lane.launch_or_wait(&heavy, "lane", &mut later, harness.clock.now())
        .unwrap_err();
    harness.clock.advance(SignedDuration::from_secs(20));
    harness.os.set(&holder.name, exited(0));
    let second = calls();
    assert!(matches!(second, CheckRun::Ended { .. }), "{second:?}");
    lane.launch_or_wait(&heavy, "lane", &mut later, harness.clock.now())
        .unwrap();
}

#[test]
fn a_call_that_waits_for_room_joins_the_run_another_call_of_its_session_began_meanwhile() {
    let harness = Arc::new(Harness::new());
    let claim = harness.claim("fix the greeting");
    harness.os.set_available(Memory::Known { bytes: 5 * GIB });
    harness.check_ends(
        "big-build",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    let effect = open_session(
        &harness,
        &claim,
        &asked(vec![RunCheck {
            memory_needed: Some(10 * GIB),
            ..check("build", "big-build", SignedDuration::from_mins(30))
        }]),
    );
    let mut unanswered = Unanswered::new();
    let other_call = Mutex::new(Some((claim.clone(), unanswered.clone())));
    let hooked = Arc::downgrade(&harness);
    harness.clock.on_sleep(move |_| {
        let (Some(harness), Some((claim, mut unanswered))) =
            (hooked.upgrade(), other_call.lock().unwrap().take())
        else {
            return;
        };
        harness.os.set_available(Memory::Known { bytes: 64 * GIB });
        let begun = run(&harness, &claim, effect, &wait("build", 0), &mut unanswered).unwrap();
        assert!(matches!(begun, CheckRun::Running { .. }), "{begun:?}");
    });
    let joined = run(
        &harness,
        &claim,
        effect,
        &wait("build", 120),
        &mut unanswered,
    )
    .unwrap();
    let began = runs(&harness);
    assert_eq!(began.len(), 1, "{began:?}");
    assert!(
        matches!(joined, CheckRun::Running { job, .. } if job == began[0].id),
        "{joined:?}"
    );
}

#[test]
fn a_check_asked_for_with_no_wait_is_refused_once_and_is_no_wait_for_room() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.os.set_available(Memory::Known { bytes: 5 * GIB });
    let ask = asked(vec![RunCheck {
        memory_needed: Some(10 * GIB),
        ..check("build", "big-build", SignedDuration::from_mins(30))
    }]);
    let effect = open_session(&harness, &claim, &ask);
    let (answer, capture) = captured(|| {
        run(
            &harness,
            &claim,
            effect,
            &wait("build", 0),
            &mut Unanswered::new(),
        )
        .unwrap()
    });
    assert!(
        answer
            .in_words()
            .starts_with("the check build has not started: no room: "),
        "{}",
        answer.in_words()
    );
    assert_eq!(capture.named(jobs::REFUSED_EVENT).len(), 1);
    assert!(capture.named(jobs::WAITS_FOR_ROOM_EVENT).is_empty());
    assert!(capture.named(jobs::LEFT_WITHOUT_ROOM_EVENT).is_empty());
    assert!(runs(&harness).is_empty());
}

#[test]
fn a_run_past_its_limit_during_a_call_is_stopped_and_fails_as_past_its_limit() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.check_ends(
        "slow-tests",
        vec![Observed::Running {
            pid: 7,
            memory_in_use: None,
        }],
    );
    harness.os.on_stop(|_| Some(Observed::Absent));
    let ask = asked(vec![check(
        "tests",
        "slow-tests",
        SignedDuration::from_mins(1),
    )]);
    let effect = open_session(&harness, &claim, &ask);
    let answer = run(
        &harness,
        &claim,
        effect,
        &wait("tests", 540),
        &mut Unanswered::new(),
    )
    .unwrap();
    assert!(
        answer
            .in_words()
            .starts_with("the check tests failed: ran past its limit of 1m."),
        "{}",
        answer.in_words()
    );
    let job = runs(&harness)[0].clone();
    assert_eq!(stop_notes(&harness, &job), ["ran past its limit of 1m"]);
}

#[test]
fn a_call_after_the_session_step_ended_is_refused_and_starts_nothing() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let ask = asked(vec![check(
        "tests",
        "long-tests",
        SignedDuration::from_mins(30),
    )]);
    let effect = open_session(&harness, &claim, &ask);
    harness
        .sql()
        .execute(
            "UPDATE effect SET result = '{}', ended_at = 0 WHERE id = ?1",
            [effect],
        )
        .unwrap();
    let refused = run(
        &harness,
        &claim,
        effect,
        &wait("tests", 0),
        &mut Unanswered::new(),
    );
    assert!(matches!(refused, Err(Error::MovedOn)), "{refused:?}");
    assert!(harness.os.starts().is_empty());
}

fn checked_out(harness: &Harness, claim: &Claim) -> std::path::PathBuf {
    let tree = work_tree(&harness.state_dir, claim.unit.id, claim.attempt);
    let path = tree.to_string_lossy();
    support::git(
        &harness.root,
        &["worktree", "add", "-q", "--detach", &path, "HEAD"],
    );
    tree
}

const BROKEN: &str = "broken.txt";
const STOPPED: &str = "stopped.txt";

struct Tried {
    harness: Harness,
    ask: Ask,
}

impl Tried {
    fn new() -> Tried {
        let harness = Harness::new();
        harness.check_does("suite", |spec| {
            let outside = |file: &str| spec.dir.with_file_name(file).exists();
            vec![if outside(STOPPED) {
                support::ended(os::How::Signaled { signal: 9 })
            } else {
                exited(i32::from(outside(BROKEN)))
            }]
        });
        let ask = asked(vec![check("tests", "suite", SignedDuration::from_mins(30))]);
        Tried { harness, ask }
    }

    fn session(&self, title: &str) -> (Claim, i64, std::path::PathBuf) {
        let claim = self.harness.claim(title);
        let tree = checked_out(&self.harness, &claim);
        let effect = open_session(&self.harness, &claim, &self.ask);
        (claim, effect, tree)
    }

    fn calls(
        &self,
        (claim, effect, _): &(Claim, i64, std::path::PathBuf),
        restart: bool,
    ) -> CheckRun {
        self.harness.clock.advance(SignedDuration::from_secs(1));
        let ask = RunAsk {
            restart: if restart {
                lane::Restart::Always
            } else {
                lane::Restart::WhenFilesChanged
            },
            ..wait("tests", 540)
        };
        run(&self.harness, claim, *effect, &ask, &mut Unanswered::new()).unwrap()
    }

    fn gate_step_ended(&self, claim: &Claim, command: &str, tree: &str, verdict: &str) {
        self.harness.clock.advance(SignedDuration::from_secs(1));
        let input = serde_json::json!({ "name": "tests", "command": [command], "commit": "c1" });
        let result =
            serde_json::json!({ "check": "tests", "tree": tree, "verdict": verdict, "job": 77 });
        let sql = self.harness.sql();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             SELECT ?1, ?2, COALESCE(MAX(seq) + 1, 0), 'check', ?3, 0 FROM effect WHERE unit = ?1 AND attempt = ?2",
            rusqlite::params![claim.unit.id.0, claim.attempt, input.to_string()],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = ?1, ended_at = ?2 WHERE id = ?3",
            rusqlite::params![
                result.to_string(),
                self.harness.clock.now().as_millisecond(),
                sql.last_insert_rowid()
            ],
        )
        .unwrap();
    }

    fn jobs(&self) -> usize {
        starts_of(&self.harness, "suite").len()
    }
}

#[test]
fn a_check_that_passed_on_these_files_is_not_run_again_unless_asked_to_restart() {
    let tried = Tried::new();
    let first = tried.session("fix the greeting");
    let passed = tried.calls(&first, false);
    assert_eq!(passed.verdict(), "pass", "{passed:?}");
    let job = runs(&tried.harness)[0].id;
    let second = tried.session("fix the farewell");
    for session in [&first, &second] {
        let (again, capture) = captured(|| tried.calls(session, false));
        assert!(
            matches!(&again, CheckRun::AlreadyPassed { earlier, .. } if earlier.unit == Some(first.0.unit.id) && earlier.job == Some(job)),
            "a pass by any unit on the same files answers and names its run: {again:?}"
        );
        assert!(
            again.in_words().contains("with restart"),
            "{}",
            again.in_words()
        );
        let logged = capture.named("check.tried");
        assert_eq!(
            logged[0].get("verdict").map(String::as_str),
            Some("already_passed")
        );
        assert_eq!(logged[0].get("job"), Some(&job.0.to_string()));
    }
    assert_eq!(tried.jobs(), 1);
    assert_eq!(tried.calls(&second, true).verdict(), "pass");
    assert_eq!(tried.jobs(), 2, "restart runs it anyway");
}

#[test]
fn an_edit_or_a_failure_or_no_verdict_on_these_files_leaves_the_check_to_run() {
    let tried = Tried::new();
    let session = tried.session("fix the greeting");
    let tree = session.2.clone();
    assert_eq!(tried.calls(&session, false).verdict(), "pass");
    std::fs::write(tree.join("notes.txt"), "an edit on the commit that passed").unwrap();
    std::fs::write(tree.with_file_name(STOPPED), "").unwrap();
    assert_eq!(tried.calls(&session, false).verdict(), "no_verdict");
    std::fs::remove_file(tree.with_file_name(STOPPED)).unwrap();
    std::fs::write(tree.with_file_name(BROKEN), "").unwrap();
    assert_eq!(tried.calls(&session, false).verdict(), "fail");
    assert_eq!(tried.calls(&session, false).verdict(), "fail");
    std::fs::remove_file(tree.with_file_name(BROKEN)).unwrap();
    assert_eq!(tried.calls(&session, false).verdict(), "pass");
    assert_eq!(tried.calls(&session, false).verdict(), "already_passed");
    std::fs::write(tree.with_file_name(STOPPED), "").unwrap();
    assert_eq!(tried.calls(&session, true).verdict(), "no_verdict");
    assert_eq!(
        tried.calls(&session, false).verdict(),
        "already_passed",
        "a run with no verdict hides no pass"
    );
    std::fs::remove_file(tree.with_file_name(STOPPED)).unwrap();
    std::fs::write(tree.with_file_name(BROKEN), "").unwrap();
    assert_eq!(tried.calls(&session, true).verdict(), "fail");
    assert_eq!(
        tried.calls(&session, false).verdict(),
        "fail",
        "the latest verdict on these files wins"
    );
}

#[test]
fn a_gate_steps_pass_on_these_files_answers_a_session_and_a_later_failure_of_it_does_not() {
    let tried = Tried::new();
    let judged = tried.harness.claim("landed earlier");
    let session = tried.session("fix the greeting");
    let files = support::git(&session.2, &["rev-parse", "HEAD^{tree}"]);
    tried.gate_step_ended(&judged, "another suite", &files, "pass");
    tried.gate_step_ended(&judged, "suite", "other files", "pass");
    assert_eq!(tried.calls(&session, false).verdict(), "pass");
    tried.gate_step_ended(&judged, "suite", &files, "fail");
    assert_eq!(tried.calls(&session, false).verdict(), "pass");
    assert_eq!(tried.jobs(), 2);
    tried.gate_step_ended(&judged, "suite", &files, "pass");
    let answer = tried.calls(&session, false);
    assert!(
        matches!(&answer, CheckRun::AlreadyPassed { earlier, .. } if earlier.unit == Some(judged.unit.id) && earlier.job == Some(jobs::JobId(77))),
        "{answer:?}"
    );
    assert_eq!(tried.jobs(), 2);
}

fn session_with_submodules(tried: &Tried) -> (Claim, i64, std::path::PathBuf) {
    let session = tried.session("fix the greeting");
    support::commit_nested_submodules(&session.2, tried.harness.dir.path());
    session
}

#[test]
fn an_edit_or_a_new_file_in_a_submodule_or_in_one_of_its_own_makes_the_check_run_until_undone() {
    let tried = Tried::new();
    let session = session_with_submodules(&tried);
    assert_eq!(tried.calls(&session, false).verdict(), "pass");
    assert_eq!(tried.calls(&session, false).verdict(), "already_passed");
    for (at, name) in [
        (support::SUBMODULE, support::IN_EACH_SUBMODULE),
        (support::SUBMODULE, "new.txt"),
        (support::SUBMODULE_IN_IT, support::IN_EACH_SUBMODULE),
        (support::SUBMODULE_IN_IT, "new.txt"),
    ] {
        let file = session.2.join(at).join(name);
        let before = std::fs::read(&file).ok();
        std::fs::write(&file, "an edit no commit holds").unwrap();
        assert_eq!(
            tried.calls(&session, false).verdict(),
            "pass",
            "{at}/{name}"
        );
        assert_eq!(
            tried.calls(&session, false).verdict(),
            "already_passed",
            "{at}/{name}"
        );
        match before {
            Some(before) => std::fs::write(&file, before).unwrap(),
            None => std::fs::remove_file(&file).unwrap(),
        }
        assert_eq!(
            tried.calls(&session, false).verdict(),
            "already_passed",
            "{at}/{name} undone"
        );
    }
    assert_eq!(tried.jobs(), 5);
}

#[test]
fn a_pass_with_a_submodule_checked_out_does_not_answer_where_it_is_not() {
    let tried = Tried::new();
    let session = session_with_submodules(&tried);
    assert_eq!(tried.calls(&session, false).verdict(), "pass");
    let deinit = ["submodule", "--quiet", "deinit", "-f", support::SUBMODULE];
    support::git(&session.2, &deinit);
    assert_eq!(tried.calls(&session, false).verdict(), "pass");
    assert_eq!(tried.calls(&session, false).verdict(), "already_passed");
    support::check_out_submodules(&session.2);
    assert_eq!(tried.calls(&session, false).verdict(), "already_passed");
    assert_eq!(tried.jobs(), 2);
}

#[test]
fn a_gate_steps_pass_that_does_not_say_which_submodules_were_checked_out_answers_no_session() {
    let tried = Tried::new();
    let judged = tried.harness.claim("landed earlier");
    let session = session_with_submodules(&tried);
    let files = support::git(&session.2, &["rev-parse", "HEAD^{tree}"]);
    tried.gate_step_ended(&judged, "suite", &files, "pass");
    assert_eq!(tried.calls(&session, false).verdict(), "pass");
    assert_eq!(tried.calls(&session, false).verdict(), "already_passed");
    tried.gate_step_ended(&judged, "suite", &files, "fail");
    assert_eq!(
        tried.calls(&session, false).verdict(),
        "pass",
        "a failure that may be on these files makes the check run"
    );
    assert_eq!(tried.jobs(), 2);
}

#[test]
fn a_submodule_that_cannot_be_read_makes_the_check_run_each_time() {
    let tried = Tried::new();
    let session = session_with_submodules(&tried);
    assert_eq!(tried.calls(&session, false).verdict(), "pass");
    let repository = session.2.join(support::SUBMODULE).join(".git");
    std::fs::write(repository, "gitdir: ../gone\n").unwrap();
    for jobs in [2, 3] {
        let (answer, capture) = captured(|| tried.calls(&session, false));
        assert_eq!(answer.verdict(), "pass", "{answer:?}");
        assert_eq!(tried.jobs(), jobs);
        assert_eq!(capture.named("check.tree_unread").len(), 1);
    }
}

#[test]
fn a_repository_without_submodules_is_read_with_three_git_commands_each_time() {
    let tried = Tried::new();
    let session = tried.session("fix the greeting");
    let args_of_each_git = |restart: bool| -> Vec<String> {
        let (answer, capture) = captured(|| tried.calls(&session, restart));
        assert_eq!(answer.verdict(), "pass");
        capture
            .named("git.run")
            .into_iter()
            .map(|fields| fields["args"].clone())
            .collect()
    };
    let to_read_the_files = [
        "rev-parse --path-format=absolute --show-object-format --git-path index",
        "add -A -- :(top,glob,exclude)**/.DS_Store :(top,glob,exclude)**/._?*",
        "write-tree",
    ];
    let each_time = [to_read_the_files, to_read_the_files].concat();
    assert_eq!(args_of_each_git(false), each_time);
    support::git(&session.2, &["update-index", "--split-index"]);
    assert_eq!(args_of_each_git(true), each_time, "a split index");
    support::git(&session.2, &["config", "core.splitIndex", "true"]);
    assert_eq!(args_of_each_git(true), each_time, "always split");
}

type Act = Box<dyn Fn(&Harness, &Claim, i64, &mut Unanswered) + Send + Sync>;

struct Timeline {
    at_minute: Vec<(i64, Act)>,
}

fn session_with_runs(
    plan: SessionPlan,
    submit_grace: SignedDuration,
    timeline: Timeline,
) -> (Said, Arc<Harness>) {
    let harness = Arc::new(Harness::new());
    let claim = harness.claim("fix the greeting");
    harness.plan(plan);
    harness.check_ends(
        "long-tests",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    harness.os.on_stop(|_| Some(Observed::Absent));
    let start = harness.clock.now();
    let hooked = Arc::downgrade(&harness);
    let hooked_claim = claim.clone();
    let unanswered = Mutex::new(Unanswered::new());
    harness.clock.on_sleep(move |now| {
        let Some(harness) = hooked.upgrade() else {
            return;
        };
        let minute = now.duration_since(start).as_mins();
        for (at, act) in &timeline.at_minute {
            if *at == minute {
                let effect: i64 = harness
                    .sql()
                    .query_row(
                        "SELECT id FROM effect WHERE kind = 'session' ORDER BY id DESC LIMIT 1",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap();
                act(
                    &harness,
                    &hooked_claim,
                    effect,
                    &mut unanswered.lock().unwrap(),
                );
            }
        }
    });
    let said = {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.poll = SignedDuration::from_mins(1);
        setup.settings.submit_grace = submit_grace;
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        cx.session(
            &workspace,
            &asked(vec![check(
                "tests",
                "long-tests",
                SignedDuration::from_mins(5),
            )]),
        )
        .unwrap()
    };
    harness.clock.clear_on_sleep();
    (said, harness)
}

fn ask_now(answers: &Arc<Mutex<Vec<CheckRun>>>) -> Act {
    let answers = answers.clone();
    Box::new(move |harness, claim, effect, unanswered| {
        let answer = run(harness, claim, effect, &wait("tests", 0), unanswered).unwrap();
        answers.lock().unwrap().push(answer);
    })
}

fn session_ends(harness: &Harness, _: &Claim, _: i64, _: &mut Unanswered) {
    let session = starts_of(harness, "claude")[0].name.clone();
    harness.os.set(&session, exited(0));
}

#[test]
fn the_lane_stops_a_run_past_its_limit_which_then_reads_as_past_its_limit_and_stops_the_rest_when_the_session_ends()
 {
    let answers = Arc::new(Mutex::new(Vec::new()));
    let timeline = Timeline {
        at_minute: vec![
            (1, ask_now(&answers)),
            (10, ask_now(&answers)),
            (12, ask_now(&answers)),
            (15, Box::new(session_ends)),
        ],
    };
    let (said, harness) = session_with_runs(
        SessionPlan::ends(vec![Observed::Running {
            pid: 4,
            memory_in_use: None,
        }]),
        SignedDuration::from_mins(60),
        timeline,
    );
    assert_eq!(said, Said::Silent);
    let answers = answers.lock().unwrap();
    assert!(
        matches!(answers[0], CheckRun::Running { .. }),
        "{:?}",
        answers[0]
    );
    assert!(
        answers[1]
            .in_words()
            .starts_with("the check tests failed: ran past its limit of 5m."),
        "{}",
        answers[1].in_words()
    );
    assert!(
        matches!(answers[2], CheckRun::Running { .. }),
        "{:?}",
        answers[2]
    );
    let jobs: Vec<Job> = runs(&harness)
        .into_iter()
        .filter(|job| job.tag.as_deref().and_then(CheckRunTag::parse).is_some())
        .collect();
    assert_eq!(jobs.len(), 2);
    assert_eq!(stop_notes(&harness, &jobs[0]), ["ran past its limit of 5m"]);
    assert_eq!(stop_notes(&harness, &jobs[1]), [SESSION_ENDED]);
}

#[test]
fn a_session_stopped_after_it_submitted_has_its_runs_stopped_with_it() {
    let answers = Arc::new(Mutex::new(Vec::new()));
    let timeline = Timeline {
        at_minute: vec![(1, ask_now(&answers))],
    };
    let (said, harness) = session_with_runs(
        SessionPlan {
            submits: vec![(Submitted::HandsBack, String::from("later"))],
            then: vec![Observed::Running {
                pid: 4,
                memory_in_use: None,
            }],
            ..SessionPlan::default()
        },
        SignedDuration::from_mins(3),
        timeline,
    );
    assert!(matches!(said, Said::HandsBack { .. }), "{said:?}");
    let run = runs(&harness)
        .into_iter()
        .find(|job| job.tag.as_deref().and_then(CheckRunTag::parse).is_some())
        .unwrap();
    assert_eq!(stop_notes(&harness, &run), [SESSION_SUBMITTED]);
}

fn sleeper_request(harness: &Harness, tag: Option<&str>, dir: &std::path::Path) -> Request {
    let request = Request {
        merge_check: false,
        sandbox: None,
        command: vec![String::from("sleeper")],
        dir: dir.to_path_buf(),
        env: BTreeMap::new(),
        output_dir: harness.state_dir.join("jobs"),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: Duration::from_secs(1),
        time_limit: None,
        tag: tag.map(str::to_owned),
    };
    std::fs::create_dir_all(&request.output_dir).unwrap();
    request
}

fn sleeper(harness: &Harness, tag: &str, dir: &std::path::Path) -> Job {
    let mut store = harness.store();
    let request = sleeper_request(harness, Some(tag), dir);
    Jobs::new(&mut store, &*harness.os)
        .launch(&request, "session", harness.clock.now())
        .unwrap()
}

#[test]
fn tidy_stops_a_run_whose_session_step_ended_and_keeps_one_whose_session_is_open() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.check_ends(
        "sleeper",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    harness.os.on_stop(|_| Some(Observed::Absent));
    let ask = asked(Vec::new());
    let ended = open_session(&harness, &claim, &ask);
    harness
        .sql()
        .execute(
            "UPDATE effect SET result = '{}', ended_at = 0 WHERE id = ?1",
            [ended],
        )
        .unwrap();
    let open = open_session(&harness, &claim, &ask);
    let tree = harness.state_dir.join("elsewhere");
    let of_ended = sleeper(&harness, &format!("t1.a1.e{ended}.c0.r1"), &tree);
    let of_open = sleeper(&harness, &format!("t1.a1.e{open}.c0.r1"), &tree);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let tidied = lane::tidy(&mut setup).unwrap();
    assert_eq!(tidied.stopped, vec![of_ended.id]);
    assert_eq!(stop_notes(&harness, &of_ended), [SESSION_ENDED]);
    assert!(stop_notes(&harness, &of_open).is_empty());
}

#[test]
fn tidy_keeps_the_place_of_a_check_whose_session_opened_after_tidy_read_the_sessions() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.check_ends(
        "sleeper",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    let ask = asked(Vec::new());
    let make_place = |effect: i64| {
        let run = CheckRunTag::of_check(claim.unit.id, claim.attempt, effect, 0);
        let keyed = harness.state_dir.join(lane::KEYED_DIR);
        let place = keyed.join(format!("session-{run}"));
        std::fs::create_dir_all(&place).unwrap();
        place
    };
    let ended = open_session(&harness, &claim, &ask);
    harness
        .sql()
        .execute(
            "UPDATE effect SET result = '{}', ended_at = 0 WHERE id = ?1",
            [ended],
        )
        .unwrap();
    let of_ended = make_place(ended);
    let elsewhere = harness.state_dir.join("elsewhere");
    sleeper(&harness, &format!("t1.a1.e{ended}.c0.r1"), &elsewhere);
    let of_open = std::cell::OnceCell::new();
    let tidied = support::tidy_with_a_job_to_stop_while(&harness, || {
        let open = open_session(&harness, &claim, &ask);
        of_open.set(make_place(open)).unwrap();
    });
    assert!(
        of_open.get().unwrap().is_dir(),
        "read the sessions again before removing a place: {tidied:?}"
    );
    assert_eq!(tidied.removed, [of_ended]);
}

#[test]
fn tidy_stops_a_run_whose_claim_ended_and_leaves_its_dirty_tree_while_the_run_is_still_going() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.check_ends(
        "sleeper",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    harness.os.on_stop(|_| None);
    let tree = {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        Cx::new(&mut setup, &claim).workspace().unwrap().path
    };
    let effect = open_session(&harness, &claim, &asked(Vec::new()));
    std::fs::write(tree.join("half-done.txt"), "work in progress").unwrap();
    let job = sleeper(&harness, &format!("t1.a1.e{effect}.c0.r1"), &tree);
    harness.clock.advance(SignedDuration::from_mins(31));
    harness.expire();
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let (tidied, capture) = support::captured(|| lane::tidy(&mut setup).unwrap());
    assert_eq!(tidied.stopped, vec![job.id]);
    assert!(tidied.removed.is_empty(), "{tidied:?}");
    assert!(tree.join("half-done.txt").exists());
    assert_eq!(capture.named("tidy.left_for_later").len(), 1);
    assert_eq!(stop_notes(&harness, &job), [lane::CLAIM_NOT_LIVE]);
}

fn lock_of(copy: &std::path::Path) -> std::path::PathBuf {
    let name = copy.file_name().unwrap().to_str().unwrap();
    copy.with_file_name(format!("{name}.lock"))
}

fn copy_of_session(harness: &Harness, effect: i64) -> std::path::PathBuf {
    let state_dir = harness.state_dir.canonicalize().unwrap();
    let copy = state_dir
        .join(lane::UNIT_COPIES_DIR)
        .join(format!("t1.a1.e{effect}.n0193abcd"));
    std::fs::create_dir_all(&copy).unwrap();
    let tree = copy.join("tree");
    support::git(
        &harness.root,
        &["worktree", "add", "--detach", tree.to_str().unwrap()],
    );
    std::fs::write(lock_of(&copy), "").unwrap();
    copy
}

#[test]
fn tidy_keeps_the_copy_of_the_files_whose_session_opened_after_tidy_read_the_sessions() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.check_ends(
        "sleeper",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    let ask = asked(Vec::new());
    let ended = open_session(&harness, &claim, &ask);
    harness
        .sql()
        .execute(
            "UPDATE effect SET result = '{}', ended_at = 0 WHERE id = ?1",
            [ended],
        )
        .unwrap();
    let of_ended = copy_of_session(&harness, ended);
    let elsewhere = harness.state_dir.join("elsewhere");
    sleeper(&harness, &format!("t1.a1.e{ended}.c0.r1"), &elsewhere);
    let of_open = std::cell::OnceCell::new();
    let tidied = support::tidy_with_a_job_to_stop_while(&harness, || {
        let open = open_session(&harness, &claim, &ask);
        of_open.set(copy_of_session(&harness, open)).unwrap();
    });
    assert!(
        of_open.get().unwrap().join("tree").is_dir(),
        "read the sessions again before removing a copy: {tidied:?}"
    );
    assert_eq!(tidied.removed, [of_ended]);
}

#[test]
fn tidy_removes_the_copy_of_the_files_a_closed_session_left_and_keeps_one_of_an_open_session() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let ask = asked(Vec::new());
    let ended = open_session(&harness, &claim, &ask);
    harness
        .sql()
        .execute(
            "UPDATE effect SET result = '{}', ended_at = 0 WHERE id = ?1",
            [ended],
        )
        .unwrap();
    let open = open_session(&harness, &claim, &ask);
    let copy_of = |effect| copy_of_session(&harness, effect);
    let (of_ended, of_open) = (copy_of(ended), copy_of(open));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let tidied = lane::tidy(&mut setup).unwrap();
    assert_eq!(tidied.removed, vec![of_ended.clone()]);
    assert!(!of_ended.exists() && !lock_of(&of_ended).exists());
    assert!(lock_of(&of_open).exists());
    assert!(of_open.join("tree").exists());
    let trees = support::git(&harness.root, &["worktree", "list"]);
    assert!(!trees.contains(of_ended.to_str().unwrap()), "{trees}");
}

#[test]
fn a_failed_check_of_a_unit_is_answered_with_its_compiler_error_before_the_end_of_its_output() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.check_does("fast-tests", |spec| {
        let output = format!(
            "\u{1b}[1;31merror[E0308]\u{1b}[0m: mismatched types\n --> src/lib.rs:3:18\n  |\n3 | made up\n\n{}",
            support::and_more(0..6_000)
        );
        std::fs::write(&spec.output, output).unwrap();
        vec![exited(1)]
    });
    let ask = asked(vec![check(
        "tests",
        "fast-tests",
        SignedDuration::from_mins(5),
    )]);
    let effect = open_session(&harness, &claim, &ask);
    let answer = run(
        &harness,
        &claim,
        effect,
        &wait("tests", 540),
        &mut Unanswered::new(),
    )
    .unwrap();
    let words = answer.in_words();
    assert!(
        words.starts_with("the check tests failed: exit 1."),
        "{words}"
    );
    assert!(
        words.contains(
            "\nThe output shows 1 failure:\n- error[E0308]: mismatched types at src/lib.rs:3\n    3 | made up\nThe output ends:\n"
        ),
        "{words}"
    );
    assert!(words.ends_with("and more\n"), "{words}");
}

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;

use jiff::SignedDuration;
use lane::{Began, CheckRunner, JobStart, OwnerScope, Run, StoppedOrLeft};
use machines::Machine;
use os::Observed;
use support::owner_session::{
    FAILURES_BEHIND_CODE_0, GATE, OwnerSession, PANICS_OF_A_PASSING_TEST, RUNNING,
};
use support::{Harness, exited, run_check};

const THREAD: &str = "t3-thread-mcp:launch:0193b3c4";

fn serve() -> Run {
    Run {
        name: String::from("serve"),
        command: vec![String::from("serve")],
        time_limit: SignedDuration::from_mins(30),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
    }
}

fn server(harness: &Harness, holds_the_lock: bool) -> OwnerScope {
    OwnerScope::new(
        harness.root.clone(),
        vec![serve()],
        holds_the_lock.then(|| String::from(THREAD)),
    )
}

fn with_runner<T>(harness: &Harness, work: impl FnOnce(&mut CheckRunner<'_>) -> T) -> T {
    let mut store = harness.store();
    let env = BTreeMap::new();
    let mut runner = CheckRunner {
        inside_hold: None,
        store: &mut store,
        os: &*harness.os,
        clock: &*harness.clock,
        state_dir: &harness.state_dir,
        passed_env: &env,
        memory_reserve: 0,
        slot_limits: const { &std::collections::BTreeMap::new() },
        machine_file: None,
        stop_timeout: std::time::Duration::from_secs(10),
        poll: SignedDuration::from_secs(1),
        room_poll: SignedDuration::from_secs(1),
        prepare: None,
        max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
    };
    work(&mut runner)
}

fn start(harness: &Harness, scope: &OwnerScope) -> (jobs::JobId, bool) {
    match with_runner(harness, |runner| {
        scope
            .start_job(
                runner,
                "serve",
                SignedDuration::ZERO,
                &mut lane::Unanswered::new(),
            )
            .unwrap()
    }) {
        JobStart::Started { job, began, .. } => (job, matches!(began, Began::Before { .. })),
        other => panic!("{other:?}"),
    }
}

fn reaches(harness: &Harness, scope: &OwnerScope, job: jobs::JobId) -> bool {
    with_runner(harness, |runner| {
        scope
            .job(
                runner,
                job,
                SignedDuration::ZERO,
                &mut lane::Unanswered::new(),
            )
            .is_ok()
    })
}

#[test]
fn start_job_refuses_low_disk_even_without_a_memory_need_or_slot() {
    let harness = Harness::new();
    let scope = server(&harness, true);
    harness.check_ends(
        "serve",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    harness.os.set_disk(Ok(os::Disk {
        free: 9 << 30,
        total: 500 << 30,
    }));
    for budget in [SignedDuration::ZERO, lane::DEFAULT_CHECK_WAIT] {
        let refused = with_runner(&harness, |runner| {
            scope
                .start_job(runner, "serve", budget, &mut lane::Unanswered::new())
                .unwrap_err()
        });
        let words = refused.to_string();
        assert!(
            words.contains("9.0 GiB free")
                && words.contains("10.0 GiB")
                && !words.contains("memory"),
            "name the disk shortage: {words}"
        );
        assert_eq!(
            lane::Clock::awake(&*harness.clock),
            SignedDuration::ZERO,
            "tell the session at once"
        );
        assert!(
            harness.os.starts().is_empty(),
            "refuse before starting the job"
        );
    }
    assert!(
        harness
            .os
            .calls()
            .contains(&test_services::Call::Disk(harness.state_dir.clone()))
    );
}

#[test]
fn a_server_that_took_over_reaches_and_stops_the_jobs_of_those_before_it_without_the_sessions_lock()
{
    let harness = Harness::new();
    harness.check_ends(
        "serve",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    harness.os.on_stop(|_| Some(Observed::Absent));
    let first = server(&harness, false);
    let (job, _) = start(&harness, &first);
    let stranger = server(&harness, false);
    assert!(!reaches(&harness, &stranger, job));
    let next = server(&harness, false).taking_over_from(vec![first.server]);
    assert!(reaches(&harness, &next, job));
    assert_eq!(
        start(&harness, &next),
        (job, true),
        "not started a second time"
    );
    let stopped = with_runner(&harness, |runner| next.stop_started(runner).unwrap());
    assert_eq!(stopped, [job]);
}

#[test]
fn the_server_that_holds_the_sessions_lock_reaches_and_stops_the_jobs_an_earlier_server_of_it_started()
 {
    let harness = Harness::new();
    harness.check_ends(
        "serve",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    harness.os.on_stop(|_| Some(Observed::Absent));
    let first = server(&harness, true);
    let (job, _) = start(&harness, &first);
    let replaced = server(&harness, true);
    assert_ne!(first.server, replaced.server);
    assert!(reaches(&harness, &replaced, job));
    assert_eq!(
        start(&harness, &replaced),
        (job, true),
        "a start under the same name finds the job running, and starts no second copy"
    );
    let inside_the_thread = server(&harness, false);
    assert!(
        !reaches(&harness, &inside_the_thread, job),
        "a claude -p inside the thread holds no lock and cannot reach the thread's jobs"
    );
    assert!(
        with_runner(&harness, |runner| inside_the_thread
            .stop_started(runner)
            .unwrap())
        .is_empty()
    );
    assert_eq!(
        with_runner(&harness, |runner| replaced.stop_started(runner).unwrap()),
        [job],
        "the job ends with the session that took it over"
    );
}

#[test]
fn a_job_started_without_the_sessions_lock_is_never_taken_over() {
    let harness = Harness::new();
    harness.check_ends(
        "serve",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    let inside_the_thread = server(&harness, false);
    let (job, _) = start(&harness, &inside_the_thread);
    let thread = server(&harness, true);
    assert!(!reaches(&harness, &thread, job));
    assert!(!start(&harness, &thread).1);
    assert!(reaches(&harness, &inside_the_thread, job));
}

#[test]
fn a_job_taken_over_is_matched_to_its_own_offer_when_two_offers_share_a_command() {
    let harness = Harness::new();
    harness.check_ends(
        "serve",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    let offers = vec![
        serve(),
        Run {
            name: String::from("serve long"),
            time_limit: SignedDuration::from_mins(90),
            ..serve()
        },
    ];
    let scope = |offers: &Vec<Run>| {
        OwnerScope::new(
            harness.root.clone(),
            offers.clone(),
            Some(String::from(THREAD)),
        )
    };
    let first = scope(&offers);
    let long = with_runner(&harness, |runner| {
        first
            .start_job(
                runner,
                "serve long",
                SignedDuration::ZERO,
                &mut lane::Unanswered::new(),
            )
            .unwrap()
            .job()
            .unwrap()
    });
    let replaced = scope(&offers);
    let started = |name: &str| match with_runner(&harness, |runner| {
        replaced
            .start_job(
                runner,
                name,
                SignedDuration::ZERO,
                &mut lane::Unanswered::new(),
            )
            .unwrap()
    }) {
        JobStart::Started { job, began, .. } => (job, matches!(began, Began::Before { .. })),
        other => panic!("{other:?}"),
    };
    assert_eq!(started("serve long"), (long, true));
    let (short, already_running) = started("serve");
    assert!(!already_running && short != long);
}

#[test]
fn a_job_on_a_target_is_known_by_the_server_that_takes_it_over_and_another_target_starts_beside_it()
{
    let harness = Harness::new();
    for command in ["serve docs", "serve site"] {
        harness.check_ends(
            command,
            vec![Observed::Running {
                pid: 9,
                memory_in_use: None,
            }],
        );
    }
    let start_on = |scope: &OwnerScope, target: &str| {
        with_runner(&harness, |runner| {
            scope
                .start_job_with(
                    runner,
                    "serve",
                    &[target.to_owned()],
                    SignedDuration::ZERO,
                    &mut lane::Unanswered::new(),
                )
                .unwrap()
        })
    };
    let (docs, log) = support::captured(|| start_on(&server(&harness, true), "docs"));
    let docs = docs.job().unwrap();
    let logged = log.named("job.started_by_owner_session");
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert_eq!(logged[0]["run"], "serve", "the log leaves the target out");
    assert_eq!(logged[0]["span.job_name"], "serve");
    let replaced = server(&harness, true);
    let again = start_on(&replaced, "docs");
    assert!(
        matches!(&again, JobStart::Started { name, job, began: Began::Before { .. }, .. } if name == "serve docs" && *job == docs),
        "{again:?}"
    );
    assert_ne!(start_on(&replaced, "site").job(), Some(docs));
    assert!(reaches(&harness, &replaced, docs));
}

#[test]
fn an_owners_launch_the_service_manager_never_answered_is_not_called_started_and_is_tried_again() {
    let harness = Harness::new();
    harness.check_ends(
        "serve",
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }],
    );
    let scope = server(&harness, true);
    harness.os.unreachable("no answer in 5s");
    let (unanswered, log) = support::captured(|| {
        with_runner(&harness, |runner| {
            scope
                .start_job(
                    runner,
                    "serve",
                    SignedDuration::ZERO,
                    &mut lane::Unanswered::new(),
                )
                .unwrap()
        })
    });
    assert_eq!(
        unanswered,
        JobStart::NotStarted {
            name: String::from("serve"),
            why: String::from(
                "launch_failed: the service manager could not be asked: no answer in 5s"
            ),
        }
    );
    assert!(log.named("job.started_by_owner_session").is_empty());
    harness.os.reachable();
    let ((_, already_running), log) = support::captured(|| start(&harness, &scope));
    assert!(!already_running);
    assert_eq!(log.named("job.started_by_owner_session").len(), 1);
}

fn absent(_: &os::JobName) -> Option<Observed> {
    Some(Observed::Absent)
}

#[test]
fn a_job_that_starts_after_its_server_ended_is_stopped_also_when_it_was_already_taken_for_gone() {
    for seen_by_another in [false, true] {
        let harness = Harness::new();
        harness.check_ends("serve", vec![Observed::Absent]);
        let scope = server(&harness, false);
        let (job, _) = start(&harness, &scope);
        let name = harness.os.starts()[0].name.clone();
        harness.os.on_stop(absent);
        let asked = with_runner(&harness, |runner| scope.stop_started(runner).unwrap());
        assert_eq!(asked, [job], "asked before there is anything to stop");
        if seen_by_another {
            let now = lane::Clock::now(&*harness.clock);
            let gone = jobs::Jobs::new(&mut harness.store(), &*harness.os)
                .observe(job, now)
                .unwrap();
            assert!(gone.state.is_final(), "{gone:?}");
        }
        let before = (harness.os.stops().len(), harness.os.forgets().len());
        let (os, late) = (harness.os.clone(), name.clone());
        harness.clock.on_sleep(move |_| {
            let running = Observed::Running {
                pid: 9,
                memory_in_use: None,
            };
            os.set(&late, running);
        });

        let stopped = with_runner(&harness, |runner| {
            scope
                .stop_what_the_ended_server_still_started(runner)
                .unwrap()
        });

        assert_eq!(stopped, [job], "{seen_by_another}");
        let asked_since = [
            &harness.os.stops()[before.0..],
            &harness.os.forgets()[before.1..],
        ]
        .concat();
        assert!(asked_since.contains(&name), "{seen_by_another}");
    }
}

#[test]
fn a_job_that_was_never_started_is_waited_for_no_longer_than_a_start_can_take() {
    let harness = Harness::new();
    harness.check_ends("serve", vec![Observed::Absent]);
    harness.os.on_stop(absent);
    let scope = server(&harness, false);
    let (job, _) = start(&harness, &scope);
    let stopped = with_runner(&harness, |runner| {
        scope
            .stop_what_the_ended_server_still_started(runner)
            .unwrap()
    });
    assert_eq!(stopped, [job]);
    let waited = lane::Clock::awake(&*harness.clock).unsigned_abs();
    assert!(
        (os::LAUNCH_LIMITS.first_try..os::LAUNCH_LIMITS.total()).contains(&waited),
        "{waited:?}"
    );
}

fn stops_or_leaves(session: &mut OwnerSession<'_>) -> StoppedOrLeft {
    session.with_runner(|scope, runner, _, _| scope.stop_or_leave_started(runner).unwrap())
}

#[test]
fn a_job_already_being_stopped_or_ended_is_not_said_to_be_left_to_others() {
    let harness = Harness::new();
    harness.check_ends(GATE, vec![RUNNING]);
    let [mut first, mut second] = ["claude-session-1", "claude-session-2"]
        .map(|holder| OwnerSession::new(&harness, &harness.root, holder, run_check(GATE, GATE)));
    let job = first.looks().job().unwrap();
    assert_eq!(second.looks().job(), Some(job));
    let left = stops_or_leaves(&mut first);
    assert_eq!((left.stopped, left.left_to_others), (vec![], vec![job]));
    harness.os.on_stop(|_| None);
    let stopped = stops_or_leaves(&mut second);
    assert_eq!(
        (stopped.stopped, stopped.left_to_others),
        (vec![job], vec![])
    );
    assert_eq!(stops_or_leaves(&mut second), StoppedOrLeft::default());
    let name = harness.os.starts()[0].name.clone();
    harness.os.set(&name, exited(0));
    assert_eq!(stops_or_leaves(&mut second), StoppedOrLeft::default());
}

fn job_told_of(output: String, code: i32) -> (String, std::path::PathBuf) {
    let harness = Harness::new();
    harness.check_does("serve", move |spec| {
        std::fs::write(&spec.output, &output).unwrap();
        vec![exited(code)]
    });
    let scope = server(&harness, false);
    let (job, _) = start(&harness, &scope);
    let now = with_runner(&harness, |runner| {
        scope
            .job(
                runner,
                job,
                SignedDuration::from_mins(1),
                &mut lane::Unanswered::new(),
            )
            .unwrap()
    });
    assert_eq!(now.in_words(), now.in_owner_words());
    (now.in_words(), harness.os.starts()[0].output.clone())
}

const A_FAILED_TEST: &str = "running 1 test
test tests::adds_up ... FAILED

failures:

---- tests::adds_up stdout ----

thread 'tests::adds_up' (42) panicked at src/lib.rs:7:9:
one and one made three


failures:
    tests::adds_up

test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out
";

#[test]
fn a_failed_job_is_answered_with_its_panic_however_much_was_printed_after_it() {
    let more = support::and_more(0..6_000);
    for (printed, says) in [
        (
            A_FAILED_TEST,
            "\nThe output shows 1 failure (the test results in it count 1 run):\n- tests::adds_up at src/lib.rs:7\n    one and one made three\nThe output ends:\n",
        ),
        (
            "thread 'main' (42) panicked at src/main.rs:3:5:\nno such port\nnote: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n",
            "\nThe output shows 1 failure:\n- thread 'main' panicked at src/main.rs:3\n    no such port\nThe output ends:\n",
        ),
    ] {
        let (words, output) = job_told_of(format!("{printed}{more}"), 1);
        assert!(words.contains(" failed (exit 1), after "), "{words}");
        assert!(words.contains(output.to_str().unwrap()), "{words}");
        assert!(words.contains(says), "{words}");
        assert!(words.ends_with("and more\n"), "{words}");
    }
    let (words, _) = job_told_of(more.clone(), 1);
    assert!(
        words.ends_with(&format!(
            " Its output ends:\n{}",
            &more[more.len() - 4000..]
        )),
        "{words}"
    );
}

#[test]
fn a_job_that_ended_with_code_0_is_answered_in_a_few_lines_that_say_if_its_output_shows_failures() {
    let more = support::and_more(0..12_000);
    let last = format!(" Its output ends:\n{}", support::and_more(11_995..12_000));
    let (quiet, output) = job_told_of(more.clone(), 0);
    assert!(quiet.contains(" succeeded (exit 0), after "), "{quiet}");
    assert!(quiet.contains(output.to_str().unwrap()), "{quiet}");
    assert!(quiet.ends_with(&last), "{quiet}");
    assert!(!quiet.contains("failure"), "{quiet}");
    assert!(quiet.len() < 1000, "{quiet}");
    let (shows, _) = job_told_of(format!("{A_FAILED_TEST}{more}"), 0);
    assert!(shows.contains(" succeeded (exit 0), after "), "{shows}");
    assert!(
        shows.ends_with(&format!(" Its output shows 1 failure (the test results in it count 1 run), though it ended with code 0.{last}")),
        "{shows}"
    );
    for (printed, said) in FAILURES_BEHIND_CODE_0 {
        let (words, _) = job_told_of(format!("{printed}{more}"), 0);
        assert!(words.contains(" succeeded (exit 0), after "), "{words}");
        assert!(words.ends_with(&format!(" {said}{last}")), "{words}");
    }
    let (words, _) = job_told_of(format!("{}{more}", PANICS_OF_A_PASSING_TEST), 0);
    assert!(!words.contains("shows"), "{words}");
    assert!(words.ends_with(&last), "{words}");
}

#[test]
fn a_sessions_job_started_inside_its_hold_takes_the_held_slot_and_one_started_without_it_waits() {
    let harness = Harness::new();
    let file = harness.state_dir.join("machine.toml");
    std::fs::write(&file, "[slots]\nphone = 1\n").unwrap();
    let phone = || vec![String::from("phone")];
    let scope = OwnerScope::new(
        harness.root.clone(),
        vec![Run {
            slots: phone(),
            ..serve()
        }],
        None,
    );
    let runs = || {
        vec![Observed::Running {
            pid: 9,
            memory_in_use: None,
        }]
    };
    harness.check_ends("serve", runs());
    harness.check_ends("hold", runs());
    let hold = with_runner(&harness, |runner| {
        let request = jobs::Request {
            merge_check: false,
            sandbox: None,
            command: vec![String::from("hold")],
            dir: harness.root.clone(),
            env: BTreeMap::new(),
            output_dir: harness.state_dir.clone(),
            memory_max: None,
            memory_needed: None,
            slots: phone(),
            stop_timeout: std::time::Duration::from_secs(1),
            time_limit: None,
            tag: None,
        };
        let held_for = os::HeldFor {
            pid: 7,
            program: String::from("agent"),
            why: String::from("a test"),
        };
        jobs::Jobs::new(runner.store, runner.os)
            .with_policy(jobs::Policy {
                machine_file: Some(file.clone()),
                ..jobs::Policy::default()
            })
            .taking_slots(jobs::TakesSlots::Holding(held_for))
            .launch(&request, "test", runner.clock.now())
            .unwrap()
            .id
    });
    let starts = |inside_hold| {
        with_runner(&harness, |runner| {
            runner.inside_hold = inside_hold;
            let mut own = CheckRunner {
                machine_file: Some(&file),
                store: &mut *runner.store,
                ..*runner
            };
            let wait = SignedDuration::ZERO;
            scope
                .start_job(&mut own, "serve", wait, &mut lane::Unanswered::new())
                .unwrap()
        })
    };
    let alone = starts(None);
    assert!(!matches!(alone, JobStart::Started { .. }), "{alone:?}");
    let inside = starts(Some(hold));
    assert!(matches!(inside, JobStart::Started { .. }), "{inside:?}");
}

const LOAD: &str = "load";
const PLAIN: &str = "serve";

fn load() -> Run {
    Run {
        name: String::from(LOAD),
        command: vec![String::from(LOAD)],
        ..serve()
    }
}

fn session_in(checkout: &std::path::Path, session: &str, runs: Vec<Run>) -> OwnerScope {
    OwnerScope::new(checkout.to_path_buf(), runs, Some(session.to_owned()))
        .with_jobs_of_the_checkout([String::from(LOAD)].into())
}

fn session_here(harness: &Harness, session: &str) -> OwnerScope {
    session_in(&harness.root, session, vec![serve(), load()])
}

fn starts(harness: &Harness, scope: &OwnerScope, name: &str, more: &[&str]) -> JobStart {
    let more: Vec<String> = more.iter().map(|arg| String::from(*arg)).collect();
    with_runner(harness, |runner| {
        scope
            .start_job_with(
                runner,
                name,
                &more,
                SignedDuration::ZERO,
                &mut lane::Unanswered::new(),
            )
            .unwrap()
    })
}

fn found(harness: &Harness, scope: &OwnerScope, name: &str) -> Vec<(String, jobs::JobId)> {
    let found = scope.latest_of_the_checkout_as(&harness.store(), name);
    found.unwrap().into_iter().collect()
}

fn told(harness: &Harness, scope: &OwnerScope, job: jobs::JobId) -> String {
    with_runner(harness, |runner| {
        let unanswered = &mut lane::Unanswered::new();
        scope
            .job(runner, job, SignedDuration::ZERO, unanswered)
            .unwrap()
            .in_owner_words()
    })
}

fn that_runs_both() -> Harness {
    let harness = Harness::new();
    for command in [PLAIN, LOAD, "load one", "load two"] {
        harness.check_ends(command, vec![support::owner_session::RUNNING]);
    }
    harness.os.on_stop(absent);
    harness
}

#[test]
fn a_job_of_the_checkout_outlives_its_session_and_another_finds_it_while_a_plain_one_is_stopped() {
    let harness = that_runs_both();
    let first = session_here(&harness, "claude-session-1");
    let plain = starts(&harness, &first, PLAIN, &[]).job().unwrap();
    let started = starts(&harness, &first, LOAD, &[]);
    let kept = started.job().unwrap();
    let said = started.in_owner_words("wait");
    assert!(
        said.contains("runs on after this session ends") && !said.contains("is stopped when"),
        "{said}"
    );
    let stopped = with_runner(&harness, |runner| {
        let stopped = first.stop_started(runner).unwrap();
        first
            .stop_what_the_ended_server_still_started(runner)
            .unwrap();
        stopped
    });
    assert_eq!(stopped, [plain]);

    let second = session_here(&harness, "claude-session-2");
    assert_eq!(found(&harness, &second, LOAD), [(String::from(LOAD), kept)]);
    assert_eq!(found(&harness, &second, PLAIN), []);
    let now = told(&harness, &second, kept);
    assert!(
        now.starts_with("the job load (job ") && now.contains("runs on after this session ends"),
        "{now}"
    );
    let running = with_runner(&harness, |runner| second.running(runner).unwrap());
    assert_eq!(running, [], "a job another session started wakes this one");
    let again = starts(&harness, &second, LOAD, &[]);
    assert_eq!(again.job(), Some(kept));
    assert!(
        again
            .in_owner_words("wait")
            .starts_with("not started again"),
        "{again:?}"
    );
    assert_eq!(harness.os.starts().len(), 2);
}

#[test]
fn a_job_of_the_checkout_is_found_by_its_name_after_its_command_changed_or_it_is_offered_no_more() {
    let harness = that_runs_both();
    let first = session_here(&harness, "claude-session-1");
    let kept = starts(&harness, &first, LOAD, &[]).job().unwrap();
    let changed = Run {
        command: vec![String::from("load"), String::from("--faster")],
        ..load()
    };
    let second = session_in(&harness.root, "claude-session-2", vec![changed, serve()]);
    assert_eq!(starts(&harness, &second, LOAD, &[]).job(), Some(kept));
    let without = session_in(&harness.root, "claude-session-3", vec![serve()]);
    assert_eq!(found(&harness, &without, LOAD).len(), 1);
    assert!(told(&harness, &without, kept).starts_with("the job load (job "));
}

#[test]
fn a_session_in_another_work_tree_has_a_job_of_the_checkout_of_its_own() {
    let harness = that_runs_both();
    let tree = tempfile::tempdir().unwrap();
    let here = session_here(&harness, "claude-session-1");
    let job = starts(&harness, &here, LOAD, &[]).job().unwrap();
    for session in ["claude-session-1", "claude-session-2"] {
        let there = session_in(tree.path(), session, vec![serve(), load()]);
        assert_eq!(found(&harness, &there, LOAD), []);
        assert!(!reaches(&harness, &there, job));
    }
    let there = session_in(tree.path(), "claude-session-2", vec![serve(), load()]);
    let own = starts(&harness, &there, LOAD, &[]).job().unwrap();
    assert_ne!(own, job);
    assert_eq!(found(&harness, &there, LOAD)[0].1, own);
    assert_eq!(found(&harness, &here, LOAD)[0].1, job);
}

#[test]
fn a_job_of_the_checkout_past_its_limit_with_no_session_is_stopped_by_the_next_server_and_says_so()
{
    let harness = that_runs_both();
    let first = session_here(&harness, "claude-session-1");
    let job = starts(&harness, &first, LOAD, &[]).job().unwrap();
    with_runner(&harness, |runner| first.stop_started(runner).unwrap());
    let overrun = || with_runner(&harness, |runner| OwnerScope::stop_overrun(runner).unwrap());
    assert_eq!(overrun(), []);
    harness.clock.advance(SignedDuration::from_mins(31));
    assert_eq!(overrun(), [job]);
    let second = session_here(&harness, "claude-session-2");
    assert_eq!(found(&harness, &second, LOAD)[0].1, job);
    let said = told(&harness, &second, job);
    assert!(said.contains("limit of 30m"), "{said}");
    assert!(!said.contains("still running"), "{said}");
}

#[test]
fn a_job_of_the_checkout_that_ended_with_nobody_there_is_told_with_its_ending_and_since_when() {
    let harness = that_runs_both();
    let first = session_here(&harness, "claude-session-1");
    let job = starts(&harness, &first, LOAD, &[]).job().unwrap();
    with_runner(&harness, |runner| first.stop_started(runner).unwrap());
    let name = harness.os.starts()[0].name.clone();
    harness.os.set(&name, exited(3));
    let second = session_here(&harness, "claude-session-2");
    assert_eq!(found(&harness, &second, LOAD)[0].1, job);
    let said = told(&harness, &second, job);
    let ended_at = jobs::load_job(harness.store().sql().unwrap(), job)
        .unwrap()
        .ended_at
        .unwrap();
    assert!(said.contains("failed (exit 3), after "), "{said}");
    assert!(
        said.contains(&format!(" It ended at {ended_at:.0}.")),
        "{said}"
    );
    let next = starts(&harness, &second, LOAD, &[]).job().unwrap();
    assert_ne!(next, job, "one that ended keeps no other from starting");
    assert_eq!(found(&harness, &first, LOAD)[0].1, next);
}

#[test]
fn a_job_of_the_checkout_on_two_targets_is_found_by_each_name() {
    let harness = that_runs_both();
    let first = session_here(&harness, "claude-session-1");
    let [one, two] =
        ["one", "two"].map(|target| starts(&harness, &first, LOAD, &[target]).job().unwrap());
    assert_ne!(one, two);
    let second = session_here(&harness, "claude-session-2");
    let named = |run: &str, job| (String::from(run), job);
    assert_eq!(
        found(&harness, &second, LOAD),
        [named("load one", one), named("load two", two)]
    );
    assert_eq!(
        found(&harness, &second, "load one"),
        [named("load one", one)]
    );
    assert_eq!(starts(&harness, &second, LOAD, &["two"]).job(), Some(two));
}

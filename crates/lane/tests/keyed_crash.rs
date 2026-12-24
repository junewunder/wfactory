#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use lane::{Check, Clock, Cx, Keyed, RunCheck, Said, Verdict};
use os::Observed;
use support::crash_points::{Swept, at_no_point_and_then_every_point, panic_at};
use support::{Harness, SessionPlan, exited, quiet_crashes, run_check, starts_of};
use tracker::Claim;

const COMMAND: &str = "greeting-tests";

fn greeting_keyed() -> RunCheck {
    RunCheck {
        keyed: Some(Keyed::reads(["greeting.txt"]).unwrap()),
        ..run_check("greeting", COMMAND)
    }
}

fn checked_on(harness: &Harness, claim: &Claim, clock: &dyn Clock) -> Verdict {
    checked_with(harness, claim, clock, &support::path_only())
}

fn checked_with(
    harness: &Harness,
    claim: &Claim,
    clock: &dyn Clock,
    env: &BTreeMap<String, String>,
) -> Verdict {
    let mut store = harness.store();
    let mut setup = harness.setup_on(&mut store, &harness.worker, clock);
    setup.passed_env = env.clone();
    let mut cx = Cx::new(&mut setup, claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("fix")).unwrap() else {
        panic!("not done");
    };
    cx.check(&workspace, &candidate, &[Check::Run(greeting_keyed())])
        .unwrap()
}

fn world() -> (Harness, Claim) {
    let harness = Harness::new();
    harness.check_ends(
        COMMAND,
        vec![
            Observed::Running {
                pid: 3,
                memory_in_use: None,
            },
            Observed::Running {
                pid: 3,
                memory_in_use: None,
            },
            exited(0),
        ],
    );
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    cx.session(&workspace, &support::ask("fix")).unwrap();
    (harness, claim)
}

fn keys(harness: &Harness) -> Vec<Option<String>> {
    harness
        .sql()
        .prepare("SELECT key FROM check_run ORDER BY effect")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn where_it_stopped(harness: &Harness) -> &'static str {
    let step: Option<bool> = harness
        .sql()
        .query_row(
            "SELECT result IS NOT NULL FROM effect WHERE kind = 'check'",
            [],
            |row| row.get(0),
        )
        .ok();
    let job: Option<String> = harness
        .sql()
        .query_row(
            "SELECT state FROM job WHERE json_extract(spec, '$.command[0]') = ?1",
            [COMMAND],
            |row| row.get(0),
        )
        .ok();
    let tree = harness
        .state_dir
        .join(lane::KEYED_DIR)
        .join("lane")
        .join(lane::KEYED_TREE)
        .exists();
    match (step, job.as_deref(), tree) {
        (None, _, _) => "before the check step",
        (Some(true), _, _) => "after the check step",
        (Some(false), None, false) => "before the reuse lookup and the tree",
        (Some(false), None, true) => "between making the tree and launching",
        (Some(false), Some("exited" | "stopped" | "killed" | "lost"), _) => "after the job ended",
        (Some(false), Some(_), _) => "after launch",
    }
}

#[test]
fn a_keyed_check_killed_at_any_point_runs_its_command_once_and_records_one_pass_under_its_key() {
    quiet_crashes();
    let (clean, clean_claim) = world();
    let verdict = checked_on(&clean, &clean_claim, &*clean.clock);
    assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
    let expected = keys(&clean);
    let killed = at_no_point_and_then_every_point(|at| {
        let (harness, claim) = world();
        let clock = panic_at(&harness, at);
        let crashed =
            catch_unwind(AssertUnwindSafe(|| checked_on(&harness, &claim, &clock))).is_err();
        let stopped = where_it_stopped(&harness);
        let verdict = checked_on(&harness, &claim, &*harness.clock);
        assert!(
            matches!(verdict, Verdict::Pass(_)),
            "killed at call {at:?} {stopped}: {verdict:?}"
        );
        assert_eq!(
            starts_of(&harness, COMMAND).len(),
            1,
            "killed at call {at:?} {stopped}"
        );
        assert_eq!(keys(&harness), expected, "killed at call {at:?} {stopped}");
        assert!(
            !harness
                .state_dir
                .join(lane::KEYED_DIR)
                .join("lane")
                .join(lane::KEYED_TREE)
                .exists(),
            "killed at call {at:?} {stopped}: the tree was left"
        );
        Swept {
            crashed,
            clock_reads: clock.calls.into_inner(),
            found: stopped,
        }
    });
    let seen: BTreeSet<_> = killed.into_iter().collect();
    for point in [
        "before the reuse lookup and the tree",
        "between making the tree and launching",
        "after launch",
        "after the job ended",
    ] {
        assert!(seen.contains(point), "no kill {point}: {seen:?}");
    }
}

#[test]
fn a_keyed_check_resumed_after_launch_is_recorded_under_the_key_of_the_environment_its_job_ran_with()
 {
    quiet_crashes();
    let mut with_lang = support::path_only();
    with_lang.insert(String::from("LANG"), String::from("C.UTF-8"));
    let key_with = |env: &BTreeMap<String, String>| {
        let (harness, claim) = world();
        checked_with(&harness, &claim, &*harness.clock, env);
        keys(&harness)
    };
    let ran_with = key_with(&support::path_only());
    let passed_now = key_with(&with_lang);
    assert_ne!(ran_with, passed_now);
    let (harness, claim) = world();
    let armed = Arc::new(AtomicBool::new(true));
    let disarm = armed.clone();
    let os = harness.os.clone();
    harness.clock.on_sleep(move |_| {
        let launched = os
            .starts()
            .iter()
            .any(|spec| spec.command.first().map(String::as_str) == Some(COMMAND));
        if launched && disarm.swap(false, Ordering::SeqCst) {
            std::panic::panic_any(support::CRASH);
        }
    });
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        checked_with(&harness, &claim, &*harness.clock, &support::path_only())
    }));
    assert!(crashed.is_err());
    assert!(!armed.load(Ordering::SeqCst));
    assert_eq!(where_it_stopped(&harness), "after launch");
    let verdict = checked_with(&harness, &claim, &*harness.clock, &with_lang);
    assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
    assert_eq!(starts_of(&harness, COMMAND).len(), 1);
    assert_eq!(keys(&harness), ran_with);
}

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::AtomicU32;

use lane::{Check, Clock, Cx, Keyed, RunCheck, Said, Verdict};
use os::Observed;
use support::{Harness, PanicAt, SessionPlan, exited, quiet_crashes, run_check, starts_of};
use tracker::Claim;

const COMMAND: &str = "greeting-tests";

fn greeting_keyed() -> RunCheck {
    RunCheck {
        keyed: Some(Keyed::reads(["greeting.txt"]).unwrap()),
        ..run_check("greeting", COMMAND)
    }
}

fn checked_on(harness: &Harness, claim: &Claim, clock: &dyn Clock) -> Verdict {
    let mut store = harness.store();
    let mut setup = harness.setup_on(&mut store, &harness.worker, clock);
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
            Observed::Running { pid: 3 },
            Observed::Running { pid: 3 },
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
    let mut seen = BTreeSet::new();
    for at in 0.. {
        let (harness, claim) = world();
        let clock = PanicAt {
            inner: harness.clock.clone(),
            calls: AtomicU32::new(0),
            at: Some(at),
        };
        let crashed = catch_unwind(AssertUnwindSafe(|| checked_on(&harness, &claim, &clock)));
        if crashed.is_ok() {
            break;
        }
        let stopped = where_it_stopped(&harness);
        seen.insert(stopped);
        let verdict = checked_on(&harness, &claim, &*harness.clock);
        assert!(
            matches!(verdict, Verdict::Pass(_)),
            "killed at call {at} {stopped}: {verdict:?}"
        );
        assert_eq!(
            starts_of(&harness, COMMAND).len(),
            1,
            "killed at call {at} {stopped}"
        );
        let recorded = keys(&harness);
        assert!(
            matches!(&recorded[..], [Some(_)]),
            "killed at call {at} {stopped}: {recorded:?}"
        );
        assert!(
            !harness
                .state_dir
                .join(lane::KEYED_DIR)
                .join("lane")
                .join(lane::KEYED_TREE)
                .exists(),
            "killed at call {at} {stopped}: the tree was left"
        );
    }
    for point in [
        "before the reuse lookup and the tree",
        "between making the tree and launching",
        "after launch",
        "after the job ended",
    ] {
        assert!(seen.contains(point), "no kill {point}: {seen:?}");
    }
}

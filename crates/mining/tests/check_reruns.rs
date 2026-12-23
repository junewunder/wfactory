#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use lane::CheckRunTag;
use mining::{After, CheckReruns, RunsNotJudged, StateLog, friction};
use rusqlite::{Connection, params};
use tracing_subscriber::layer::SubscriberExt;
use tracker::UnitId;

const GATE: &str = "gate";
const A: char = 'a';
const B: char = 'b';
const MINUTE_MS: i64 = 60_000;

struct Run {
    unit: i64,
    job: i64,
    check: &'static str,
    tree: Option<char>,
    minutes: (i64, Option<i64>),
    told: &'static [&'static str],
    passed_on_tree: bool,
}

fn passed(job: i64, tree: char, minutes: (i64, i64)) -> Run {
    Run {
        unit: 1,
        job,
        check: GATE,
        tree: Some(tree),
        minutes: (minutes.0, Some(minutes.1)),
        told: &["pass"],
        passed_on_tree: true,
    }
}

fn failed(job: i64, tree: char, minutes: (i64, i64)) -> Run {
    Run {
        told: &["fail"],
        passed_on_tree: false,
        ..passed(job, tree, minutes)
    }
}

struct Fixture {
    state: tempfile::TempDir,
}

impl Fixture {
    fn with(runs: &[Run]) -> Fixture {
        let state = tempfile::tempdir().unwrap();
        for title in ["Fix the login", "Trim the log"] {
            wf::add_unit(state.path(), title, "", "fix").unwrap();
        }
        let store = Connection::open(state.path().join(wf::DATABASE_FILE)).unwrap();
        for run in runs {
            let tag = CheckRunTag {
                unit: UnitId(run.unit),
                attempt: 1,
                effect: 1,
                check: 0,
                run: u32::try_from(run.job).unwrap(),
            };
            store
                .execute(
                    "INSERT INTO job (id, name, tag, state, spec, launched_at, ended_at) VALUES (?1, 'job-' || ?1, ?2, ?3, '{}', ?4, ?5)",
                    params![
                        run.job,
                        tag.to_string(),
                        if run.minutes.1.is_some() { "exited" } else { "running" },
                        run.minutes.0 * MINUTE_MS,
                        run.minutes.1.map(|ended| ended * MINUTE_MS)
                    ],
                )
                .unwrap();
            if let Some(tree) = run.tree {
                let tree = tree.to_string().repeat(40);
                store
                    .execute(
                        "INSERT INTO session_check_tree (job, unit, check_name, command, time_limit_ms, started_on, passed_on) VALUES (?1, ?2, ?3, '[\"just\",\"gate\"]', 1, ?4, ?5)",
                        params![run.job, run.unit, run.check, tree, run.passed_on_tree.then_some(&tree)],
                    )
                    .unwrap();
            }
        }
        let (layer, guard) = logdb::open(
            &wf::log_path(state.path()),
            String::from("fixture"),
            |error| panic!("{error}"),
        )
        .unwrap();
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
            for run in runs {
                for verdict in run.told {
                    tracing::info!(
                        name: "check.tried",
                        unit = run.unit,
                        attempt = 1,
                        effect = 1,
                        check = run.check,
                        job = run.job,
                        verdict,
                        "check.tried"
                    );
                }
            }
        });
        drop(guard);
        Fixture { state }
    }

    fn found(&self, since_micros: Option<i64>) -> CheckReruns {
        let log = StateLog::open(self.state.path()).unwrap();
        friction(&log.calls(since_micros, &[]).unwrap()).check_reruns
    }
}

fn reruns(runs: &[Run]) -> Vec<(After, i64, i64, Option<i64>)> {
    in_short(&Fixture::with(runs).found(None))
}

fn in_short(found: &CheckReruns) -> Vec<(After, i64, i64, Option<i64>)> {
    found
        .reruns
        .iter()
        .map(|rerun| {
            let minutes = rerun.took_ms.map(|took| took / MINUTE_MS);
            (rerun.after, rerun.earlier_job, rerun.job, minutes)
        })
        .collect()
}

#[test]
fn a_run_on_the_tree_that_passed_is_one_rerun_after_a_pass_with_its_duration() {
    let fixture = Fixture::with(&[passed(1, A, (0, 10)), passed(2, A, (20, 37))]);
    let found = fixture.found(None);
    assert_eq!(in_short(&found), [(After::Pass, 1, 2, Some(17))]);
    let totals: Vec<(After, usize, i64)> = found
        .totals
        .iter()
        .map(|total| (total.after, total.reruns, total.took_ms / MINUTE_MS))
        .collect();
    assert_eq!(
        totals,
        [
            (After::Pass, 1, 17),
            (After::Failure, 0, 0),
            (After::NoVerdict, 0, 0)
        ]
    );
}

#[test]
fn a_failure_then_an_edit_then_a_pass_is_no_rerun() {
    assert_eq!(reruns(&[failed(1, A, (0, 10)), passed(2, B, (20, 30))]), []);
}

#[test]
fn a_run_on_the_tree_that_failed_is_a_rerun_after_a_failure() {
    assert_eq!(
        reruns(&[failed(1, A, (0, 10)), passed(2, A, (20, 25))]),
        [(After::Failure, 1, 2, Some(5))]
    );
}

#[test]
fn four_calls_that_follow_one_job_are_one_run() {
    let followed = Run {
        told: &["running", "running", "running", "pass"],
        ..passed(1, A, (0, 30))
    };
    let found = Fixture::with(&[followed]).found(None);
    assert_eq!((found.runs_judged, found.reruns), (1, Vec::new()));
}

#[test]
fn a_check_in_a_tree_of_its_own_is_not_judged() {
    let own_tree = |job, minutes| Run {
        tree: None,
        passed_on_tree: false,
        check: "keyed",
        ..passed(job, A, minutes)
    };
    let found = Fixture::with(&[own_tree(1, (0, 10)), own_tree(2, (20, 30))]).found(None);
    assert_eq!((found.runs_judged, &found.reruns), (0, &Vec::new()));
    assert_eq!(
        found.not_judged,
        [RunsNotJudged {
            check: Some(String::from("keyed")),
            runs: 2
        }]
    );
}

#[test]
fn another_unit_or_another_check_on_the_same_tree_is_no_rerun() {
    let other_unit = Run {
        unit: 2,
        ..passed(2, A, (20, 30))
    };
    let other_check = Run {
        check: "lint",
        ..passed(3, A, (40, 50))
    };
    assert_eq!(
        reruns(&[passed(1, A, (0, 10)), other_unit, other_check]),
        []
    );
}

#[test]
fn a_run_launched_before_the_other_ended_is_no_rerun() {
    assert_eq!(reruns(&[passed(1, A, (0, 10)), passed(2, A, (5, 15))]), []);
}

#[test]
fn a_run_stopped_without_a_verdict_does_not_hide_the_pass_before_it() {
    let stopped = |job, minutes| Run {
        told: &["running"],
        passed_on_tree: false,
        ..passed(job, A, minutes)
    };
    assert_eq!(
        reruns(&[
            stopped(1, (0, 1)),
            passed(2, A, (2, 10)),
            stopped(3, (11, 12)),
            passed(4, A, (13, 20)),
        ]),
        [
            (After::NoVerdict, 1, 2, Some(8)),
            (After::Pass, 2, 3, Some(1)),
            (After::Pass, 2, 4, Some(7)),
        ]
    );
}

#[test]
fn a_pass_while_the_files_changed_did_not_end_on_the_tree_it_started_on() {
    let edited_during_the_run = Run {
        passed_on_tree: false,
        ..passed(1, A, (0, 10))
    };
    assert_eq!(reruns(&[edited_during_the_run, passed(2, A, (20, 30))]), []);
}

#[test]
fn a_period_counts_the_reruns_that_ended_in_it_or_still_run_against_any_earlier_run() {
    let still_running = Run {
        minutes: (50, None),
        told: &["running"],
        passed_on_tree: false,
        ..passed(3, A, (0, 0))
    };
    let fixture = Fixture::with(&[passed(1, A, (0, 10)), passed(2, A, (20, 30)), still_running]);
    let found = fixture.found(Some(40 * MINUTE_MS * 1000));
    assert_eq!(found.runs_judged, 1);
    assert_eq!(in_short(&found), [(After::Pass, 2, 3, None)]);
}

#[test]
fn the_list_and_the_record_name_the_detour_and_say_what_each_rerun_took() {
    let fixture = Fixture::with(&[passed(1, A, (0, 10)), passed(2, A, (20, 37))]);
    let log = StateLog::open(fixture.state.path()).unwrap();
    let list = friction(&log.calls(None, &[]).unwrap());
    let shown = list.check_reruns.human();
    assert_eq!(
        shown,
        "detour:check-rerun-unchanged, checks run again on the tree they had run on: 1 of 2 runs judged, 0 not judged
  after a pass: 1, took 17m
    gate, Fix the login (unit 1), attempt 1, job 2 after job 1: took 17m
  after a failure: 0, took 0s
  after a run with no verdict: 0, took 0s"
    );
    assert!(list.human().contains(&shown), "{}", list.human());
}

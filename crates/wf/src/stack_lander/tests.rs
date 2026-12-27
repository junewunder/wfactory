#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use jiff::{SignedDuration, Timestamp};
use jobs::{Jobs, Policy, Request};
use lane::{
    CONFLICT_TAG, EarlierPasses, Gated, LEFT_BY_A_FAILED_ROUND, LEFT_BY_AN_EARLIER_LANDER,
    MustRunTests, QUICK_CHECK_PASSED_ON, RunCheck, STACK_GATE_TAG, Settling, StackGate,
    StackLander, StackRound, ToGate, ToSettle, stack_gate_tag,
};
use machines::job::State;
use os::{End, How, Memory, Observed};
use store::Store;
use test_services::{AnotherLooksFirst, MadeOnce, Scripted};
use tracker::{RunId, Runs, STACK_LANDER_ACTOR, STACK_LANDER_SEAT, Up};
use uuid::Uuid;

use super::{
    GateJobs, KeptBy, LeftBuilds, NOT_SET_UP, NamedTests, SettlesConflicts,
    give_back_what_was_left, hold, land, land_and_give_back,
};
use crate::cli::StackLanderArgs;
use crate::output::{Output, Render};

const TERM: i32 = 15;
const COMMIT: &str = "a3f1c5";
const FILES: &str = "b7e204";
const MOMENT: SignedDuration = SignedDuration::from_millis(1);

struct Fixture {
    dir: tempfile::TempDir,
    os: Scripted,
    check: RunCheck,
    quick_check: Option<RunCheck>,
    named_tests: Option<NamedTests>,
    reused_check: Option<RunCheck>,
    same_check: Vec<RunCheck>,
    signals: Sender<i32>,
    ended_by: Receiver<i32>,
    kept_by: Option<KeptBy>,
}

fn ended(how: How) -> Observed {
    Observed::Ended(End {
        how,
        ended_at: None,
        memory_peak: None,
        cpu_ns: None,
        timed_out: false,
        asleep: None,
    })
}

fn running() -> Observed {
    Observed::Running {
        pid: 7,
        memory_in_use: None,
    }
}

fn store_in(state_dir: &Path) -> Store {
    let path = state_dir.join("state.db");
    crate::commands::open_a_store_of_a_test(&path, Uuid::from_u128(1))
}

fn now() -> Timestamp {
    Timestamp::UNIX_EPOCH
}

impl Fixture {
    fn new() -> Fixture {
        let (signals, ended_by) = channel();
        let os = Scripted::new();
        os.on_stop(|_| Some(ended(How::Signaled { signal: TERM })));
        Fixture {
            dir: tempfile::tempdir().unwrap(),
            os,
            check: RunCheck {
                name: String::from("suite"),
                command: vec![String::from("run-suite")],
                time_limit: SignedDuration::from_mins(5),
                memory_max: None,
                memory_needed: None,
                slots: Vec::new(),
                keyed: None,
                red_at_base: None,
                must_run_tests: MustRunTests::OnATarget,
            },
            quick_check: None,
            named_tests: None,
            reused_check: None,
            same_check: Vec::new(),
            signals,
            ended_by,
            kept_by: None,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn store(&self) -> Store {
        store_in(self.dir.path())
    }

    fn jobs<'a>(&'a self, store: &'a mut Store, clock: &'a dyn Fn() -> Timestamp) -> GateJobs<'a> {
        GateJobs {
            store,
            os: &self.os,
            policy: Policy::default(),
            check: &self.check,
            quick_check: self.quick_check.as_ref(),
            named_tests: self.named_tests.as_ref(),
            reused_check: self.reused_check.as_ref(),
            same_check: &self.same_check,
            env: BTreeMap::from([(String::from("PATH"), String::from("/usr/bin"))]),
            output_dir: self.path("jobs"),
            poll: MOMENT,
            room_poll: MOMENT,
            clock,
            ended_by: &self.ended_by,
            ended: None,
            round_failed: false,
            kept_by: self.kept_by.clone(),
        }
    }

    fn gate(&self, clock: &dyn Fn() -> Timestamp) -> Gated {
        self.jobs(&mut self.store(), clock)
            .gate(&ToGate {
                check: StackGate::Full,
                tests: &[],
                tree: self.dir.path(),
                commit: COMMIT,
                files: FILES,
                pull_requests: &[3],
                still_to_land: &BTreeMap::new(),
                earlier_passes: EarlierPasses::Counted,
                passed_quickly: false,
                free_a_low_disk_before_the_start: &|| {},
                say_it_is_still_checked: &|| {},
            })
            .unwrap()
    }

    fn lander(&self, gh_says: &str) -> StackLander {
        let gh = self.path("gh");
        os::write_program(&gh, format!("#!/bin/sh\necho '{gh_says}'\n")).unwrap();
        StackLander::new(
            lane::Gh {
                program: gh,
                ..lane::Gh::on(lane::VirtualClock::new(now()))
            },
            lane::Repo::new(self.dir.path()),
            self.dir.path(),
            "gate",
        )
    }

    fn lands(&self, gh_says: &str, once: bool) -> anyhow::Result<ExitCode> {
        land(
            &mut self.lander(gh_says),
            &mut self.jobs(&mut self.store(), &now),
            &StackLanderArgs {
                once,
                idle: SignedDuration::from_mins(5),
                most: 16,
                run: None,
            },
            Output::of(false),
        )
    }
}

#[test]
fn a_gate_runs_as_a_job_of_its_check_in_the_stacks_tree() {
    let fixture = Fixture::new();
    fixture
        .os
        .on_start(|_| vec![ended(How::Exited { code: 0 })]);
    assert!(matches!(fixture.gate(&now), Gated::Passed { .. }));
    let starts = fixture.os.starts();
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0].command, ["run-suite"]);
    assert_eq!(starts[0].dir, fixture.dir.path());
    let mut store = fixture.store();
    let job = Jobs::new(&mut store, &fixture.os)
        .tagged_from(STACK_GATE_TAG)
        .unwrap();
    assert_eq!(job.len(), 1);
    assert_eq!(
        starts[0].time_limit,
        Some(fixture.check.time_limit.unsigned_abs())
    );
}

#[test]
fn a_gate_that_exits_red_fails_with_the_end_of_its_output() {
    let fixture = Fixture::new();
    fixture.os.on_start(|spec| {
        std::fs::write(&spec.output, "test a ... FAILED\n").unwrap();
        vec![ended(How::Exited { code: 101 })]
    });
    let Gated::Failed { why, output, .. } = fixture.gate(&now) else {
        panic!("a red gate passed");
    };
    assert!(why.starts_with("suite: ") && why.contains("101"), "{why}");
    assert!(output.ends_with("test a ... FAILED\n"), "{output}");
}

#[test]
fn a_red_gate_names_the_failure_however_much_was_printed_after_it() {
    let fixture = Fixture::new();
    fixture.os.on_start(|spec| {
        let more: String = (0..6_000)
            .map(|line| format!("{line} and more\n"))
            .collect();
        let output = format!("error: no comma\n --> src/lib.rs:3:18\n\n{more}");
        std::fs::write(&spec.output, output).unwrap();
        vec![ended(How::Exited { code: 101 })]
    });
    let Gated::Failed { output, .. } = fixture.gate(&now) else {
        panic!("a red gate passed");
    };
    assert!(
        output.contains("error: no comma at src/lib.rs:3"),
        "{output}"
    );
    assert!(output.ends_with("and more\n"), "{output}");
    assert!(output.len() <= 4000, "{}", output.len());
}

#[test]
fn a_quick_check_runs_as_a_job_of_its_own_command_under_its_own_name() {
    let mut fixture = Fixture::new();
    fixture.quick_check = Some(RunCheck {
        name: String::from("quick"),
        command: vec![String::from("run-quick")],
        ..fixture.check.clone()
    });
    fixture
        .os
        .on_start(|_| vec![ended(How::Exited { code: 101 })]);
    let mut store = fixture.store();
    let gated = fixture
        .jobs(&mut store, &now)
        .gate(&ToGate {
            check: StackGate::Quick,
            tests: &[],
            tree: fixture.dir.path(),
            commit: COMMIT,
            files: FILES,
            pull_requests: &[3],
            still_to_land: &BTreeMap::new(),
            earlier_passes: EarlierPasses::Counted,
            passed_quickly: false,
            free_a_low_disk_before_the_start: &|| {},
            say_it_is_still_checked: &|| {},
        })
        .unwrap();
    assert!(matches!(&gated, Gated::Failed { why, .. } if why.starts_with("quick: ")));
    assert_eq!(fixture.os.starts()[0].command, ["run-quick"]);
    assert_eq!(fixture.os.starts()[0].cpu_weight, Some(400));
    let tagged = Jobs::new(&mut store, &fixture.os).tagged_from(STACK_GATE_TAG);
    assert_eq!(tagged.unwrap().len(), 1, "a later lander finds it to stop");
}

fn names_failed_tests(fixture: &Fixture) -> NamedTests {
    NamedTests {
        failed: lane::FailureNames::new("^failed test: (.+)$").unwrap(),
        run: RunCheck {
            name: String::from("tests"),
            command: vec![String::from("run-tests")],
            ..fixture.check.clone()
        },
    }
}

#[test]
fn only_a_full_check_that_ended_by_itself_names_the_tests_that_failed() {
    let listed = "failed test: b.rs: two\nfailed test: a.rs: one\n";
    let both = ["a.rs: one", "b.rs: two"];
    for (code, runs_them, expected) in [(101, true, &both[..]), (101, false, &[]), (0, true, &[])] {
        let mut fixture = Fixture::new();
        fixture.named_tests = runs_them.then(|| names_failed_tests(&fixture));
        fixture.os.on_start(move |spec| {
            std::fs::write(&spec.output, listed).unwrap();
            vec![ended(How::Exited { code })]
        });
        match fixture.gate(&now) {
            Gated::Failed { failed_tests, .. } => assert_eq!(failed_tests, expected),
            gated => assert!(code == 0 && matches!(gated, Gated::Passed { .. })),
        }
    }
    let mut fixture = Fixture::new();
    fixture.named_tests = Some(names_failed_tests(&fixture));
    fixture.os.on_start(move |spec| {
        std::fs::write(&spec.output, listed).unwrap();
        let mut end = ended(How::Signaled { signal: TERM });
        if let Observed::Ended(end) = &mut end {
            end.timed_out = true;
        }
        vec![end]
    });
    match fixture.gate(&now) {
        Gated::Failed { failed_tests, .. } => assert!(failed_tests.is_empty()),
        gated => assert!(matches!(gated, Gated::NoVerdict { .. }), "{gated:?}"),
    }
}

#[test]
fn a_check_that_only_refused_a_file_is_told_by_that_file_and_not_by_a_line_a_test_printed() {
    let mut fixture = Fixture::new();
    fixture.named_tests = Some(NamedTests {
        failed: lane::FailureNames::new("^refused: ([^ ]+: starts too many services)").unwrap(),
        ..names_failed_tests(&fixture)
    });
    fixture.os.on_start(|spec| {
        std::fs::write(
            &spec.output,
            "test fine ... ok\nerror: printed by a test that passed\nError: tests: 1 failed:\nrefused: a/tests/a.rs: starts too many services: 6, and 7 when run again alone\n",
        )
        .unwrap();
        vec![ended(How::Exited { code: 1 })]
    });
    let refused = "a/tests/a.rs: starts too many services";
    match fixture.gate(&now) {
        Gated::Failed { failed_tests, .. } => assert_eq!(failed_tests, [refused]),
        gated => panic!("{gated:?}"),
    }
    let last = tracker::last_failed_stack(fixture.store().sql().unwrap()).unwrap();
    let last = last.unwrap();
    assert_eq!(last.failed.failures, [refused]);
    assert!(
        last.says.contains(&format!(" failed: {refused}. ")),
        "{}",
        last.says
    );
}

#[test]
fn a_stack_gate_that_must_run_tests_gives_no_verdict_when_none_ran_and_is_listed_as_none() {
    let mut fixture = Fixture::new();
    fixture.check.must_run_tests = MustRunTests::Always;
    fixture.os.on_start(|spec| {
        std::fs::write(
            &spec.output,
            "test result: ok. 0 passed; 0 failed; 0 ignored\n",
        )
        .unwrap();
        vec![ended(How::Exited { code: 0 })]
    });
    let gated = fixture.gate(&now);
    assert!(
        matches!(&gated, Gated::NoVerdict { why } if why == lane::NO_TEST_RAN),
        "{gated:?}"
    );
    let gates = [fixture.check.clone()];
    let listed = lane::judged_stack_gates(&fixture.store(), &gates).unwrap();
    assert!(listed.is_empty(), "{listed:?}");
}

#[test]
fn a_stack_gate_that_must_run_tests_is_no_pass_once_its_output_was_cut_or_is_gone() {
    let none_ran = "test result: ok. 0 passed; 0 failed; 0 ignored\n";
    let one_ran = "test result: ok. 1 passed; 0 failed; 0 ignored\n";
    let long = "a line of the build\n".repeat(400);
    for (must_run_tests, printed, when_cut, when_gone) in [
        (
            MustRunTests::Always,
            format!("{long}{none_ran}"),
            false,
            false,
        ),
        (
            MustRunTests::Always,
            format!("{one_ran}{long}{none_ran}"),
            false,
            false,
        ),
        (
            MustRunTests::Always,
            format!("{long}{one_ran}{none_ran}"),
            true,
            false,
        ),
        (
            MustRunTests::OnATarget,
            format!("{long}{none_ran}"),
            true,
            true,
        ),
    ] {
        let mut fixture = Fixture::new();
        fixture.check.must_run_tests = must_run_tests;
        fixture.os.on_start(move |spec| {
            std::fs::write(&spec.output, &printed).unwrap();
            vec![ended(How::Exited { code: 0 })]
        });
        let repo = fixture.path("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "seed"]);
        let commit = git(&repo, &["rev-parse", "HEAD"]);
        let files = git(&repo, &["rev-parse", "HEAD^{tree}"]);
        let asked = ToGate {
            check: StackGate::Full,
            tests: &[],
            tree: &repo,
            commit: commit.trim(),
            files: files.trim(),
            pull_requests: &[],
            still_to_land: &BTreeMap::new(),
            earlier_passes: EarlierPasses::Counted,
            passed_quickly: false,
            free_a_low_disk_before_the_start: &|| {},
            say_it_is_still_checked: &|| {},
        };
        let mut store = fixture.store();
        fixture.jobs(&mut store, &now).gate(&asked).unwrap();
        let output = fixture.os.starts()[0].output.clone();
        let is_a_pass = |store: &mut Store| {
            let gates = [fixture.check.clone()];
            let listed = lane::judged_stack_gates(store, &gates).unwrap();
            let checks = lane::StackChecks {
                full: &fixture.check,
                same_as_full: &[],
                quick: None,
            };
            let before = lane::passed_before(store, &fixture.os, &checks, &asked).unwrap();
            let passed_before = matches!(before, Some(Gated::PassedBefore { .. }));
            assert_eq!(!listed.is_empty(), passed_before, "{listed:?} {before:?}");
            passed_before
        };

        let kept = jobs::OutputsKept {
            whole_for: SignedDuration::ZERO,
            at_most: 0,
        };
        let later = now() + SignedDuration::from_hours(1);
        let cut = lane::cut_old_outputs(&mut store, fixture.dir.path(), &kept, later).unwrap();
        assert_eq!(cut.files, 1);
        assert_eq!(is_a_pass(&mut store), when_cut, "{must_run_tests:?}, cut");
        std::fs::remove_file(&output).unwrap();
        assert_eq!(is_a_pass(&mut store), when_gone, "{must_run_tests:?}, gone");
    }
}

#[test]
fn an_unmarked_stack_gate_is_listed_by_its_own_check_and_by_no_marked_one_its_command_begins_with()
{
    let mut fixture = Fixture::new();
    let marked = RunCheck {
        must_run_tests: MustRunTests::Always,
        ..fixture.check.clone()
    };
    fixture.check.command.push(String::from("--workspace"));
    fixture.os.on_start(|spec| {
        std::fs::write(
            &spec.output,
            "test result: ok. 0 passed; 0 failed; 0 ignored\n",
        )
        .unwrap();
        vec![ended(How::Exited { code: 0 })]
    });
    assert!(matches!(fixture.gate(&now), Gated::Passed { .. }));
    let gates = [marked, fixture.check.clone()];
    let listed = lane::judged_stack_gates(&fixture.store(), &gates).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].verdict, tracker::CheckVerdict::Pass);
}

#[test]
fn named_tests_run_with_their_command_wake_nobody_and_count_as_no_gate() {
    let mut fixture = Fixture::new();
    fixture.named_tests = Some(names_failed_tests(&fixture));
    fixture
        .os
        .on_start(|_| vec![ended(How::Exited { code: 101 })]);
    let mut store = fixture.store();
    let gated = fixture
        .jobs(&mut store, &now)
        .gate(&ToGate {
            check: StackGate::NamedTests,
            tests: &[String::from("a.rs: one")],
            tree: fixture.dir.path(),
            commit: COMMIT,
            files: FILES,
            pull_requests: &[3],
            still_to_land: &BTreeMap::from([(3, String::from("head"))]),
            earlier_passes: EarlierPasses::NotCounted,
            passed_quickly: false,
            free_a_low_disk_before_the_start: &|| {},
            say_it_is_still_checked: &|| {},
        })
        .unwrap();
    assert!(matches!(&gated, Gated::Failed { why, .. } if why.starts_with("tests: ")));
    assert_eq!(fixture.os.starts()[0].command, ["run-tests", "a.rs: one"]);
    assert!(
        tracker::last_failed_stack(store.sql().unwrap())
            .unwrap()
            .is_none(),
        "the full check that named the test was told already"
    );
    assert!(lane::judged_stack_gates(&store, &[]).unwrap().is_empty());
    let tagged = Jobs::new(&mut store, &fixture.os).tagged_from(STACK_GATE_TAG);
    assert_eq!(tagged.unwrap().len(), 1, "a later lander finds it to stop");
}

#[test]
fn only_a_full_check_of_files_that_passed_quickly_is_told_which_they_are() {
    let mut fixture = Fixture::new();
    fixture.quick_check = Some(fixture.check.clone());
    fixture
        .os
        .on_start(|_| vec![ended(How::Exited { code: 0 })]);
    let table = [
        (StackGate::Full, true, Some(FILES)),
        (StackGate::Full, false, None),
        (StackGate::Quick, true, None),
    ];
    for (at, (check, passed_quickly, told)) in table.into_iter().enumerate() {
        let clock = || Timestamp::from_second(i64::try_from(at).unwrap()).unwrap();
        fixture
            .jobs(&mut fixture.store(), &clock)
            .gate(&ToGate {
                check,
                tests: &[],
                tree: fixture.dir.path(),
                commit: COMMIT,
                files: FILES,
                pull_requests: &[3, 4],
                still_to_land: &BTreeMap::new(),
                earlier_passes: EarlierPasses::NotCounted,
                passed_quickly,
                free_a_low_disk_before_the_start: &|| {},
                say_it_is_still_checked: &|| {},
            })
            .unwrap();
        let starts = fixture.os.starts();
        let env = &starts[at].env;
        assert_eq!(
            env.get(QUICK_CHECK_PASSED_ON).map(String::as_str),
            told,
            "{check:?} {passed_quickly}"
        );
    }
}

#[test]
fn a_gate_killed_for_memory_gives_no_verdict() {
    let fixture = Fixture::new();
    fixture.os.on_start(|_| vec![ended(How::OutOfMemory)]);
    assert!(matches!(fixture.gate(&now), Gated::NoVerdict { .. }));
}

#[test]
fn a_gate_that_fails_gives_no_verdict_only_below_the_disk_floor() {
    let total = 1000 << 30;
    let floor = 10 << 30;
    for (free, no_verdict) in [(floor - 1, true), (floor, false)] {
        let fixture = Fixture::new();
        let ended_red = Arc::new(Mutex::new(false));
        fixture.os.on_start({
            let ended_red = ended_red.clone();
            move |_| {
                *ended_red.lock().unwrap() = true;
                vec![ended(How::Exited { code: 101 })]
            }
        });
        fixture.os.on_disk(move || {
            let free = if *ended_red.lock().unwrap() {
                free
            } else {
                total
            };
            Ok(os::Disk { free, total })
        });
        match fixture.gate(&now) {
            Gated::DiskFull { why } => {
                assert!(no_verdict, "{why}");
                assert!(
                    why.starts_with("exit 101") && why.contains("the disk was full"),
                    "{why}"
                );
            }
            Gated::Failed { why, .. } => assert!(!no_verdict, "{why}"),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_gate_gets_more_of_the_processor_than_other_jobs() {
    let fixture = Fixture::new();
    fixture
        .os
        .on_start(|_| vec![ended(How::Exited { code: 0 })]);
    assert!(matches!(fixture.gate(&now), Gated::Passed { .. }));
    assert_eq!(fixture.os.starts()[0].cpu_weight, Some(400));
}

#[test]
fn a_gate_waits_until_the_machine_has_the_memory_its_check_names() {
    let mut fixture = Fixture::new();
    fixture.check.memory_needed = Some(8 << 30);
    fixture
        .os
        .on_start(|_| vec![ended(How::Exited { code: 0 })]);
    fixture.os.set_available(Memory::Known { bytes: 1 << 30 });
    let asked = Cell::new(0);
    let clock = || {
        asked.set(asked.get() + 1);
        if asked.get() == 3 {
            assert_eq!(fixture.os.starts().len(), 0);
            fixture.os.set_available(Memory::Known { bytes: 64 << 30 });
        }
        now()
    };
    assert!(matches!(fixture.gate(&clock), Gated::Passed { .. }));
    assert!(asked.get() >= 3);
    assert_eq!(fixture.os.starts().len(), 1);
}

#[test]
fn a_gate_that_waits_for_memory_gets_it_before_a_smaller_job_of_another_factory() {
    const GIB: u64 = 1 << 30;
    let mut fixture = Fixture::new();
    fixture.check.memory_needed = Some(8 * GIB);
    fixture.os.on_start(|spec| match spec.command[0].as_str() {
        "lane-job" => vec![running()],
        _ => vec![ended(How::Exited { code: 0 })],
    });
    let elsewhere = fixture.path("other-factory");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let other_store = RefCell::new(crate::commands::open_a_store_of_a_test(
        &elsewhere.join("state.db"),
        Uuid::from_u128(0x0bad_0002),
    ));
    let lane_job = |gib: u64| {
        let request = Request {
            merge_check: false,
            sandbox: None,
            command: vec![String::from("lane-job")],
            dir: elsewhere.clone(),
            env: BTreeMap::new(),
            output_dir: elsewhere.clone(),
            memory_max: None,
            memory_needed: Some(gib * GIB),
            slots: Vec::new(),
            stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
            time_limit: None,
            tag: None,
        };
        Jobs::new(&mut other_store.borrow_mut(), &fixture.os).launch(&request, "lane", now())
    };
    fixture.os.set_available(Memory::Known { bytes: 20 * GIB });
    let large = lane_job(10).unwrap();
    fixture
        .os
        .set_held(&large.name, Memory::Known { bytes: 10 * GIB });
    fixture.os.set_available(Memory::Known { bytes: 10 * GIB });
    let asked = Cell::new(0);
    let clock = || {
        asked.set(asked.get() + 1);
        if asked.get() == 3 {
            let refused = lane_job(1).unwrap_err().to_string();
            assert!(refused.contains("8.0 GiB for [\"run-suite\"]"), "{refused}");
            fixture.os.set(&large.name, ended(How::Exited { code: 0 }));
            fixture.os.set_available(Memory::Known { bytes: 20 * GIB });
        }
        now()
    };
    assert!(matches!(fixture.gate(&clock), Gated::Passed { .. }));
    assert!(lane_job(1).is_ok(), "nothing is held once the gate ran");
}

fn git(dir: &Path, args: &[&str]) -> String {
    let ran = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@localhost"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
    String::from_utf8(ran.stdout).unwrap()
}

fn waiting_unit_that_built(fixture: &Fixture, repo: &Path, at: Timestamp) -> PathBuf {
    let mut store = fixture.store();
    let mut tracker = tracker::Tracker::new(&mut store);
    let unit = tracker.add("built", "", "unit", at).unwrap();
    let claim = tracker
        .claim("lane", SignedDuration::from_mins(1), at)
        .unwrap()
        .unwrap();
    assert_eq!(claim.unit.id, unit);
    store
        .sql()
        .unwrap()
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, 1, ?3, '{\"on\":[],\"wake_on_stalled\":false}', ?4)",
            rusqlite::params![unit.0, claim.attempt, tracker::WAIT_STEP, at.as_millisecond()],
        )
        .unwrap();
    tracker::Tracker::new(&mut store)
        .suspend(unit, claim.attempt, "waits to land", at)
        .unwrap();
    let tree = lane::work_tree(fixture.dir.path(), unit, claim.attempt);
    git(
        repo,
        &["worktree", "add", "-q", "--detach", tree.to_str().unwrap()],
    );
    let built = tree.join("target").join("out");
    std::fs::create_dir_all(tree.join("target")).unwrap();
    std::fs::write(&built, "built").unwrap();
    built
}

#[test]
fn a_gate_under_the_refusal_floor_starts_once_waiting_units_gave_back_what_they_built() {
    let fixture = Fixture::new();
    let repo = fixture.path("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join(".gitignore"), "target/\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "seed"]);
    let built: Vec<PathBuf> = (0..3)
        .map(|minute| {
            waiting_unit_that_built(&fixture, &repo, now() + SignedDuration::from_mins(minute))
        })
        .collect();
    let on_disk = built.clone();
    fixture.os.on_disk(move || {
        let gone = on_disk.iter().filter(|built| !built.exists()).count() as u64;
        Ok(os::Disk {
            free: (4 + 9 * gone) << 30,
            total: 1000 << 30,
        })
    });
    fixture
        .os
        .on_start(|_| vec![ended(How::Exited { code: 0 })]);
    let asked = Cell::new(0);
    let clock = || {
        asked.set(asked.get() + 1);
        assert!(asked.get() < 50, "the gate still waits for disk space");
        now()
    };
    assert!(matches!(fixture.gate(&clock), Gated::Passed { .. }));
    let left: Vec<bool> = built.iter().map(|built| built.exists()).collect();
    assert_eq!(
        left,
        [false, false, true],
        "it stops above the warning floor"
    );
}

#[test]
fn a_gate_that_waits_for_disk_space_has_it_freed_and_never_once_it_runs() {
    let fixture = Fixture::new();
    fixture
        .os
        .on_start(|_| vec![running(), ended(How::Exited { code: 0 })]);
    let disk = |free| {
        let total = 1000 << 30;
        fixture.os.set_disk(Ok(os::Disk { free, total }));
    };
    disk(1 << 30);
    let looks = Cell::new(0);
    let free = || {
        assert_eq!(fixture.os.starts().len(), 0, "a gate runs");
        looks.set(looks.get() + 1);
        if looks.get() == 3 {
            disk(500 << 30);
        }
    };
    let gated = fixture
        .jobs(&mut fixture.store(), &now)
        .gate(&ToGate {
            check: StackGate::Full,
            tests: &[],
            tree: fixture.dir.path(),
            commit: COMMIT,
            files: FILES,
            pull_requests: &[3],
            still_to_land: &BTreeMap::new(),
            earlier_passes: EarlierPasses::Counted,
            passed_quickly: false,
            free_a_low_disk_before_the_start: &free,
            say_it_is_still_checked: &|| {},
        })
        .unwrap();
    assert!(matches!(gated, Gated::Passed { .. }));
    assert_eq!(looks.get(), 3);
    assert_eq!(fixture.os.starts().len(), 1);
}

#[test]
fn a_gate_says_it_is_still_checked_while_it_waits_for_room_and_at_each_look_while_it_runs() {
    let fixture = Fixture::new();
    fixture
        .os
        .on_start(|_| vec![running(), running(), ended(How::Exited { code: 0 })]);
    let disk = |free| {
        let total = 1000 << 30;
        fixture.os.set_disk(Ok(os::Disk { free, total }));
    };
    disk(1 << 30);
    let (waiting, running) = (Cell::new(0), Cell::new(0));
    let says = || {
        let said = if fixture.os.starts().is_empty() {
            &waiting
        } else {
            &running
        };
        said.set(said.get() + 1);
        if waiting.get() == 3 {
            disk(500 << 30);
        }
    };
    let gated = fixture
        .jobs(&mut fixture.store(), &now)
        .gate(&ToGate {
            check: StackGate::Full,
            tests: &[],
            tree: fixture.dir.path(),
            commit: COMMIT,
            files: FILES,
            pull_requests: &[3],
            still_to_land: &BTreeMap::new(),
            earlier_passes: EarlierPasses::Counted,
            passed_quickly: false,
            free_a_low_disk_before_the_start: &|| {},
            say_it_is_still_checked: &says,
        })
        .unwrap();
    assert!(matches!(gated, Gated::Passed { .. }));
    assert_eq!(waiting.get(), 3);
    assert!(running.get() >= 2, "{}", running.get());
}

#[test]
fn a_signal_stops_the_gate_it_finds_running_and_starts_no_other() {
    let fixture = Fixture::new();
    let signals = fixture.signals.clone();
    fixture.os.on_start(move |_| {
        signals.send(TERM).unwrap();
        vec![running()]
    });
    let mut store = fixture.store();
    let mut jobs = fixture.jobs(&mut store, &now);
    let asked = ToGate {
        check: StackGate::Full,
        tests: &[],
        tree: fixture.dir.path(),
        commit: COMMIT,
        files: FILES,
        pull_requests: &[3],
        still_to_land: &BTreeMap::new(),
        earlier_passes: EarlierPasses::Counted,
        passed_quickly: false,
        free_a_low_disk_before_the_start: &|| {},
        say_it_is_still_checked: &|| {},
    };
    for _ in 0..2 {
        assert_eq!(
            jobs.gate(&asked).unwrap(),
            Gated::Stopped {
                why: crate::job::interrupted_by(TERM)
            }
        );
    }
    assert_eq!(fixture.os.starts().len(), 1);
    assert_eq!(fixture.os.stops().len(), 1);
}

#[test]
fn a_gate_another_process_saw_end_or_stopped_first_is_no_error_for_the_lander_stopping_it() {
    for (other_stops_it, ends_as) in [(false, State::Exited), (true, State::Stopped)] {
        let fixture = Fixture::new();
        fixture.os.on_start(|_| vec![running()]);
        let looks = Cell::new(0);
        let mut other_store = fixture.store();
        let os = AnotherLooksFirst::after(&fixture.os, |os| {
            let mut jobs = Jobs::new(&mut other_store, os);
            let gate = jobs.tagged_from(STACK_GATE_TAG).unwrap().remove(0);
            assert_eq!(gate.state, State::Running);
            if other_stops_it {
                jobs.stop(gate.id, "owner", "", now()).unwrap();
            } else {
                os.set(&gate.name, ended(How::Exited { code: 0 }));
                jobs.observe(gate.id, now()).unwrap();
            }
            fixture.signals.send(TERM).unwrap();
        })
        .once(|_| looks.replace(looks.get() + 1) == 1);
        let mut store = fixture.store();
        let gated = GateJobs {
            os: &os,
            ..fixture.jobs(&mut store, &now)
        }
        .gate(&ToGate {
            check: StackGate::Full,
            tests: &[],
            tree: fixture.dir.path(),
            commit: COMMIT,
            files: FILES,
            pull_requests: &[3],
            still_to_land: &BTreeMap::new(),
            earlier_passes: EarlierPasses::Counted,
            passed_quickly: false,
            free_a_low_disk_before_the_start: &|| {},
            say_it_is_still_checked: &|| {},
        })
        .unwrap();
        assert_eq!(
            gated,
            Gated::Stopped {
                why: crate::job::interrupted_by(TERM)
            }
        );
        let gate = Jobs::new(&mut store, &fixture.os)
            .tagged_from(STACK_GATE_TAG)
            .unwrap()
            .remove(0);
        assert_eq!(gate.state, ends_as);
        assert_eq!(fixture.os.stops().len(), usize::from(other_stops_it));
    }
}

#[test]
fn a_new_lander_stops_the_gate_a_killed_one_left_running() {
    let fixture = Fixture::new();
    fixture.os.on_start(|_| vec![running()]);
    std::fs::create_dir_all(fixture.path("jobs")).unwrap();
    for tag in [String::from(STACK_GATE_TAG), stack_gate_tag(RunId(3))] {
        stops_the_gate_left_under(&fixture, &tag);
    }
}

fn stops_the_gate_left_under(fixture: &Fixture, tag: &str) {
    let mut store = fixture.store();
    let left = gate_left_under(fixture, &mut store, tag);
    fixture
        .jobs(&mut store, &now)
        .stop_every_gate(LEFT_BY_AN_EARLIER_LANDER)
        .unwrap();
    assert_stopped(fixture, &mut store, left, LEFT_BY_AN_EARLIER_LANDER);
}

#[test]
fn a_gate_that_outlived_its_failed_round_is_stopped_before_the_next_round_touches_the_tree() {
    let fixture = Fixture::new();
    fixture.os.on_start(|_| vec![running()]);
    std::fs::create_dir_all(fixture.path("jobs")).unwrap();
    let (mut store, mut other_store) = (fixture.store(), fixture.store());
    let mut jobs = fixture.jobs(&mut store, &now);
    assert!(jobs.round(&mut fixture.lander("not json")).is_err());
    let left = gate_left_under(&fixture, &mut other_store, STACK_GATE_TAG);
    assert!(jobs.round(&mut fixture.lander("[]")).unwrap().did_nothing());
    assert_stopped(&fixture, &mut other_store, left, LEFT_BY_A_FAILED_ROUND);
}

fn gate_left_under(fixture: &Fixture, store: &mut Store, tag: &str) -> jobs::JobId {
    let request = Request {
        merge_check: false,
        sandbox: None,
        command: fixture.check.command.clone(),
        dir: fixture.dir.path().to_path_buf(),
        env: BTreeMap::new(),
        output_dir: fixture.path("jobs"),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
        time_limit: None,
        tag: Some(format!("{tag}{COMMIT}:0")),
    };
    Jobs::new(store, &fixture.os)
        .launch(&request, "stack-lander", now())
        .unwrap()
        .id
}

fn assert_stopped(fixture: &Fixture, store: &mut Store, gate: jobs::JobId, why: &str) {
    let (job, moves) = Jobs::new(store, &fixture.os).show(gate).unwrap();
    assert_eq!(job.state, State::Stopped);
    assert!(moves.iter().any(|moved| moved.note == why), "{moves:?}");
}

#[test]
fn once_makes_one_round_and_says_what_failed_it() {
    assert_eq!(Fixture::new().lands("[]", true).unwrap(), ExitCode::SUCCESS);
    let failed = Fixture::new().lands("no pull requests here", true);
    assert!(
        failed
            .unwrap_err()
            .to_string()
            .contains("no pull requests here")
    );
}

#[test]
fn a_round_with_nothing_to_land_lets_its_run_run_out_of_work_and_a_failed_one_does_not() {
    let later = || now() + SignedDuration::from_hours(1);
    for (gh_says, ends) in [("[]", true), ("no pull requests here", false)] {
        let mut fixture = Fixture::new();
        let mut store = fixture.store();
        let kept_by = kept_on(&mut store, &build('a'));
        let told = Up {
            until_empty: Some(true),
            ..Up::default()
        };
        let mut runs = Runs::new(&mut store);
        let run = runs.up(&told, now()).unwrap().run;
        for lane in run.wanted_lanes() {
            let look = runs.begin_look(later()).unwrap();
            runs.found_nothing_to_do(run.id, lane, &look).unwrap();
        }
        assert_eq!(runs.end_once_out_of_work(&run, later).unwrap(), None);
        fixture.kept_by = Some(kept_by);
        let round = fixture
            .jobs(&mut store, &later)
            .round(&mut fixture.lander(gh_says));
        assert_eq!(round.is_ok(), ends, "{round:?}");
        let ended = Runs::new(&mut store)
            .end_once_out_of_work(&run, later)
            .unwrap();
        assert_eq!(ended.is_some(), ends, "{gh_says}");
    }
}

#[test]
fn a_round_that_failed_leaves_the_lander_running_until_a_signal_ends_it() {
    let fixture = Fixture::new();
    fixture.signals.send(TERM).unwrap();
    assert_eq!(
        fixture.lands("no pull requests here", false).unwrap(),
        ExitCode::from(143)
    );
}

#[test]
fn a_factory_that_names_no_stack_gate_is_told_what_to_add() {
    let dir = tempfile::tempdir().unwrap();
    let refused = crate::Factory::new("toy")
        .land_stacks(
            &test_services::Scripted::new(),
            &StackLanderArgs {
                once: true,
                idle: SignedDuration::from_mins(1),
                most: 16,
                run: None,
            },
            Path::new(dir.path()),
            &now,
            Output::of(false),
        )
        .unwrap_err();
    assert_eq!(refused.to_string(), NOT_SET_UP);
}

fn build(first: char) -> os::Build {
    os::Build::parse(&first.to_string().repeat(64)).unwrap()
}

fn kept_on(store: &mut Store, build: &os::Build) -> KeptBy {
    let up = Up {
        lanes: Some(1),
        stack_lander: Some(true),
        ..Up::default()
    };
    let run = Runs::new(store).up(&up, now()).unwrap().run;
    move_to(store, build);
    KeptBy {
        run: run.id,
        build: build.clone(),
        started_at: Some(now()),
    }
}

fn move_to(store: &mut Store, build: &os::Build) {
    let run = Runs::new(store).open_run().unwrap().unwrap();
    Runs::new(store).move_to_build(&run, build, now).unwrap();
}

#[test]
fn a_run_that_moves_during_a_gate_lets_it_finish_and_no_other_start() {
    finishes_its_gate_and_starts_no_other(|store| move_to(store, &build('b')), "another wf build");
}

#[test]
fn a_run_told_during_a_gate_to_stop_merging_lets_it_finish_and_no_other_start() {
    finishes_its_gate_and_starts_no_other(
        |store| {
            Runs::new(store).keep_stack_lander(false, now()).unwrap();
        },
        "no longer keeps a stack lander",
    );
}

fn restart(store: &mut Store) {
    let mut runs = Runs::new(store);
    let run = runs.open_run().unwrap().unwrap().id;
    let stack_lander = BTreeMap::from([(STACK_LANDER_SEAT, String::from(STACK_LANDER_ACTOR))]);
    runs.restart(run, &stack_lander, now()).unwrap();
}

#[test]
fn a_stack_lander_asked_during_a_gate_to_restart_lets_it_finish_and_no_other_start() {
    finishes_its_gate_and_starts_no_other(restart, "it was asked to restart");
}

#[test]
fn a_restarted_stack_lander_says_so_once_its_first_round_is_over() {
    let mut fixture = Fixture::new();
    let kept_by = kept_on(&mut fixture.store(), &build('a'));
    let run = kept_by.run;
    fixture.kept_by = Some(kept_by);
    let mut store = fixture.store();
    let mut runs = Runs::new(&mut store);
    let names = BTreeMap::from([(STACK_LANDER_SEAT, String::from(STACK_LANDER_ACTOR))]);
    let asked = runs.restart(run, &names, now()).unwrap();
    assert!(
        runs.starts_after_a_restart(run, STACK_LANDER_SEAT, now())
            .unwrap()
    );
    assert!(!runs.looked_since(&asked, STACK_LANDER_SEAT).unwrap());
    assert_eq!(fixture.lands("[]", true).unwrap(), ExitCode::SUCCESS);
    let runs = Runs::new(&mut store);
    assert!(runs.looked_since(&asked, STACK_LANDER_SEAT).unwrap());
}

fn finishes_its_gate_and_starts_no_other(change: fn(&mut Store), says: &str) {
    let fixture = Fixture::new();
    let kept_by = kept_on(&mut fixture.store(), &build('a'));
    let run = kept_by.run;
    let state_dir = fixture.dir.path().to_path_buf();
    fixture.os.on_start(move |_| {
        change(&mut store_in(&state_dir));
        vec![running(), ended(How::Exited { code: 0 })]
    });
    let mut store = fixture.store();
    let mut jobs = GateJobs {
        kept_by: Some(kept_by),
        ..fixture.jobs(&mut store, &now)
    };
    let asked = ToGate {
        check: StackGate::Full,
        tests: &[],
        tree: fixture.dir.path(),
        commit: COMMIT,
        files: FILES,
        pull_requests: &[3],
        still_to_land: &BTreeMap::new(),
        earlier_passes: EarlierPasses::Counted,
        passed_quickly: false,
        free_a_low_disk_before_the_start: &|| {},
        say_it_is_still_checked: &|| {},
    };
    assert!(matches!(jobs.gate(&asked).unwrap(), Gated::Passed { .. }));
    assert!(matches!(jobs.gate(&asked).unwrap(), Gated::Stopped { why } if why.contains(says)));
    assert_eq!(fixture.os.starts().len(), 1);
    let tagged = Jobs::new(&mut store, &fixture.os)
        .tagged_from(&stack_gate_tag(run))
        .unwrap();
    assert_eq!(tagged.len(), 1);
}

#[test]
fn a_kept_stack_lander_ends_to_be_looked_at_again_once_its_run_moves_restarts_it_gives_it_up_or_closes()
 {
    let look_again = ExitCode::from(os::LOOK_AGAIN_EXIT);
    let changes: [fn(&mut Store); 6] = [
        restart,
        |store| move_to(store, &build('b')),
        |store| {
            let onto = tracker::Onto {
                build: build('b'),
                replayed: None,
            };
            let mut runs = Runs::new(store).onto(onto);
            runs.up(&Up::default(), now()).unwrap();
        },
        |store| {
            let run = Runs::new(store).open_run().unwrap().unwrap();
            let later = || now() + MOMENT;
            Runs::new(store)
                .pass_on(&run, &"b".repeat(64), later)
                .unwrap();
        },
        |store| {
            let up = Up {
                stack_lander: Some(false),
                ..Up::default()
            };
            Runs::new(store).up(&up, now()).unwrap();
        },
        |store| {
            let run = Runs::new(store)
                .down(Some(jiff::SignedDuration::ZERO), now())
                .unwrap();
            assert!(Runs::new(store).close(&run, now).unwrap());
        },
    ];
    for change in changes {
        let mut fixture = Fixture::new();
        let kept_by = kept_on(&mut fixture.store(), &build('a'));
        fixture.kept_by = Some(kept_by.clone());
        assert_eq!(
            fixture.lands("[]", true).unwrap(),
            ExitCode::SUCCESS,
            "a run that did not change keeps it"
        );
        change(&mut fixture.store());
        assert_eq!(fixture.lands("[]", false).unwrap(), look_again);
        let _by_hand = lane::hold_stack_lander(fixture.dir.path(), "main").unwrap();
        let held = hold(
            fixture.dir.path(),
            "main",
            Some(&kept_by),
            &mut fixture.store(),
            MOMENT,
        );
        assert!(held.unwrap().is_err(), "it need not wait for another first");
    }
}

#[test]
fn a_kept_stack_lander_waits_for_one_started_by_hand_and_one_by_hand_is_refused() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let kept_by = kept_on(&mut store, &build('a'));
    let state_dir = fixture.dir.path();
    let by_hand = hold(state_dir, "main", None, &mut store, MOMENT)
        .unwrap()
        .unwrap();
    let refused = hold(state_dir, "main", None, &mut store, MOMENT);
    assert!(refused.unwrap_err().to_string().contains("already running"));
    let (waited, waits) = channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut store = store_in(state_dir);
            let held = hold(state_dir, "main", Some(&kept_by), &mut store, MOMENT);
            waited.send(held.unwrap().is_ok()).unwrap();
        });
        assert!(
            waits
                .recv_timeout(std::time::Duration::from_millis(50))
                .is_err()
        );
        drop(by_hand);
        assert!(waits.recv().unwrap());
    });
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "runs a lane, a lander or up under systemd"
)]
fn the_command_the_keeper_starts_asks_the_run_it_names() {
    let fixture = Fixture::new();
    let kept_by = kept_on(&mut fixture.store(), &build('a'));
    let _by_hand = lane::hold_stack_lander(fixture.dir.path(), "main").unwrap();
    let ended = crate::Factory::new("toy")
        .stack_lander(fixture.check.clone(), "gate")
        .land_stacks(
            &test_services::Scripted::new(),
            &StackLanderArgs {
                once: false,
                idle: MOMENT,
                most: 16,
                run: Some(kept_by.run.0),
            },
            fixture.dir.path(),
            &now,
            Output::of(false),
        );
    assert_eq!(
        ended.unwrap(),
        ExitCode::from(os::LOOK_AGAIN_EXIT),
        "the run is on another wf build than this one"
    );
}

fn says_it_runs(fixture: &Fixture) -> bool {
    let refs = ["for-each-ref", lane::STACK_LANDER_RUNS_REFS];
    !git(&fixture.path("origin"), &refs).trim().is_empty()
}

#[test]
fn a_lander_that_stays_says_it_runs_until_it_ends_and_one_that_makes_one_round_does_not() {
    for once in [false, true] {
        let fixture = Fixture::new();
        let mut lander = lander_of_finished(&fixture, 1);
        let origin = fixture.path("origin");
        let (seen, during_the_gate) = channel();
        let signals = fixture.signals.clone();
        fixture.os.on_start(move |_| {
            let refs = ["for-each-ref", lane::STACK_LANDER_RUNS_REFS];
            seen.send(!git(&origin, &refs).trim().is_empty()).unwrap();
            signals.send(TERM).unwrap();
            vec![running()]
        });
        let ended = land(
            &mut lander,
            &mut fixture.jobs(&mut fixture.store(), &now),
            &StackLanderArgs {
                once,
                idle: MOMENT,
                most: 16,
                run: None,
            },
            Output::of(false),
        );
        assert_eq!(ended.unwrap(), ExitCode::from(143));
        assert_eq!(during_the_gate.recv().unwrap(), !once);
        assert!(!says_it_runs(&fixture));
    }
}

#[test]
fn whoever_hands_over_is_told_when_no_stack_lander_runs() {
    let told = |stack_lander| {
        lane::HandedOver {
            pull_request: 7,
            url: String::from("https://github.test/o/r/pull/7"),
            head: String::from(COMMIT),
            onto: String::from("main"),
            stack_lander,
        }
        .human()
    };
    let missing = "No stack lander runs for main on any machine";
    assert!(told(lane::StackLanderSeen::Nowhere).contains(missing));
    let runs = told(lane::StackLanderSeen::Runs);
    assert!(!runs.contains(missing) && runs.contains(COMMIT), "{runs}");
}

#[test]
fn a_factory_without_a_stack_lander_hands_nothing_over() {
    let refused = crate::Factory::new("toy").hand_over(7, now(), Output::of(false));
    assert_eq!(refused.unwrap_err().to_string(), NOT_SET_UP);
}

const HOUR: i64 = 3600;
const STEP: i64 = 20;

fn finished_in(dir: &Path, count: u64) {
    let (repo, origin) = (dir.join("repo"), dir.join("origin"));
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "seed"]);
    let origin = origin.to_str().unwrap();
    let open: Vec<serde_json::Value> = (1..=count)
        .map(|number| {
            let branch = format!("wf/part-{number}");
            git(&repo, &["checkout", "-q", "-b", &branch, "main"]);
            std::fs::write(repo.join(format!("part-{number}.txt")), "text").unwrap();
            git(&repo, &["add", "-A"]);
            git(&repo, &["commit", "-q", "-m", &branch]);
            serde_json::json!({
                "number": number,
                "title": branch,
                "state": "OPEN",
                "isDraft": false,
                "isCrossRepository": false,
                "headRefName": branch,
                "headRefOid": git(&repo, &["rev-parse", "HEAD"]).trim(),
                "statusCheckRollup": [{ "context": "gate", "state": "SUCCESS" }],
            })
        })
        .collect();
    git(&repo, &["clone", "-q", "--bare", ".", origin]);
    git(&repo, &["remote", "add", "origin", origin]);
    git(&repo, &["fetch", "-q", "origin"]);
    let listed = serde_json::Value::from(open).to_string();
    std::fs::write(dir.join("listed.json"), listed).unwrap();
}

const MOST_FINISHED: usize = 8;

fn lander_of_finished(fixture: &Fixture, count: u64) -> StackLander {
    static MADE: [MadeOnce; MOST_FINISHED] = [const { MadeOnce::new() }; MOST_FINISHED];
    MADE[usize::try_from(count).unwrap()]
        .put_in(fixture.dir.path(), |dir| finished_in(dir, count))
        .unwrap();
    let (repo, listed) = (fixture.path("repo"), fixture.path("listed.json"));
    let gh = fixture.path("gh");
    let says = format!(
        "#!/bin/sh\nif [ \"$1\" = pr ]; then cat '{}'; fi\ncase \"$2\" in */comments) echo 'https://github.com/o/r/pull/1#issuecomment-1';; esac\n",
        listed.display()
    );
    os::write_program(&gh, says).unwrap();
    StackLander::new(
        lane::Gh {
            program: gh,
            ..lane::Gh::on(lane::VirtualClock::new(now()))
        },
        lane::Repo::new(&repo),
        fixture.dir.path(),
        "gate",
    )
}

fn stack_check_faults(fixture: &Fixture, now: Timestamp) -> Vec<crate::status::Fault> {
    faults(fixture, now, "stack_check")
}

fn faults(fixture: &Fixture, now: Timestamp, key: &str) -> Vec<crate::status::Fault> {
    let landers = crate::status::Landers {
        branch: "main",
        scopes: None,
        landing_limit: lane::LANDING_LIMIT,
        fetched_base: None,
    };
    let mut store = fixture.store();
    let shown = crate::status::status(&mut store, &fixture.os, now, None, &landers, None);
    let mut faults = shown.unwrap().faults;
    faults.retain(|fault| fault.key == key);
    faults
}

#[test]
fn a_check_that_never_gives_a_verdict_starts_a_handful_of_times_in_an_hour_and_status_says_why() {
    let fixture = Fixture::new();
    let seconds = Arc::new(AtomicI64::new(0));
    let started: Arc<Mutex<Vec<i64>>> = Arc::default();
    let (at_start, starts) = (Arc::clone(&seconds), Arc::clone(&started));
    fixture.os.on_start(move |_| {
        starts.lock().unwrap().push(at_start.load(Ordering::SeqCst));
        vec![ended(How::OutOfMemory)]
    });
    let at = |second| Timestamp::from_second(second).unwrap();
    let shown = RefCell::new(None);
    let clock = || {
        let now = seconds.fetch_add(STEP, Ordering::SeqCst) + STEP;
        if now >= HOUR && shown.borrow().is_none() {
            *shown.borrow_mut() = Some(stack_check_faults(&fixture, at(now)));
            fixture.signals.send(TERM).unwrap();
        }
        at(now)
    };
    let read = Arc::clone(&seconds);
    let mut lander = lander_of_finished(&fixture, 3)
        .reads_clock_with(move || Timestamp::from_second(read.load(Ordering::SeqCst)).unwrap());
    let ended = land(
        &mut lander,
        &mut fixture.jobs(&mut fixture.store(), &clock),
        &StackLanderArgs {
            once: false,
            idle: MOMENT,
            most: 16,
            run: None,
        },
        Output::of(false),
    );
    assert_eq!(ended.unwrap(), ExitCode::from(143));
    let started = started.lock().unwrap().clone();
    assert_eq!(started.len(), 5, "{started:?}");
    let waits: Vec<i64> = started[2..].windows(2).map(|two| two[1] - two[0]).collect();
    assert!(waits[0] >= 600 && waits[1] >= 1200, "{waits:?}");
    let faults = shown.into_inner().unwrap();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(faults[0].since >= at(started[2]) && faults[0].since < at(started[3]));
    assert!(faults[0].reason.contains("memory"), "{}", faults[0].reason);
    assert_eq!(
        stack_check_faults(&fixture, at(2 * HOUR)),
        [],
        "a stack lander that ended is not one whose check cannot run"
    );
}

fn fails_on_one_test(output: &Path, test: &str) {
    let printed = format!(
        "running 2 tests\ntest fine ... ok\ntest {test} ... FAILED\n\nfailures:\n\n---- {test} stdout ----\nit broke\n\nfailures:\n    {test}\n\ntest result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n"
    );
    std::fs::write(output, printed).unwrap();
}

#[test]
fn a_failed_group_wakes_a_wait_with_its_changes_and_test_and_its_parts_only_for_another_test() {
    let fixture = Fixture::new();
    fixture.os.on_start(|spec| {
        let holds = |part: &str| spec.dir.join(part).exists();
        let test = if holds("part-2.txt") {
            "parser::reads"
        } else if holds("part-4.txt") {
            "writer::writes"
        } else {
            return vec![ended(How::Exited { code: 0 })];
        };
        fails_on_one_test(&spec.output, test);
        vec![ended(How::Exited { code: 101 })]
    });
    let mut lander = lander_of_finished(&fixture, 4);
    let mut store = fixture.store();
    let seconds = Cell::new(0);
    let clock = || {
        seconds.set(seconds.get() + 1);
        Timestamp::from_second(seconds.get()).unwrap()
    };
    let mut jobs = fixture.jobs(&mut store, &clock);
    let reader = fixture.store();
    let mut cursor = tracker::Cursor::START;
    let mut failed = Vec::new();
    let round = lander
        .round(&mut |asked: &ToGate<'_>| {
            let gated = jobs.gate(asked)?;
            let shown = crate::status::wait_for_news(
                &reader,
                cursor,
                SignedDuration::from_mins(1),
                &lane::VirtualClock::new(clock()),
                &BTreeMap::new(),
                &|| {},
            )?;
            cursor = shown.cursor;
            let last = tracker::last_failed_stack(reader.sql()?)?;
            if matches!(gated, Gated::Failed { .. }) {
                failed.push((asked.pull_requests.to_vec(), shown, last.unwrap()));
            }
            Ok::<_, anyhow::Error>(gated)
        })
        .unwrap();
    assert_eq!(round.sent_back, [2, 4]);
    let told: Vec<(&[u64], Option<&str>)> = failed
        .iter()
        .map(|(gated, shown, last)| {
            assert_eq!(&last.failed.pull_requests, gated);
            let told = shown.items.first().map(|told| {
                assert_eq!(told.item.kind, tracker::NewsKind::StackCheckFailed);
                assert_eq!(
                    told.item.says, last.says,
                    "status says it in the same words"
                );
                assert_eq!(told.item.pull_requests.as_ref(), Some(gated));
                told.item.failures.as_ref().unwrap()[0].as_str()
            });
            assert_eq!(shown.woke, told.is_some());
            (gated.as_slice(), told)
        })
        .collect();
    assert_eq!(
        told,
        [
            (&[1, 2, 3, 4][..], Some("parser::reads")),
            (&[1, 2], None),
            (&[2], None),
            (&[3, 4], Some("writer::writes")),
            (&[4], None),
        ]
    );
    let (_, _, first) = &failed[0];
    assert_eq!(
        first.says,
        format!(
            "the stack lander's full check (suite) of #1, #2, #3, #4 failed: parser::reads. Its output is in {} (job {})",
            first.failed.output.display(),
            first.failed.job
        )
    );
    let said = |store: &mut Store| {
        let landers = crate::status::Landers {
            branch: "main",
            scopes: None,
            landing_limit: lane::LANDING_LIMIT,
            fetched_base: None,
        };
        crate::status::status(store, &fixture.os, now(), None, &landers, None)
            .unwrap()
            .human()
    };
    let (_, _, last) = failed.last().unwrap();
    assert!(said(&mut fixture.store()).contains(&last.says));
    jobs.round(&mut lander).unwrap();
    assert!(
        !said(&mut fixture.store()).contains("the stack lander's full check"),
        "each change of it has passed or gone back"
    );
}

#[test]
fn a_lander_that_ends_forgets_its_failures_unless_its_run_starts_it_again() {
    for goes_on in [true, false] {
        let mut fixture = Fixture::new();
        let mut store = fixture.store();
        let first = build('a');
        fixture.kept_by = Some(kept_on(&mut store, &first));
        let mut lander = lander_of_finished(&fixture, 1);
        let head = git(&fixture.path("repo"), &["rev-parse", "wf/part-1"]);
        let heads = BTreeMap::from([(1, head.trim().to_owned())]);
        let failed = tracker::FailedCheck {
            check: String::from("suite"),
            quick: false,
            pull_requests: vec![1],
            failures: vec![String::from("reads")],
            job: jobs::JobId(1),
            output: fixture.path("output"),
        };
        tracker::FailedStacks::new(&mut store)
            .failed(failed, heads, now())
            .unwrap();
        if goes_on {
            move_to(&mut store, &build('b'));
        } else {
            let down = Runs::new(&mut store)
                .down(Some(jiff::SignedDuration::ZERO), now())
                .unwrap();
            assert!(Runs::new(&mut store).close(&down, now).unwrap());
        }
        let args = StackLanderArgs {
            once: false,
            idle: MOMENT,
            most: 16,
            run: None,
        };
        let ended = land(
            &mut lander,
            &mut fixture.jobs(&mut store, &now),
            &args,
            Output::of(false),
        );
        assert_eq!(ended.unwrap(), ExitCode::from(os::LOOK_AGAIN_EXIT));
        let left = tracker::last_failed_stack(store.sql().unwrap()).unwrap();
        assert_eq!(left.is_some(), goes_on);
    }
}

fn a_unit_passed(fixture: &Fixture, check: &RunCheck, files: &str) {
    let mut store = fixture.store();
    let unit = tracker::Tracker::new(&mut store)
        .add("part", "", "unit", now())
        .unwrap();
    std::fs::create_dir_all(fixture.path("jobs")).unwrap();
    let request = Request {
        sandbox: None,
        command: check.command.clone(),
        dir: fixture.dir.path().to_path_buf(),
        env: BTreeMap::new(),
        output_dir: fixture.path("jobs"),
        merge_check: false,
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
        time_limit: None,
        tag: None,
    };
    let job = Jobs::new(&mut store, &fixture.os)
        .launch(&request, "lane", now())
        .unwrap()
        .id;
    let input = serde_json::json!({ "name": check.name, "command": check.command, "commit": "c1" });
    let result =
        serde_json::json!({ "check": check.name, "tree": files, "verdict": "pass", "job": job.0 });
    let sql = store.sql().unwrap();
    sql.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, 1, 1, 'check', ?2, 0)",
        rusqlite::params![unit.0, input.to_string()],
    )
    .unwrap();
    sql.execute(
        "UPDATE effect SET result = ?1, ended_at = 0 WHERE unit = ?2",
        rusqlite::params![result.to_string(), unit.0],
    )
    .unwrap();
}

#[test]
fn a_lone_pull_request_starts_no_gate_when_a_check_the_factory_calls_the_same_passed_on_its_files()
{
    let suite = |command: &str| RunCheck {
        command: vec![String::from(command)],
        ..Fixture::new().check
    };
    let table = [
        ("run-suite", vec![], 0),
        ("run-suite-loosely", vec![suite("run-suite-loosely")], 0),
        ("run-suite-loosely", vec![], 1),
    ];
    let checks = [None, Some(suite("run-quick"))];
    for ((command, same_check, gates), quick_check) in table
        .iter()
        .flat_map(|row| checks.iter().map(move |quick| (row, quick)))
    {
        let mut fixture = Fixture::new();
        fixture.same_check = same_check.clone();
        fixture.quick_check = quick_check.clone();
        let checks_a_gate = 1 + usize::from(quick_check.is_some());
        fixture
            .os
            .on_start(|_| vec![ended(How::Exited { code: 0 })]);
        let mut lander = lander_of_finished(&fixture, 1).quick_check_first(quick_check.is_some());
        let repo = fixture.path("repo");
        let files = git(&repo, &["rev-parse", "wf/part-1^{tree}"]);
        a_unit_passed(&fixture, &suite(command), files.trim());
        let before = fixture.os.starts().len();
        let seconds = Cell::new(0);
        let a_second_later = || {
            seconds.set(seconds.get() + 1);
            Timestamp::from_second(seconds.get()).unwrap()
        };
        let round = fixture
            .jobs(&mut fixture.store(), &a_second_later)
            .round(&mut lander)
            .unwrap();
        assert_eq!(round.landed.len(), 1, "{round:?}");
        assert_eq!(
            fixture.os.starts().len() - before,
            gates * checks_a_gate,
            "{command} {quick_check:?}"
        );
    }
}

const COMPANY: SignedDuration = SignedDuration::from_mins(5);

fn claims(store: &mut Store, title: &str, holder: &str) -> tracker::Claim {
    let mut tracker = tracker::Tracker::new(store);
    tracker.add(title, "", "unit", now()).unwrap();
    tracker
        .claim(holder, SignedDuration::from_hours(2), now())
        .unwrap()
        .unwrap()
}

fn lanes_run(store: &mut Store) -> tracker::Run {
    let up = Up {
        lanes: Some(2),
        ..Up::default()
    };
    Runs::new(store).up(&up, now()).unwrap().run
}

fn gates_the_tip(fixture: &Fixture, store: &mut Store, exit: i32) -> jobs::JobId {
    std::fs::create_dir_all(fixture.path("jobs")).unwrap();
    let tip = git(&fixture.path("repo"), &["rev-parse", "main"]);
    let request = Request {
        sandbox: None,
        command: fixture.check.command.clone(),
        dir: fixture.dir.path().to_path_buf(),
        env: BTreeMap::new(),
        output_dir: fixture.path("jobs"),
        merge_check: false,
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
        time_limit: None,
        tag: Some(lane::stack_gate_job_tag(None, tip.trim(), now())),
    };
    fixture
        .os
        .on_start(move |_| vec![ended(How::Exited { code: exit })]);
    let job = Jobs::new(store, &fixture.os)
        .launch(&request, "lander", now())
        .unwrap();
    Jobs::new(store, &fixture.os)
        .observe(job.id, now())
        .unwrap();
    job.id
}

fn begins_a_step(store: &Store, claim: &tracker::Claim, kind: &str, input: &str) {
    store
        .sql()
        .unwrap()
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, 1, ?3, ?4, 0)",
            rusqlite::params![claim.unit.id.0, claim.attempt, kind, input],
        )
        .unwrap();
}

#[test]
fn a_lone_change_waits_only_while_a_lane_works_on_another_and_the_run_goes_on() {
    type Before = fn(&Fixture, &mut Store);
    let lane_works = |store: &mut Store| {
        lanes_run(store);
        claims(store, "another", "lane-1");
    };
    let table: [(&str, bool, Before); 10] = [
        ("nobody works", false, |_, store| {
            lanes_run(store);
        }),
        ("a lane works", true, |_, _| {}),
        ("only an owner's session works", false, |_, store| {
            lanes_run(store);
            claims(store, "another", "claude-session-1");
        }),
        ("the lane's unit landed", false, |_, store| {
            lanes_run(store);
            let claim = claims(store, "another", "lane-1");
            begins_a_step(store, &claim, tracker::PULL_REQUEST_LANDED_STEP, "{}");
            store
                .sql()
                .unwrap()
                .execute(
                    "UPDATE effect SET result = '{}', ended_at = 0 WHERE unit = ?1",
                    [claim.unit.id.0],
                )
                .unwrap();
        }),
        (
            "the lane's session waits on a job",
            true,
            |fixture, store| {
                lanes_run(store);
                let claim = claims(store, "another", "lane-1");
                let on = tracker::WaitInput {
                    on: vec![tracker::On::Job(gates_the_tip(fixture, store, 0))],
                    wake_on_stalled: false,
                    give_up_after: None,
                };
                let input = serde_json::to_string(&on).unwrap();
                begins_a_step(store, &claim, tracker::WAIT_STEP, &input);
                tracker::Tracker::new(store)
                    .suspend(claim.unit.id, claim.attempt, "waits on a job", now())
                    .unwrap();
            },
        ),
        ("the run finishes what is in flight", false, |_, store| {
            Runs::new(store).finish(None, now()).unwrap();
        }),
        ("the run is told to stop", false, |_, store| {
            Runs::new(store).down(None, now()).unwrap();
        }),
        ("the branch fails its check", false, |fixture, store| {
            gates_the_tip(fixture, store, 101);
        }),
        ("the branch passes its check", true, |fixture, store| {
            gates_the_tip(fixture, store, 0);
        }),
        ("a check passed on the same files", false, |fixture, _| {
            let files = git(&fixture.path("repo"), &["rev-parse", "wf/part-1^{tree}"]);
            a_unit_passed(fixture, &fixture.check, files.trim());
        }),
    ];
    for (case, waits, before) in table {
        let fixture = Fixture::new();
        let mut lander = lander_of_finished(&fixture, 1).a_lone_change_waits(Some(COMPANY));
        let mut store = fixture.store();
        if !["nobody", "only", "the lane's"]
            .iter()
            .any(|start| case.starts_with(start))
        {
            lane_works(&mut store);
        }
        before(&fixture, &mut store);
        fixture
            .os
            .on_start(|_| vec![ended(How::Exited { code: 0 })]);
        let seconds = Cell::new(0);
        let a_second_later = || {
            seconds.set(seconds.get() + 1);
            Timestamp::from_second(seconds.get()).unwrap()
        };
        let round = fixture
            .jobs(&mut store, &a_second_later)
            .round(&mut lander)
            .unwrap();
        assert_eq!(
            round.waits_for_company.is_some(),
            waits,
            "{case}: {round:?}"
        );
        assert_eq!(round.landed.is_empty(), waits, "{case}: {round:?}");
    }
}

#[test]
fn a_lone_change_waits_for_nothing_while_up_moves_the_run() {
    let fixture = Fixture::new();
    let mut lander = lander_of_finished(&fixture, 1).a_lone_change_waits(Some(COMPANY));
    let mut store = fixture.store();
    lanes_run(&mut store);
    claims(&mut store, "another", "lane-1");
    let clock = lane::VirtualClock::new(now());
    let hold =
        lane::ClaimHold::begin(fixture.dir.path(), "a move", now() + COMPANY, &clock).unwrap();
    fixture
        .os
        .on_start(|_| vec![ended(How::Exited { code: 0 })]);
    let round = fixture.jobs(&mut store, &now).round(&mut lander).unwrap();
    assert_eq!(round.waits_for_company, None);
    assert_eq!(round.landed.len(), 1, "{round:?}");
    drop(hold);
}

#[test]
fn a_change_another_machine_works_on_is_company_and_one_this_machine_left_is_not() {
    for (worked_on_here, waits) in [(false, true), (true, false)] {
        let fixture = Fixture::new();
        let mut lander = lander_of_finished(&fixture, 2).a_lone_change_waits(Some(COMPANY));
        let listed = fixture.path("listed.json");
        let mut open: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&listed).unwrap()).unwrap();
        open[1]["isDraft"] = true.into();
        let mut store = fixture.store();
        lanes_run(&mut store);
        if worked_on_here {
            let claim = claims(&mut store, "another", "lane-1");
            open[1]["headRefName"] = lane::unit_branch(&store, claim.unit.id).unwrap().into();
            tracker::Tracker::new(&mut store)
                .release(claim.unit.id, claim.attempt, "not now", now())
                .unwrap();
        }
        std::fs::write(&listed, open.to_string()).unwrap();
        fixture
            .os
            .on_start(|_| vec![ended(How::Exited { code: 0 })]);
        let round = fixture.jobs(&mut store, &now).round(&mut lander).unwrap();
        assert_eq!(round.waits_for_company.is_some(), waits, "{round:?}");
    }
}

#[test]
fn a_lander_looks_again_the_moment_a_lone_change_waited_long_enough_and_status_says_until_when() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    lanes_run(&mut store);
    claims(&mut store, "another", "lane-1");
    let seconds = Arc::new(AtomicI64::new(0));
    let started: Arc<Mutex<Vec<i64>>> = Arc::default();
    let (at_start, starts) = (Arc::clone(&seconds), Arc::clone(&started));
    let signals = fixture.signals.clone();
    fixture.os.on_start(move |_| {
        starts.lock().unwrap().push(at_start.load(Ordering::SeqCst));
        signals.send(TERM).unwrap();
        vec![running()]
    });
    let shown = RefCell::new(None);
    let clock = || {
        let second = seconds.fetch_add(STEP, Ordering::SeqCst) + STEP;
        let at = Timestamp::from_second(second).unwrap();
        if second >= COMPANY.as_secs() / 2 && shown.borrow().is_none() {
            let landers = crate::status::Landers {
                branch: "main",
                scopes: None,
                landing_limit: lane::LANDING_LIMIT,
                fetched_base: None,
            };
            let mut store = fixture.store();
            let status =
                crate::status::status(&mut store, &fixture.os, at, None, &landers, None).unwrap();
            *shown.borrow_mut() = Some(status);
        }
        at
    };
    let read = Arc::clone(&seconds);
    let mut lander = lander_of_finished(&fixture, 1)
        .a_lone_change_waits(Some(COMPANY))
        .reads_clock_with(move || Timestamp::from_second(read.load(Ordering::SeqCst)).unwrap());
    let ended = land(
        &mut lander,
        &mut fixture.jobs(&mut store, &clock),
        &StackLanderArgs {
            once: false,
            idle: MOMENT,
            most: 16,
            run: None,
        },
        Output::of(false),
    );
    assert_eq!(ended.unwrap(), ExitCode::from(143));
    let started = started.lock().unwrap().clone();
    let [started] = started.as_slice() else {
        panic!("one check: {started:?}");
    };
    let waited = COMPANY.as_secs()..COMPANY.as_secs() + 10 * STEP;
    assert!(waited.contains(started), "{started}");
    let shown = shown.into_inner().unwrap();
    let alone = shown.waits_for_company.clone().unwrap();
    assert_eq!(alone.pull_request, 1);
    let line = super::waits_in_words(&alone);
    assert!(line.contains("#1 is finished and waits for company until "));
    assert!(shown.human().contains(&line), "{}", shown.human());
}

#[test]
fn a_lander_looks_again_the_moment_the_settling_it_waits_for_ended() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let mut jobs = fixture.jobs(&mut store, &now);
    let ended = jobs.told_to_end_within(SignedDuration::from_hours(1), &|| false);
    assert_eq!(ended.unwrap(), None);
}

#[test]
fn status_and_the_round_say_which_settling_the_next_stack_waits_for_and_until_when() {
    let fixture = Fixture::new();
    let until = now() + lane::A_SETTLING_IS_WAITED_FOR;
    let settling = lane::WaitsForSettling {
        pull_request: 7,
        since: now(),
        until,
    };
    let kept = serde_json::json!({"alone": null, "settling": settling});
    std::fs::write(fixture.path(lane::COMPANY_WAIT_FILE), kept.to_string()).unwrap();
    let landers = crate::status::Landers {
        branch: "main",
        scopes: None,
        landing_limit: lane::LANDING_LIMIT,
        fetched_base: None,
    };
    let line = super::waits_for_settling_in_words(&settling);
    assert!(line.contains("the conflict of #7"), "{line}");
    assert!(line.contains(&crate::up::local_time(until)), "{line}");
    let mut store = fixture.store();
    for (at, says) in [(now(), true), (until, false)] {
        let shown =
            crate::status::status(&mut store, &fixture.os, at, None, &landers, None).unwrap();
        assert_eq!(shown.human().contains(&line), says, "{}", shown.human());
    }
    let round = StackRound {
        waits_for_settling: Some(settling),
        ..StackRound::default()
    };
    assert_eq!(round.human(), line);
}

#[test]
fn a_round_says_why_a_pull_request_whose_file_could_not_be_written_again_was_left_out() {
    let round = StackRound {
        not_written_again: [(7, String::from("`make list` ended with exit 2"))].into(),
        ..StackRound::default()
    };
    assert!(!round.did_nothing());
    assert_eq!(round.human(), "left out #7: `make list` ended with exit 2");
}

fn settles(fixture: &Fixture) -> Settling {
    settles_by(fixture, &now)
}

fn settles_by(fixture: &Fixture, clock: &dyn Fn() -> Timestamp) -> Settling {
    fixture
        .jobs(&mut fixture.store(), clock)
        .settle(&ToSettle {
            tree: fixture.dir.path(),
            pull_request: 3,
            head: COMMIT,
            onto: FILES,
            conflicted: &[String::from("list.txt")],
            reused: &[],
            free_a_low_disk_before_the_start: &|| {},
        })
        .unwrap()
}

#[test]
fn a_conflict_is_settled_by_a_job_in_its_tree_that_gets_no_more_of_the_processor_than_others() {
    let fixture = Fixture::new();
    fixture
        .os
        .on_start(|_| vec![ended(How::Exited { code: 0 })]);
    assert_eq!(settles(&fixture), Settling::BothSidesKept);
    let starts = fixture.os.starts();
    assert_eq!(starts[0].command, ["run-suite"]);
    assert_eq!(starts[0].dir, fixture.dir.path());
    assert_ne!(starts[0].cpu_weight, Some(400));
    let mut store = fixture.store();
    let jobs = Jobs::new(&mut store, &fixture.os);
    assert_eq!(jobs.tagged_from(CONFLICT_TAG).unwrap().len(), 1);
    assert_eq!(jobs.tagged_from(STACK_GATE_TAG).unwrap().len(), 0);
}

#[test]
fn a_conflict_that_was_all_solved_before_is_judged_by_its_own_check() {
    let mut fixture = Fixture::new();
    fixture.reused_check = Some(RunCheck {
        command: vec![String::from("only-compile")],
        ..fixture.check.clone()
    });
    fixture
        .os
        .on_start(|_| vec![ended(How::Exited { code: 0 })]);
    let solved = [String::from("list.txt")];
    let mut store = fixture.store();
    let mut jobs = fixture.jobs(&mut store, &now);
    for (conflicted, reused) in [(&[][..], &solved[..]), (&solved, &[])] {
        let settling = jobs.settle(&ToSettle {
            tree: fixture.dir.path(),
            pull_request: 3,
            head: COMMIT,
            onto: FILES,
            conflicted,
            reused,
            free_a_low_disk_before_the_start: &|| {},
        });
        assert_eq!(settling.unwrap(), Settling::BothSidesKept);
    }
    let starts = fixture.os.starts();
    let commands = starts.iter().map(|start| start.command.join(" "));
    assert_eq!(commands.collect::<Vec<_>>(), ["only-compile", "run-suite"]);
}

#[test]
fn only_a_command_that_judged_a_conflict_says_it_is_not_settled_and_any_other_end_says_it_could_not_run()
 {
    let judged = i32::from(lane::NOT_SETTLED_EXIT);
    for how in [judged, 1, 75, 101, 127]
        .map(|code| How::Exited { code })
        .into_iter()
        .chain([How::OutOfMemory, How::Signaled { signal: 9 }])
    {
        let fixture = Fixture::new();
        fixture.os.on_start(move |spec| {
            std::fs::write(&spec.output, "what it printed\n").unwrap();
            vec![ended(how)]
        });
        let (was_judged, why) = match settles(&fixture) {
            Settling::NotSettled { why } => (true, why),
            Settling::CouldNotRun { why } => (false, why),
            other => panic!("a job that ended {how:?} gave {other:?}"),
        };
        assert_eq!(was_judged, how == How::Exited { code: judged }, "{how:?}");
        assert!(why.contains("what it printed"), "{why}");
    }
}

#[test]
fn a_command_stopped_at_its_time_limit_has_not_settled_the_conflict() {
    let mut fixture = Fixture::new();
    fixture.check.time_limit = SignedDuration::from_mins(3);
    fixture.os.on_start(|_| {
        vec![Observed::Ended(End {
            how: How::Signaled { signal: TERM },
            ended_at: None,
            memory_peak: None,
            cpu_ns: None,
            timed_out: true,
            asleep: None,
        })]
    });
    let minutes = Cell::new(0);
    let clock = || {
        minutes.set(minutes.get() + 3);
        now() + SignedDuration::from_mins(minutes.get())
    };
    let settling = settles_by(&fixture, &clock);
    let Settling::NotSettled { why } = settling else {
        panic!("{settling:?}");
    };
    assert!(why.contains("stopped at its limit of 3m"), "{why}");
}

#[test]
fn a_signal_stops_the_job_that_settles_a_conflict_and_gives_no_verdict_on_it() {
    let fixture = Fixture::new();
    let signals = fixture.signals.clone();
    fixture.os.on_start(move |_| {
        signals.send(TERM).unwrap();
        vec![running()]
    });
    assert!(matches!(settles(&fixture), Settling::Interrupted { .. }));
    let mut store = fixture.store();
    let jobs = Jobs::new(&mut store, &fixture.os)
        .tagged_from(CONFLICT_TAG)
        .unwrap();
    assert_eq!(jobs[0].state, State::Stopped);
}

fn commits_a_list(repo: &Path, text: &str) -> String {
    std::fs::write(repo.join("list.txt"), text).unwrap();
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", text.trim_end()]);
    git(repo, &["rev-parse", "HEAD"]).trim_end().to_owned()
}

fn finished_pull_request(repo: &Path, number: u64) -> serde_json::Value {
    let branch = [tracker::BRANCH_PREFIX, "pull-request-", &number.to_string()].concat();
    git(repo, &["checkout", "-q", "-b", &branch, "main"]);
    let head = commits_a_list(repo, &format!("first\n{number}\n"));
    git(repo, &["push", "-q", "origin", &branch]);
    git(repo, &["checkout", "-q", "main"]);
    serde_json::json!({
        "number": number,
        "url": format!("https://github.com/o/r/pull/{number}"),
        "title": branch,
        "state": "OPEN",
        "isDraft": false,
        "isCrossRepository": false,
        "headRefName": branch,
        "headRefOid": head,
        "mergeable": "MERGEABLE",
        "statusCheckRollup": [{"__typename": "StatusContext", "context": "gate", "state": "SUCCESS"}],
        "reviews": [],
    })
}

#[test]
fn beside_the_lander_a_thread_settles_the_next_conflict_and_stops_its_job_when_the_lander_ends() {
    let fixture = Fixture::new();
    fixture.os.on_start(|_| vec![running()]);
    std::fs::create_dir_all(fixture.path("jobs")).unwrap();
    let left = gate_left_under(&fixture, &mut fixture.store(), CONFLICT_TAG);
    let (root, origin) = (fixture.path("repo"), fixture.path("origin.git"));
    git(
        fixture.dir.path(),
        &["init", "-q", "--bare", "-b", "main", "origin.git"],
    );
    git(fixture.dir.path(), &["init", "-q", "-b", "main", "repo"]);
    git(
        &root,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    commits_a_list(&root, "first\n");
    git(&root, &["push", "-q", "-u", "origin", "main"]);
    let open = [1, 2].map(|number| finished_pull_request(&root, number));
    std::fs::write(
        fixture.path("open.json"),
        serde_json::to_string(&open).unwrap(),
    )
    .unwrap();
    let gh = fixture.path("gh");
    let shows = format!("#!/bin/sh\ncat '{}'\n", fixture.path("open.json").display());
    os::write_program(&gh, shows).unwrap();
    let os = Arc::new(fixture.os);
    let beside = SettlesConflicts {
        os: os.clone(),
        with: RunCheck {
            command: vec![String::from("settle")],
            ..fixture.check
        },
        gh: lane::Gh {
            program: gh,
            ..lane::Gh::on(lane::VirtualClock::new(now()))
        },
        repo: lane::Repo::new(&root),
        state_dir: fixture.dir.path().to_path_buf(),
        gate_status: String::from("gate"),
        checks_reused_with: None,
        keeps_at_most: 1 << 30,
        resolvers: Vec::new(),
        policy: Policy::default(),
        env: BTreeMap::new(),
        poll: MOMENT,
    }
    .starts(MOMENT);
    let settles = || {
        os.starts()
            .into_iter()
            .find(|start| start.command == ["settle"])
    };
    let start = (0..60_000)
        .find_map(|_| {
            std::thread::sleep(MOMENT.unsigned_abs());
            settles()
        })
        .expect("no conflict was handed on within a minute");
    assert!(start.dir.ends_with("stack-lander/conflicts"));
    assert_eq!(
        start.env.get(lane::WF_STATE_DIR).map(Path::new),
        Some(fixture.dir.path()),
        "a command that opens the default state meets another run's"
    );
    let merged = std::fs::read_to_string(start.dir.join("list.txt")).unwrap();
    assert!(merged.contains("<<<<<<<"), "{merged}");
    drop(beside);
    let mut store = store_in(fixture.dir.path());
    let jobs = Jobs::new(&mut store, &*os);
    let of_conflicts = jobs.tagged_from(CONFLICT_TAG).unwrap();
    assert!(of_conflicts.len() == 2 && of_conflicts.iter().all(|job| job.state == State::Stopped));
    let (_, moves) = jobs.show(left).unwrap();
    assert!(
        moves
            .iter()
            .any(|moved| moved.note == LEFT_BY_AN_EARLIER_LANDER)
    );
}

#[test]
fn a_conflict_the_machine_has_no_room_for_waits_no_longer_than_it_says() {
    let mut fixture = Fixture::new();
    fixture.check.memory_needed = Some(8 << 30);
    fixture.os.set_available(Memory::Known { bytes: 1 << 30 });
    let minutes = Cell::new(0);
    let clock = || {
        minutes.set(minutes.get() + 1);
        now() + SignedDuration::from_mins(minutes.get())
    };
    let settling = settles_by(&fixture, &clock);
    let Settling::CouldNotRun { why } = settling else {
        panic!("{settling:?}");
    };
    assert!(why.contains("no room for it for 10m"), "{why}");
    assert!(fixture.os.starts().is_empty());
}

#[test]
fn a_conflict_that_waits_for_disk_space_has_it_freed_and_never_once_it_is_being_settled() {
    let fixture = Fixture::new();
    fixture
        .os
        .on_start(|_| vec![running(), ended(How::Exited { code: 0 })]);
    let disk = |free| {
        let total = 1000 << 30;
        fixture.os.set_disk(Ok(os::Disk { free, total }));
    };
    disk(1 << 30);
    let looks = Cell::new(0);
    let free = || {
        assert_eq!(fixture.os.starts().len(), 0, "a session settles it");
        looks.set(looks.get() + 1);
        if looks.get() == 3 {
            disk(500 << 30);
        }
    };
    let settling = fixture.jobs(&mut fixture.store(), &now).settle(&ToSettle {
        tree: fixture.dir.path(),
        pull_request: 3,
        head: COMMIT,
        onto: FILES,
        conflicted: &[String::from("list.txt")],
        reused: &[],
        free_a_low_disk_before_the_start: &free,
    });
    assert_eq!(settling.unwrap(), Settling::BothSidesKept);
    assert_eq!(looks.get(), 3);
    assert_eq!(fixture.os.starts().len(), 1);
}

#[test]
fn a_job_that_outlived_its_failed_look_is_stopped_before_the_next_look_touches_the_tree() {
    let fixture = Fixture::new();
    fixture.os.on_start(|_| vec![running()]);
    std::fs::create_dir_all(fixture.path("jobs")).unwrap();
    let (mut store, mut other_store) = (fixture.store(), fixture.store());
    let mut jobs = fixture.jobs(&mut store, &now);
    let mut settler =
        lane::ConflictSettler::new(fixture.lander("not json"), lane::Conflicts::new());
    assert!(jobs.settles_the_next(&mut settler).is_err());
    let left = gate_left_under(&fixture, &mut other_store, CONFLICT_TAG);
    assert!(jobs.settles_the_next(&mut settler).is_err());
    assert_stopped(&fixture, &mut other_store, left, LEFT_BY_A_FAILED_ROUND);
}

#[test]
fn status_says_why_the_command_that_settles_conflicts_cannot_run_until_the_lander_ends() {
    let fixture = Fixture::new();
    fixture.os.on_start(|spec| {
        std::fs::write(&spec.output, "cannot open the state\n").unwrap();
        vec![ended(How::Exited { code: 1 })]
    });
    let (mut store, repo) = (fixture.store(), fixture.path("repo"));
    let lander = lander_of_finished(&fixture, 1).reads_clock_with(now);
    git(&repo, &["checkout", "-q", "main"]);
    std::fs::write(repo.join("part-1.txt"), "another").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "another"]);
    git(&repo, &["push", "-q", "origin", "main"]);
    let mut settler = lane::ConflictSettler::new(lander, lane::Conflicts::new());
    let turned = fixture
        .jobs(&mut store, &now)
        .settles_the_next(&mut settler);
    assert!(matches!(turned, Ok(lane::Turn::CouldNotRun { .. })));
    let standing = faults(&fixture, now(), "settle_command");
    assert_eq!(standing.len(), 1);
    let reason = &standing[0].reason;
    assert!(reason.contains("cannot open the state"), "{reason}");
    drop(settler);
    assert_eq!(faults(&fixture, now(), "settle_command"), []);
}

const BUILT: usize = 1 << 20;

fn built_in_its_trees(fixture: &Fixture) -> [PathBuf; 2] {
    [lane::STACK_LANDER_TREE, lane::STACK_LANDER_CONFLICTS_TREE].map(|name| {
        let tree = fixture.path(lane::STACK_LANDER_DIR).join(name);
        let target = tree.join("target");
        std::fs::create_dir_all(&target).unwrap();
        git(&tree, &["init", "-q"]);
        std::fs::write(tree.join(".gitignore"), "target/\n").unwrap();
        std::fs::write(tree.join("kept.txt"), "text").unwrap();
        std::fs::write(target.join("built"), vec![7; BUILT]).unwrap();
        target
    })
}

fn gives_it_up(store: &mut Store) {
    let up = Up {
        stack_lander: Some(false),
        ..Up::default()
    };
    Runs::new(store).up(&up, now()).unwrap();
}

fn closes(store: &mut Store) {
    let down = Runs::new(store)
        .down(Some(SignedDuration::ZERO), now())
        .unwrap();
    assert!(Runs::new(store).close(&down, now).unwrap());
}

#[derive(Default, Clone)]
struct BytesFreed(Arc<Mutex<Vec<u64>>>);

impl tracing::field::Visit for BytesFreed {
    fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
        if field.name() == "bytes_freed" {
            self.0.lock().unwrap().push(value);
        }
    }

    fn record_debug(&mut self, _: &tracing::field::Field, _: &dyn std::fmt::Debug) {}
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for BytesFreed {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        if event.metadata().name() == "stack_lander.gave_back_builds" {
            event.record(&mut self.clone());
        }
    }
}

#[test]
fn a_stack_lander_gives_back_its_builds_only_when_its_run_keeps_none_any_more() {
    type Change = fn(&mut Store);
    let changes: [(Change, bool); 3] = [
        (gives_it_up, true),
        (closes, true),
        (|store| move_to(store, &build('b')), false),
    ];
    for (change, gives_back) in changes {
        let mut fixture = Fixture::new();
        let mut store = fixture.store();
        fixture.kept_by = Some(kept_on(&mut store, &build('a')));
        let targets = built_in_its_trees(&fixture);
        let held = lane::hold_stack_lander(fixture.dir.path(), "main").unwrap();
        change(&mut store);
        let mut lander = fixture.lander("[]").reads_disk_with(|_| {
            Ok(os::Disk {
                free: 500 << 30,
                total: 1000 << 30,
            })
        });
        let freed = BytesFreed::default();
        let ended = test_log::captured_by(freed.clone(), || {
            land_and_give_back(
                &held,
                &mut lander,
                None,
                &mut fixture.jobs(&mut store, &now),
                &StackLanderArgs {
                    once: false,
                    idle: MOMENT,
                    most: 16,
                    run: None,
                },
                Output::of(false),
            )
        });
        assert_eq!(ended.unwrap(), ExitCode::from(os::LOOK_AGAIN_EXIT));
        for target in targets {
            assert_eq!(target.exists(), !gives_back, "{}", target.display());
            assert!(target.with_file_name("kept.txt").exists());
        }
        let freed = freed.0.lock().unwrap();
        assert_eq!(freed.len(), if gives_back { 2 } else { 0 });
        assert!(
            freed.iter().all(|bytes| *bytes >= BUILT as u64),
            "{freed:?}"
        );
    }
}

fn left_builds_of(fixture: &Fixture) -> LeftBuilds {
    let state_dir = fixture.dir.path().to_path_buf();
    LeftBuilds::new(move || {
        let os = Scripted::new();
        os.on_stop(|_| Some(ended(How::Signaled { signal: TERM })));
        give_back_what_was_left(&state_dir, "main", &os, MOMENT)
    })
}

#[test]
fn the_keeper_gives_back_what_a_killed_stack_lander_left_once_its_run_keeps_none() {
    for closed in [false, true] {
        let fixture = Fixture::new();
        fixture.os.on_start(|_| vec![running()]);
        let mut store = fixture.store();
        let run = kept_on(&mut store, &build('a')).run;
        let targets = built_in_its_trees(&fixture);
        std::fs::create_dir_all(fixture.path("jobs")).unwrap();
        let gate = gate_left_under(&fixture, &mut store, STACK_GATE_TAG);
        let mut left = left_builds_of(&fixture);
        left.look(&mut store, &lane::Kept::Keeping(run));
        left.waits();
        assert!(
            targets.iter().all(|target| target.exists()),
            "the run starts a stack lander again"
        );
        if closed {
            closes(&mut store);
            left.look(&mut store, &lane::Kept::Closed(run));
        } else {
            gives_it_up(&mut store);
            left.look(&mut store, &lane::Kept::Keeping(run));
            left.waits();
        }
        assert!(!targets.iter().any(|target| target.exists()));
        let (gate, _) = Jobs::new(&mut store, &fixture.os).show(gate).unwrap();
        assert_eq!(
            gate.state,
            State::Stopped,
            "no job builds in a tree it empties"
        );
    }
}

#[test]
fn nothing_is_given_back_while_another_process_holds_the_stack_landers_lock() {
    let fixture = Fixture::new();
    let mut store = fixture.store();
    let run = kept_on(&mut store, &build('a')).run;
    gives_it_up(&mut store);
    let targets = built_in_its_trees(&fixture);
    let by_another = lane::hold_stack_lander(fixture.dir.path(), "main").unwrap();
    let mut left = left_builds_of(&fixture);
    left.look(&mut store, &lane::Kept::Keeping(run));
    left.waits();
    assert!(targets.iter().all(|target| target.exists()));
    drop(by_another);
    let mut next_keeper = left_builds_of(&fixture);
    next_keeper.look(&mut store, &lane::Kept::Keeping(run));
    next_keeper.waits();
    assert!(!targets.iter().any(|target| target.exists()));
}

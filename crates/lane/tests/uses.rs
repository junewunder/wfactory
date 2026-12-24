#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use jiff::{SignedDuration, Timestamp};
use lane::{Build, Built, Check, Clock, Cx, Keeps, Keyed, RunCheck, Said, Verdict};
use os::{JobSpec, Observed};
use support::crash_points::{
    Swept, at_no_point_and_then_every_point, at_no_point_and_then_every_point_in,
};
use support::{Harness, PanicAt, SessionPlan, exited, quiet_crashes, starts_of};
use tracker::{Claim, Tracker};

const MAKE: &str = "make-out";
const USE: &str = "use-out";

fn out_build() -> Build {
    Build {
        name: String::from("out"),
        command: vec![String::from(MAKE)],
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: Keyed::reads(["greeting.txt"]).unwrap(),
        keeps: Keeps::new(["out/**"]).unwrap(),
    }
}

fn uses(reads: &[&str], builds: Vec<Build>) -> RunCheck {
    RunCheck {
        keyed: Some(
            Keyed::reads(reads.iter().copied())
                .unwrap()
                .uses(builds)
                .unwrap(),
        ),
        ..support::run_check("uses out", USE)
    }
}

fn uses_out() -> RunCheck {
    uses(&["notes.txt"], vec![out_build()])
}

fn writes_out(dir: &Path, library: &str) {
    std::fs::create_dir_all(dir.join("out")).unwrap();
    std::fs::write(dir.join("out/lib.a"), library).unwrap();
}

fn builds(harness: &Harness, then: Vec<Observed>) {
    harness.check_does(MAKE, move |spec: &JobSpec| {
        writes_out(&spec.dir, "built");
        then.clone()
    });
}

fn unit_writing(harness: &Harness, title: &str, writes: &[(&str, &str)]) -> Claim {
    let mut store = harness.store();
    tracker::Tracker::new(&mut store)
        .add(title, "Check it.", "unit", harness.clock.now())
        .unwrap();
    let claim = harness.claim_next("lane");
    harness.plan(SessionPlan {
        writes: writes
            .iter()
            .map(|(file, content)| ((*file).to_owned(), (*content).to_owned()))
            .collect(),
        ..SessionPlan::writes("unused.txt", "")
    });
    let mut setup = harness.setup_on(&mut store, &harness.worker, &*harness.clock);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    cx.session(&workspace, &support::ask("write it")).unwrap();
    claim
}

fn unit(harness: &Harness, title: &str) -> Claim {
    unit_writing(
        harness,
        title,
        &[("greeting.txt", "hello, world"), ("notes.txt", "notes")],
    )
}

fn checked_on(harness: &Harness, claim: &Claim, clock: &dyn Clock, check: &RunCheck) -> Verdict {
    let mut store = harness.store();
    let mut setup = harness.setup_on(&mut store, &harness.worker, clock);
    let mut cx = Cx::new(&mut setup, claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("write it")).unwrap()
    else {
        panic!("not done");
    };
    cx.check(&workspace, &candidate, &[Check::Run(check.clone())])
        .unwrap()
}

fn checked(harness: &Harness, claim: &Claim) -> Verdict {
    checked_on(harness, claim, &*harness.clock, &uses_out())
}

fn kinds_of(harness: &Harness, claim: &Claim) -> Vec<String> {
    harness
        .sql()
        .prepare("SELECT kind FROM effect WHERE unit = ?1 ORDER BY seq")
        .unwrap()
        .query_map([claim.unit.id.0], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn keys_of_checks(harness: &Harness) -> Vec<(String, String)> {
    harness
        .sql()
        .prepare("SELECT key, verdict FROM check_run ORDER BY effect")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn tidy(harness: &Harness) {
    let mut store = harness.store();
    lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap();
}

fn unused_for_long(harness: &Harness) {
    harness
        .clock
        .advance(lane::DEFAULT_BUILDS_KEPT_UNUSED + SignedDuration::from_hours(1));
    tidy(harness);
}

fn passes_if_it_finds(harness: &Harness, library: &'static str) -> Arc<Mutex<Vec<String>>> {
    let found: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = found.clone();
    harness.check_does(USE, move |spec: &JobSpec| {
        let read = std::fs::read_to_string(spec.dir.join("out/lib.a")).unwrap_or_default();
        seen.lock().unwrap().push(read.clone());
        if read == library {
            vec![exited(0)]
        } else {
            vec![exited(1)]
        }
    });
    found
}

#[test]
fn a_check_that_uses_a_missing_build_builds_it_first_as_a_step_of_its_own_and_finds_its_files_at_their_paths()
 {
    let harness = Harness::new();
    builds(&harness, vec![exited(0)]);
    let found = passes_if_it_finds(&harness, "built");
    let first = unit(&harness, "first");
    let verdict = checked(&harness, &first);
    assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
    assert_eq!(*found.lock().unwrap(), ["built"]);
    let kinds = kinds_of(&harness, &first);
    assert_eq!(kinds[kinds.len() - 2..], ["build", "check"], "{kinds:?}");
    let ran_in = &starts_of(&harness, USE)[0].dir;
    assert!(!ran_in.join("out/lib.a").exists(), "the tree is removed");
    let second = unit(&harness, "second");
    let verdict = checked(&harness, &second);
    assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
    assert_eq!(starts_of(&harness, USE).len(), 1, "the second check ran");
    assert_eq!(starts_of(&harness, MAKE).len(), 1, "the build ran again");
    let kinds = kinds_of(&harness, &second);
    assert!(!kinds.contains(&String::from("build")), "{kinds:?}");
    let rows = keys_of_checks(&harness);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].0, rows[1].0);
}

#[test]
fn a_build_whose_output_bytes_differ_between_runs_does_not_change_the_key_of_what_uses_it_and_a_change_to_a_file_it_reads_does()
 {
    let harness = Harness::new();
    let runs = Arc::new(AtomicU32::new(0));
    let counted = runs.clone();
    harness.check_does(MAKE, move |spec: &JobSpec| {
        writes_out(
            &spec.dir,
            &format!("built at run {}", counted.fetch_add(1, Ordering::SeqCst)),
        );
        vec![exited(0)]
    });
    harness.check_ends(USE, vec![exited(1)]);
    let first = unit(&harness, "first");
    checked(&harness, &first);
    unused_for_long(&harness);
    let second = unit(&harness, "second");
    checked(&harness, &second);
    assert_eq!(starts_of(&harness, MAKE).len(), 2);
    let other = unit_writing(
        &harness,
        "other greeting",
        &[("greeting.txt", "hello, other"), ("notes.txt", "notes")],
    );
    checked(&harness, &other);
    let rows = keys_of_checks(&harness);
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert_eq!(rows[0].0, rows[1].0, "the output bytes moved the key");
    assert_ne!(rows[1].0, rows[2].0, "a file the build reads did not");
}

#[test]
fn a_build_that_fails_is_the_failure_of_the_check_that_uses_it_and_names_the_build() {
    let harness = Harness::new();
    harness.check_does(MAKE, |spec: &JobSpec| {
        std::fs::write(&spec.output, "the compiler said no\n").unwrap();
        vec![exited(2)]
    });
    harness.check_ends(USE, vec![exited(0)]);
    let first = unit(&harness, "first");
    let Verdict::Fail(findings) = checked(&harness, &first) else {
        panic!("not failed");
    };
    assert_eq!(findings.check, "uses out");
    assert_eq!(findings.exit, Some(2));
    assert!(
        findings.why.contains("the build out it uses failed"),
        "{}",
        findings.why
    );
    assert!(
        findings.output_tail.contains("the compiler said no"),
        "{}",
        findings.output_tail
    );
    assert!(starts_of(&harness, USE).is_empty());
}

#[test]
fn a_build_with_no_verdict_is_the_check_s_no_verdict() {
    let harness = Harness::new();
    harness.check_ends(MAKE, vec![exited(127)]);
    harness.check_ends(USE, vec![exited(0)]);
    let first = unit(&harness, "first");
    let Verdict::NoVerdict { check, why } = checked(&harness, &first) else {
        panic!("not without a verdict");
    };
    assert_eq!(check, "uses out");
    assert!(
        why.contains("the build out it uses gave no verdict"),
        "{why}"
    );
    assert!(starts_of(&harness, USE).is_empty());
}

#[test]
fn a_kept_file_at_the_path_of_a_selected_file_is_refused_by_name_and_nothing_ran() {
    let harness = Harness::new();
    builds(&harness, vec![exited(0)]);
    harness.check_ends(USE, vec![exited(0)]);
    harness.check_does("make-flat", |spec: &JobSpec| {
        std::fs::write(spec.dir.join("flat.a"), "built").unwrap();
        vec![exited(0)]
    });
    let flat = Build {
        name: String::from("flat"),
        command: vec![String::from("make-flat")],
        keeps: Keeps::new(["*.a"]).unwrap(),
        ..out_build()
    };
    let first = unit_writing(
        &harness,
        "first",
        &[("greeting.txt", "hello, world"), ("flat.a", "tracked")],
    );
    let check = uses(&["flat.a"], vec![flat]);
    let verdict = checked_on(&harness, &first, &*harness.clock, &check);
    let Verdict::NoVerdict { check, why } = verdict else {
        panic!("{verdict:?}");
    };
    assert_eq!(check, "uses out");
    assert!(
        why.contains("the build flat keeps flat.a") && why.contains("a file the step reads"),
        "{why}"
    );
    assert!(starts_of(&harness, USE).is_empty());
}

#[test]
fn a_kept_file_at_the_path_of_another_used_build_s_kept_file_is_refused_by_name_and_nothing_ran() {
    let harness = Harness::new();
    builds(&harness, vec![exited(0)]);
    harness.check_does("make-again", |spec: &JobSpec| {
        writes_out(&spec.dir, "again");
        vec![exited(0)]
    });
    harness.check_ends(USE, vec![exited(0)]);
    let again = Build {
        name: String::from("again"),
        command: vec![String::from("make-again")],
        ..out_build()
    };
    let first = unit(&harness, "first");
    let check = uses(&["notes.txt"], vec![out_build(), again]);
    let verdict = checked_on(&harness, &first, &*harness.clock, &check);
    let Verdict::NoVerdict { why, .. } = verdict else {
        panic!("{verdict:?}");
    };
    assert!(
        why.contains("the build again keeps out/lib.a")
            && why.contains("a file the build out keeps"),
        "{why}"
    );
    assert!(starts_of(&harness, USE).is_empty());
}

fn time_of(path: &Path) -> Timestamp {
    Timestamp::try_from(std::fs::metadata(path).unwrap().modified().unwrap()).unwrap()
}

#[test]
fn placed_files_keep_their_time_while_the_key_does_and_get_a_newer_one_when_it_changes() {
    let harness = Harness::new();
    builds(&harness, vec![exited(0)]);
    let times: Arc<Mutex<Vec<Timestamp>>> = Arc::default();
    let seen = times.clone();
    harness.check_does(USE, move |spec: &JobSpec| {
        seen.lock()
            .unwrap()
            .push(time_of(&spec.dir.join("out/lib.a")));
        vec![exited(1)]
    });
    let first = unit(&harness, "first");
    checked(&harness, &first);
    harness.clock.advance(SignedDuration::from_hours(1));
    let second = unit(&harness, "second");
    checked(&harness, &second);
    harness.clock.advance(SignedDuration::from_hours(1));
    let other = unit_writing(
        &harness,
        "other greeting",
        &[("greeting.txt", "hello, other"), ("notes.txt", "notes")],
    );
    checked(&harness, &other);
    assert_eq!(starts_of(&harness, MAKE).len(), 2);
    let times = times.lock().unwrap();
    assert_eq!(times.len(), 3);
    assert_eq!(times[0], times[1], "the key did not change");
    assert!(times[2] > times[1], "{} then {}", times[1], times[2]);
}

#[test]
fn a_cycle_or_two_used_builds_of_one_name_are_refused_by_name_when_built_and_when_run() {
    let other_out = Build {
        command: vec![String::from("make-other")],
        ..out_build()
    };
    let twice = Keyed::reads(["notes.txt"])
        .unwrap()
        .uses([out_build(), other_out.clone()])
        .unwrap_err();
    assert!(
        matches!(&twice, lane::Error::TwoBuildsOfOneName { name } if name == "out"),
        "{twice}"
    );
    let middle = Build {
        name: String::from("middle"),
        keyed: Keyed::reads(["greeting.txt"])
            .unwrap()
            .uses([other_out])
            .unwrap(),
        ..out_build()
    };
    let top = Build {
        keyed: Keyed::reads(["greeting.txt"])
            .unwrap()
            .uses([middle.clone()])
            .unwrap(),
        ..out_build()
    };
    let harness = Harness::new();
    let first = unit(&harness, "first");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &first);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("write it")).unwrap()
    else {
        panic!("not done");
    };
    let refused = cx.build(&candidate, &top).unwrap_err();
    assert!(
        refused.to_string().contains("out uses middle uses out"),
        "{refused}"
    );
    let cycle = Keyed::reads(["notes.txt"])
        .unwrap()
        .uses([top])
        .unwrap_err();
    assert!(
        cycle.to_string().contains("out uses middle uses out"),
        "{cycle}"
    );
    drop(cx);
    let effects = support::effects(&harness);
    assert!(effects.iter().all(|(_, _, kind, _)| kind != "build"));
}

#[test]
fn a_build_that_uses_a_build_builds_what_it_uses_first_and_finds_its_files() {
    let harness = Harness::new();
    builds(&harness, vec![exited(0)]);
    let found: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = found.clone();
    harness.check_does("make-on-top", move |spec: &JobSpec| {
        let read = std::fs::read_to_string(spec.dir.join("out/lib.a")).unwrap_or_default();
        seen.lock().unwrap().push(read);
        std::fs::create_dir_all(spec.dir.join("top")).unwrap();
        std::fs::write(spec.dir.join("top/app"), "app").unwrap();
        vec![exited(0)]
    });
    let on_top = Build {
        name: String::from("on top"),
        command: vec![String::from("make-on-top")],
        keyed: Keyed::reads(["notes.txt"])
            .unwrap()
            .uses([out_build()])
            .unwrap(),
        keeps: Keeps::new(["top/**"]).unwrap(),
        ..out_build()
    };
    let first = unit(&harness, "first");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &first);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("write it")).unwrap()
    else {
        panic!("not done");
    };
    let built = cx.build(&candidate, &on_top).unwrap();
    assert!(matches!(built, Built::There(_)), "{built:?}");
    drop(cx);
    assert_eq!(*found.lock().unwrap(), ["built"]);
    let kinds = kinds_of(&harness, &first);
    assert_eq!(kinds[kinds.len() - 2..], ["build", "build"], "{kinds:?}");
}

fn passing_checks(harness: &Harness) -> usize {
    keys_of_checks(harness)
        .iter()
        .filter(|(_, verdict)| verdict == "pass")
        .count()
}

fn where_it_stopped(harness: &Harness, claim: &Claim) -> &'static str {
    let rows: Vec<(String, bool)> = harness
        .sql()
        .prepare("SELECT kind, result IS NOT NULL FROM effect WHERE unit = ?1 AND kind IN ('build', 'check') ORDER BY seq")
        .unwrap()
        .query_map([claim.unit.id.0], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let state: Option<String> = harness
        .sql()
        .query_row("SELECT state FROM cache_entry", [], |row| row.get(0))
        .ok();
    let uses_started = !starts_of(harness, USE).is_empty();
    match (rows.as_slice(), state.as_deref(), uses_started) {
        ([], None | Some("absent"), _) => "before the build step",
        ([(_, false)], None | Some("absent"), _) => "in the build step before its claim",
        ([(_, false)], Some("building"), _) => "while building",
        ([(_, false)], Some("published"), _) => "after publishing",
        ([(_, true)], _, _) => "between the build step and the check step",
        ([_, (_, false)], _, false) => "in the check step before its job",
        ([_, (_, false)], _, true) => "while the check ran",
        _ => "after the check step",
    }
}

const BEFORE_THE_CHECK_STEP: [&str; 2] = ["session 1", "build 1"];

#[test]
fn a_lane_killed_at_any_point_of_a_check_that_uses_a_build_runs_each_command_once_and_records_one_pass()
 {
    quiet_crashes();
    let world = || {
        let harness = Harness::new();
        builds(
            &harness,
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
        harness.check_ends(
            USE,
            vec![
                Observed::Running {
                    pid: 4,
                    memory_in_use: None,
                },
                Observed::Running {
                    pid: 4,
                    memory_in_use: None,
                },
                exited(0),
            ],
        );
        let claim = unit(&harness, "first");
        (harness, claim)
    };
    let killed = |at: Option<u32>, others: bool| {
        let (harness, claim) = world();
        let clock = PanicAt {
            inner: harness.clock.clone(),
            calls: AtomicU32::new(0),
            at,
        };
        let crashed = catch_unwind(AssertUnwindSafe(|| {
            checked_on(&harness, &claim, &clock, &uses_out())
        }))
        .is_err();
        let stopped = where_it_stopped(&harness, &claim);
        let no_builder = harness
            .sql()
            .query_row(
                "SELECT count(*) FROM cache_entry WHERE state = 'building'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
            == 0;
        let check_begun = matches!(
            stopped,
            "in the check step before its job" | "while the check ran" | "after the check step"
        );
        let other_first = others && no_builder && !check_begun;
        if other_first {
            let other = unit(&harness, "other");
            let verdict = checked(&harness, &other);
            assert!(
                matches!(verdict, Verdict::Pass(_)),
                "killed at call {at:?} {stopped}, the other unit: {verdict:?}"
            );
        }
        let verdict = checked(&harness, &claim);
        assert!(
            matches!(verdict, Verdict::Pass(_)),
            "killed at call {at:?} {stopped}: {verdict:?}"
        );
        assert_eq!(
            starts_of(&harness, MAKE).len(),
            1,
            "killed at call {at:?} {stopped}"
        );
        assert_eq!(
            starts_of(&harness, USE).len(),
            1,
            "killed at call {at:?} {stopped}"
        );
        assert_eq!(
            passing_checks(&harness),
            if other_first { 2 } else { 1 },
            "killed at call {at:?} {stopped}"
        );
        Swept {
            crashed,
            clock_reads: clock.calls.into_inner(),
            found: (stopped, other_first),
        }
    };
    let mut points = at_no_point_and_then_every_point(|at| killed(at, false));
    points.extend(at_no_point_and_then_every_point_in(
        &BEFORE_THE_CHECK_STEP,
        |at| killed(at, true),
    ));
    let seen: BTreeSet<_> = points.iter().map(|(stopped, _)| *stopped).collect();
    let others_first: BTreeSet<_> = points
        .iter()
        .filter(|(_, other_first)| *other_first)
        .map(|(stopped, _)| *stopped)
        .collect();
    for point in [
        "before the build step",
        "in the build step before its claim",
        "while building",
        "after publishing",
        "between the build step and the check step",
        "in the check step before its job",
        "while the check ran",
    ] {
        assert!(seen.contains(point), "no kill {point}: {seen:?}");
    }
    for point in [
        "before the build step",
        "between the build step and the check step",
    ] {
        assert!(
            others_first.contains(point),
            "no other unit checked after a kill {point}: {others_first:?}"
        );
    }
}

fn flat_build(harness: &Harness) -> Build {
    harness.check_does("make-flat", |spec: &JobSpec| {
        std::fs::write(spec.dir.join("flat.a"), "built").unwrap();
        vec![exited(0)]
    });
    Build {
        name: String::from("flat"),
        command: vec![String::from("make-flat")],
        keeps: Keeps::new(["*.a"]).unwrap(),
        ..out_build()
    }
}

fn built_and_placed(
    harness: &Harness,
    claim: &Claim,
    build: &Build,
    before: impl FnOnce(&Path),
) -> (lane::Placed, std::path::PathBuf) {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("write it")).unwrap()
    else {
        panic!("not done");
    };
    let Built::There(built) = cx.build(&candidate, build).unwrap() else {
        panic!("not built");
    };
    before(&workspace.path);
    (cx.place(&workspace, &built).unwrap(), workspace.path)
}

#[test]
fn place_copies_a_built_entry_into_the_work_tree_and_refuses_a_path_that_is_taken() {
    use std::os::unix::fs::MetadataExt;
    let harness = Harness::new();
    let flat = flat_build(&harness);
    let first = unit(&harness, "first");
    let (placed, work_tree) = built_and_placed(&harness, &first, &flat, |_| {});
    assert_eq!(
        placed,
        lane::Placed::Files {
            files: vec![String::from("flat.a")]
        }
    );
    let copy = work_tree.join("flat.a");
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), "built");
    let Built::There(built) = built_with(&harness, &first, &flat) else {
        panic!("not built");
    };
    let stored = lane::Entries::of(&harness.state_dir)
        .entry(&built.key)
        .join(lane::FILES_DIR)
        .join("flat.a");
    assert_ne!(
        std::fs::metadata(&copy).unwrap().ino(),
        std::fs::metadata(&stored).unwrap().ino(),
        "placed as a link into the store"
    );
    let tracked = unit_writing(
        &harness,
        "tracked",
        &[("greeting.txt", "hello, world"), ("flat.a", "tracked")],
    );
    let (placed, work_tree) = built_and_placed(&harness, &tracked, &flat, |_| {});
    let lane::Placed::Refused { why } = placed else {
        panic!("{placed:?}");
    };
    assert!(
        why.contains("the build flat keeps flat.a") && why.contains("a file git tracks there"),
        "{why}"
    );
    assert_eq!(
        std::fs::read_to_string(work_tree.join("flat.a")).unwrap(),
        "tracked"
    );
    let present = unit(&harness, "present");
    let (placed, work_tree) = built_and_placed(&harness, &present, &flat, |work_tree| {
        std::fs::write(work_tree.join("flat.a"), "mine").unwrap();
    });
    let lane::Placed::Refused { why } = placed else {
        panic!("{placed:?}");
    };
    assert!(why.contains("already present there"), "{why}");
    assert_eq!(
        std::fs::read_to_string(work_tree.join("flat.a")).unwrap(),
        "mine"
    );
}

fn built_with(harness: &Harness, claim: &Claim, build: &Build) -> Built {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("write it")).unwrap()
    else {
        panic!("not done");
    };
    cx.build(&candidate, build).unwrap()
}

const MAKE_OTHER: &str = "make-other";
const LAND_CHECK: &str = "land-check";

fn other_build() -> Build {
    Build {
        name: String::from("other"),
        command: vec![String::from(MAKE_OTHER)],
        keyed: Keyed::reads(["other.txt"]).unwrap(),
        ..out_build()
    }
}

fn landing_uses_other() -> RunCheck {
    RunCheck {
        keyed: Some(
            Keyed::reads(["greeting.txt"])
                .unwrap()
                .uses([other_build()])
                .unwrap(),
        ),
        ..support::run_check("uses other", LAND_CHECK)
    }
}

fn other_builds_unless_broken(harness: &Harness) {
    harness.check_does(MAKE_OTHER, |spec: &JobSpec| {
        if std::fs::read_to_string(spec.dir.join("other.txt")).is_ok_and(|other| other == "broken")
        {
            vec![exited(1)]
        } else {
            writes_out(&spec.dir, "built");
            vec![exited(0)]
        }
    });
}

fn landed_on(harness: &Harness, claim: &Claim, clock: &dyn Clock) -> lane::Outcome {
    let unit = harness.unit(claim);
    let mut store = harness.store();
    let mut setup = harness.setup_on(&mut store, &harness.worker, clock);
    setup.passed_env = support::path_only();
    let mut cx = Cx::new(&mut setup, claim);
    match support::fix_and_gate(&mut cx, &unit).unwrap() {
        Ok((workspace, checked)) => support::outcome_of_land(
            cx.land(&workspace, checked, &[Check::Run(landing_uses_other())])
                .unwrap(),
        ),
        Err(outcome) => outcome,
    }
}

fn landing_onto(harness: &Harness, other: &str) -> Claim {
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::done("hello, world"));
    support::push_elsewhere(&harness.origin, "other.txt", other);
    claim
}

fn handed_back_as(outcome: &lane::Outcome, refusal: &str) -> bool {
    matches!(outcome, lane::Outcome::HandedBack { why } if why.starts_with(refusal))
}

#[test]
fn a_tip_broken_only_through_a_build_a_landing_check_uses_is_the_branchs_fault_not_a_refusal() {
    let harness = Harness::new();
    other_builds_unless_broken(&harness);
    harness.check_ends(LAND_CHECK, vec![exited(0)]);
    let claim = landing_onto(&harness, "broken");
    let outcome = landed_on(&harness, &claim, &*harness.clock);
    assert!(handed_back_as(&outcome, "BranchBroken"), "{outcome:?}");
    assert_eq!(
        starts_of(&harness, MAKE_OTHER).len(),
        2,
        "the build was not taken at the tip"
    );
    assert!(starts_of(&harness, LAND_CHECK).is_empty());
}

#[test]
fn a_tip_where_a_landing_check_passes_with_its_builds_refuses_the_work() {
    let harness = Harness::new();
    other_builds_unless_broken(&harness);
    harness.check_does(LAND_CHECK, |spec: &JobSpec| match std::fs::read_to_string(
        spec.dir.join("greeting.txt"),
    )
    .as_deref()
    {
        Ok("hello, world") => vec![exited(1)],
        _ => vec![exited(0)],
    });
    let claim = landing_onto(&harness, "fine");
    let outcome = landed_on(&harness, &claim, &*harness.clock);
    assert!(handed_back_as(&outcome, "Failed"), "{outcome:?}");
    assert_eq!(starts_of(&harness, LAND_CHECK).len(), 2);
    assert_eq!(
        starts_of(&harness, MAKE_OTHER).len(),
        1,
        "the tip's build is the work's, so it is a hit"
    );
}

const ASKING_THE_TIP: [&str; 5] = ["build 1", "check 2", "at_base 1", "build 2", "check 3"];

#[test]
fn a_lander_killed_at_any_point_of_asking_the_tip_through_a_build_replays_to_the_same_decision() {
    quiet_crashes();
    let world = || {
        let harness = Harness::new();
        other_builds_unless_broken(&harness);
        harness.check_ends(LAND_CHECK, vec![exited(0)]);
        let claim = landing_onto(&harness, "broken");
        (harness, claim)
    };
    let crashes = at_no_point_and_then_every_point_in(&ASKING_THE_TIP, |at| {
        let (harness, claim) = world();
        let clock = PanicAt {
            inner: harness.clock.clone(),
            calls: AtomicU32::new(0),
            at,
        };
        let crashed =
            catch_unwind(AssertUnwindSafe(|| landed_on(&harness, &claim, &clock))).is_err();
        if !crashed {
            return Swept {
                crashed,
                clock_reads: clock.calls.into_inner(),
                found: (),
            };
        }
        let outcome = landed_on(&harness, &claim, &*harness.clock);
        assert!(
            handed_back_as(&outcome, "BranchBroken"),
            "killed at call {at:?}: {outcome:?}"
        );
        assert_eq!(
            starts_of(&harness, MAKE_OTHER).len(),
            2,
            "killed at call {at:?}"
        );
        Swept {
            crashed,
            clock_reads: clock.calls.into_inner(),
            found: (),
        }
    });
    assert!(!crashes.is_empty());
}

#[test]
fn a_check_whose_build_failed_shows_in_the_check_runs_failing_at_that_commit_under_its_key_and_is_run_again()
 {
    let harness = Harness::new();
    harness.check_ends(MAKE, vec![exited(2)]);
    harness.check_ends(USE, vec![exited(0)]);
    let first = unit(&harness, "first");
    assert!(matches!(checked(&harness, &first), Verdict::Fail(_)));
    assert_eq!(
        kinds_of(&harness, &first),
        ["workspace", "session", "build", "check"]
    );
    let runs: Vec<(String, String, Option<String>, String)> = harness
        .sql()
        .prepare(
            "SELECT check_name, verdict, key, json_extract(effect.result, '$.why')
             FROM check_run JOIN effect ON effect.id = check_run.effect",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(runs.len(), 1, "{runs:?}");
    let (check, verdict, key, why) = &runs[0];
    assert_eq!((check.as_str(), verdict.as_str()), ("uses out", "fail"));
    assert!(key.is_some(), "the failing check has no key");
    assert!(why.contains("the build out it uses failed"), "{why}");
    let second = unit(&harness, "second");
    assert!(matches!(checked(&harness, &second), Verdict::Fail(_)));
    assert_eq!(starts_of(&harness, MAKE).len(), 2, "a fail was reused");
    assert!(starts_of(&harness, USE).is_empty());
}

fn checked_with_env(
    harness: &Harness,
    claim: &Claim,
    env: &std::collections::BTreeMap<String, String>,
) -> Verdict {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.passed_env = env.clone();
    let mut cx = Cx::new(&mut setup, claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("write it")).unwrap()
    else {
        panic!("not done");
    };
    cx.check(&workspace, &candidate, &[Check::Run(uses_out())])
        .unwrap()
}

#[test]
fn a_check_that_uses_a_build_resumed_after_launch_is_recorded_under_the_keys_its_job_ran_with_though_the_environment_changed()
 {
    quiet_crashes();
    let mut with_lang = support::path_only();
    with_lang.insert(String::from("LANG"), String::from("C.UTF-8"));
    let world = || {
        let harness = Harness::new();
        builds(&harness, vec![exited(0)]);
        harness.check_ends(
            USE,
            vec![
                Observed::Running {
                    pid: 4,
                    memory_in_use: None,
                },
                exited(0),
            ],
        );
        let claim = unit(&harness, "first");
        (harness, claim)
    };
    let key_with = |env: &std::collections::BTreeMap<String, String>| {
        let (harness, claim) = world();
        assert!(matches!(
            checked_with_env(&harness, &claim, env),
            Verdict::Pass(_)
        ));
        keys_of_checks(&harness)
    };
    let ran_with = key_with(&support::path_only());
    assert_ne!(ran_with, key_with(&with_lang));
    let (harness, claim) = world();
    let os = harness.os.clone();
    let armed = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let disarm = armed.clone();
    harness.clock.on_sleep(move |_| {
        let launched = os
            .starts()
            .iter()
            .any(|spec| spec.command.first().map(String::as_str) == Some(USE));
        if launched && disarm.swap(false, Ordering::SeqCst) {
            std::panic::panic_any(support::CRASH);
        }
    });
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        checked_with_env(&harness, &claim, &support::path_only())
    }));
    assert!(crashed.is_err());
    assert!(!armed.load(Ordering::SeqCst));
    let verdict = checked_with_env(&harness, &claim, &with_lang);
    assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
    assert_eq!(starts_of(&harness, MAKE).len(), 1);
    assert_eq!(starts_of(&harness, USE).len(), 1);
    assert_eq!(keys_of_checks(&harness), ran_with);
}

#[test]
fn a_check_resumed_after_launch_whose_job_holds_no_digest_of_its_environment_gives_no_verdict_and_says_why()
 {
    quiet_crashes();
    let harness = Harness::new();
    builds(&harness, vec![exited(0)]);
    harness.check_ends(
        USE,
        vec![
            Observed::Running {
                pid: 4,
                memory_in_use: None,
            },
            exited(0),
        ],
    );
    let claim = unit(&harness, "first");
    let os = harness.os.clone();
    harness.clock.on_sleep(move |_| {
        if os
            .starts()
            .iter()
            .any(|spec| spec.command.first().map(String::as_str) == Some(USE))
        {
            std::panic::panic_any(support::CRASH);
        }
    });
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        checked_with_env(&harness, &claim, &support::path_only())
    }));
    harness.clock.clear_on_sleep();
    assert!(crashed.is_err());
    harness
        .sql()
        .execute(
            "UPDATE job SET spec = json_remove(spec, '$.env_sha256') WHERE json_extract(spec, '$.command[0]') = ?1",
            [USE],
        )
        .unwrap();
    let Verdict::NoVerdict { check, why } =
        checked_with_env(&harness, &claim, &support::path_only())
    else {
        panic!("a verdict under a guessed key");
    };
    assert_eq!(check, "uses out");
    assert!(why.contains("holds no digest of the environment"), "{why}");
    assert_eq!(starts_of(&harness, USE).len(), 1);
}

#[test]
fn a_check_whose_build_failed_after_the_lane_was_killed_is_recorded_under_the_keys_its_builds_ran_with_though_the_environment_changed()
 {
    quiet_crashes();
    let mut with_lang = support::path_only();
    with_lang.insert(String::from("LANG"), String::from("C.UTF-8"));
    let world = || {
        let harness = Harness::new();
        builds(
            &harness,
            vec![
                Observed::Running {
                    pid: 3,
                    memory_in_use: None,
                },
                exited(1),
            ],
        );
        let claim = unit(&harness, "first");
        (harness, claim)
    };
    let key_with = |env: &std::collections::BTreeMap<String, String>| {
        let (harness, claim) = world();
        assert!(matches!(
            checked_with_env(&harness, &claim, env),
            Verdict::Fail(_)
        ));
        keys_of_checks(&harness)
    };
    let ran_with = key_with(&support::path_only());
    assert_ne!(ran_with, key_with(&with_lang));
    let (harness, claim) = world();
    let os = harness.os.clone();
    let armed = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let disarm = armed.clone();
    harness.clock.on_sleep(move |_| {
        let launched = os
            .starts()
            .iter()
            .any(|spec| spec.command.first().map(String::as_str) == Some(MAKE));
        if launched && disarm.swap(false, Ordering::SeqCst) {
            std::panic::panic_any(support::CRASH);
        }
    });
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        checked_with_env(&harness, &claim, &support::path_only())
    }));
    assert!(crashed.is_err());
    assert!(!armed.load(Ordering::SeqCst));
    let verdict = checked_with_env(&harness, &claim, &with_lang);
    assert!(matches!(verdict, Verdict::Fail(_)), "{verdict:?}");
    assert_eq!(starts_of(&harness, MAKE).len(), 1);
    assert!(starts_of(&harness, USE).is_empty());
    assert_eq!(keys_of_checks(&harness), ran_with);
}

fn fix_and_hand_off_using_other(
    cx: &mut Cx<'_>,
    unit: &tracker::Unit,
) -> Result<lane::Outcome, lane::Stop> {
    match support::fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => Ok(lane::Outcome::HandedOff(cx.hand_off(
            &workspace,
            checked,
            &[Check::Run(landing_uses_other())],
        )?)),
        Err(outcome) => Ok(outcome),
    }
}

fn landed_by_the_lander(harness: &Harness, clock: &dyn Clock) -> Vec<lane::LanderSettled> {
    let mut store = harness.store();
    let mut setup = harness.setup_on(&mut store, &harness.worker, clock);
    setup.settings.holder = String::from(lane::LANDER_HOLDER);
    lane::land_queue(
        &mut setup,
        lane::serial,
        &lane::LanderOf::Branch,
        lane::Mode::Once,
    )
    .unwrap()
}

#[test]
fn a_fenced_landing_check_and_the_build_it_waits_for_weigh_more_than_what_the_lane_ran() {
    let harness = Harness::new();
    harness.check_does(MAKE_OTHER, |spec: &JobSpec| {
        writes_out(&spec.dir, "built");
        vec![exited(0)]
    });
    harness.check_ends(LAND_CHECK, vec![exited(0)]);
    handed_off_using_other(&harness);
    let by_the_lane = harness.os.starts();
    assert!(
        by_the_lane.iter().all(|spec| spec.cpu_weight.is_none()),
        "{by_the_lane:?}"
    );
    let settled = landed_by_the_lander(&harness, &*harness.clock);
    assert_eq!(settled[0].outcome_name(), "landed", "{settled:?}");
    for program in [MAKE_OTHER, LAND_CHECK] {
        let weights: Vec<Option<u32>> = starts_of(&harness, program)
            .iter()
            .map(|spec| spec.cpu_weight)
            .collect();
        assert_eq!(weights, [Some(400)], "{program}");
    }
}

fn handed_off_using_other(harness: &Harness) {
    Tracker::new(&mut harness.store())
        .add(
            "fix the greeting",
            "Make the greeting say hello, world.",
            "unit",
            harness.clock.now(),
        )
        .unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let settled = lane::work(
        &mut setup,
        &lane::Programs::new().with("unit", fix_and_hand_off_using_other),
        lane::Mode::Once,
    )
    .unwrap();
    assert_eq!(settled[0].outcome_name(), "handed_off", "{settled:?}");
}

#[test]
fn a_lane_waiting_on_a_build_a_killed_lander_ran_at_the_tip_publishes_what_its_job_wrote_once_the_job_ends()
 {
    quiet_crashes();
    let harness = Harness::new();
    let made = Arc::new(AtomicU32::new(0));
    let counted = made.clone();
    harness.check_does(MAKE_OTHER, move |spec: &JobSpec| {
        if counted.fetch_add(1, Ordering::SeqCst) == 0 {
            return vec![exited(1)];
        }
        writes_out(&spec.dir, "built");
        vec![Observed::Running {
            pid: 5,
            memory_in_use: None,
        }]
    });
    harness.check_ends(LAND_CHECK, vec![exited(0)]);
    handed_off_using_other(&harness);
    support::push_elsewhere(&harness.origin, "other.txt", "broken");
    let lander_clock = lane::VirtualClock::new(harness.clock.now());
    let os = harness.os.clone();
    lander_clock.on_sleep(move |_| {
        if starts_of_os(&os, MAKE_OTHER) >= 2 {
            std::panic::panic_any(support::CRASH);
        }
    });
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        landed_by_the_lander(&harness, &lander_clock)
    }));
    assert!(crashed.is_err(), "the lander was not killed: {crashed:?}");
    assert_eq!(starts_of(&harness, MAKE_OTHER).len(), 2);
    let tip_job = starts_of(&harness, MAKE_OTHER)[1].name.clone();
    harness.os.set(&tip_job, exited(0));
    let lane_clock = lane::VirtualClock::new(harness.clock.now());
    let slept = Arc::new(AtomicU32::new(0));
    let sleeps = slept.clone();
    lane_clock.on_sleep(move |_| {
        assert!(
            sleeps.fetch_add(1, Ordering::SeqCst) < 100,
            "the lane waits on a build whose lander was killed"
        );
    });
    let second = harness.claim("check the other build");
    harness.plan(SessionPlan::done("hello, world"));
    let verdict = checked_on(&harness, &second, &lane_clock, &landing_uses_other());
    assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
    assert_eq!(starts_of(&harness, MAKE_OTHER).len(), 2, "built twice");
    let resumed = landed_by_the_lander(&harness, &*harness.clock);
    assert_eq!(resumed.len(), 1, "{resumed:?}");
    assert_eq!(resumed[0].outcome_name(), "refused", "{resumed:?}");
    assert_eq!(starts_of(&harness, MAKE_OTHER).len(), 2, "built twice");
}

fn starts_of_os(os: &os::Scripted, program: &str) -> usize {
    os.starts()
        .iter()
        .filter(|spec| spec.command.first().map(String::as_str) == Some(program))
        .count()
}

fn landing_needs_a_gib() -> RunCheck {
    RunCheck {
        keyed: Some(
            Keyed::reads(["greeting.txt"])
                .unwrap()
                .uses([Build {
                    memory_needed: Some(1 << 30),
                    ..other_build()
                }])
                .unwrap(),
        ),
        ..support::run_check("uses other", LAND_CHECK)
    }
}

fn hand_off_needing_a_gib(
    cx: &mut Cx<'_>,
    unit: &tracker::Unit,
) -> Result<lane::Outcome, lane::Stop> {
    match support::fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => Ok(lane::Outcome::HandedOff(cx.hand_off(
            &workspace,
            checked,
            &[Check::Run(landing_needs_a_gib())],
        )?)),
        Err(outcome) => Ok(outcome),
    }
}

#[test]
fn a_lane_waiting_on_a_key_a_killed_lander_claimed_and_never_launched_builds_it_itself() {
    quiet_crashes();
    let harness = Harness::new();
    let gib = 1u64 << 30;
    harness
        .os
        .set_available(os::Memory::Known { bytes: 100 * gib });
    let made = Arc::new(AtomicU32::new(0));
    let counted = made.clone();
    let os = harness.os.clone();
    harness.check_does(MAKE_OTHER, move |spec: &JobSpec| {
        if counted.fetch_add(1, Ordering::SeqCst) == 0 {
            os.set_available(os::Memory::Known { bytes: 0 });
            return vec![exited(1)];
        }
        writes_out(&spec.dir, "built");
        vec![exited(0)]
    });
    harness.check_ends(LAND_CHECK, vec![exited(0)]);
    Tracker::new(&mut harness.store())
        .add(
            "fix the greeting",
            "Make the greeting say hello, world.",
            "unit",
            harness.clock.now(),
        )
        .unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let settled = lane::work(
        &mut setup,
        &lane::Programs::new().with("unit", hand_off_needing_a_gib),
        lane::Mode::Once,
    )
    .unwrap();
    drop(setup);
    drop(store);
    assert_eq!(settled[0].outcome_name(), "handed_off", "{settled:?}");
    support::push_elsewhere(&harness.origin, "other.txt", "broken");
    let lander_clock = lane::VirtualClock::new(harness.clock.now());
    let db = harness.db.clone();
    lander_clock.on_sleep(move |_| {
        let building: i64 = rusqlite::Connection::open(&db)
            .unwrap()
            .query_row(
                "SELECT count(*) FROM cache_entry WHERE state = 'building'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        if building > 0 {
            std::panic::panic_any(support::CRASH);
        }
    });
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        landed_by_the_lander(&harness, &lander_clock)
    }));
    assert!(crashed.is_err(), "the lander was not killed: {crashed:?}");
    assert_eq!(starts_of(&harness, MAKE_OTHER).len(), 1);
    harness
        .os
        .set_available(os::Memory::Known { bytes: 100 * gib });
    let lane_clock = lane::VirtualClock::new(harness.clock.now());
    let slept = Arc::new(AtomicU32::new(0));
    let sleeps = slept.clone();
    lane_clock.on_sleep(move |_| {
        assert!(
            sleeps.fetch_add(1, Ordering::SeqCst) < 100,
            "the lane waits on a key whose lander was killed before it launched"
        );
    });
    let second = harness.claim("check the other build");
    harness.plan(SessionPlan::done("hello, world"));
    let verdict = checked_on(&harness, &second, &lane_clock, &landing_needs_a_gib());
    assert!(matches!(verdict, Verdict::Pass(_)), "{verdict:?}");
    assert_eq!(starts_of(&harness, MAKE_OTHER).len(), 2);
    let resumed = landed_by_the_lander(&harness, &*harness.clock);
    assert_eq!(resumed.len(), 1, "{resumed:?}");
    assert_eq!(resumed[0].outcome_name(), "refused", "{resumed:?}");
    assert_eq!(starts_of(&harness, MAKE_OTHER).len(), 2, "built twice");
}

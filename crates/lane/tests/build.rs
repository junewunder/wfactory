#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use jiff::SignedDuration;
use lane::{Build, Built, Clock, Cx, Keeps, Keyed, Said, Taken, VirtualClock};
use machines::entry::State;
use os::{JobSpec, Observed};
use support::{Harness, PanicAt, SessionPlan, exited, quiet_crashes, starts_of};
use tracker::Claim;

const COMMAND: &str = "make-out";

fn out_build() -> Build {
    Build {
        name: String::from("out"),
        command: vec![String::from(COMMAND)],
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: Keyed::reads(["greeting.txt"]).unwrap(),
        keeps: Keeps::new(["out/**"]).unwrap(),
    }
}

fn writes_out(dir: &Path, library: &str) {
    std::fs::create_dir_all(dir.join("out")).unwrap();
    std::fs::write(dir.join("out/lib.a"), library).unwrap();
    os::write_program(dir.join("out/run.sh"), "#!/bin/sh\n").unwrap();
    std::os::unix::fs::symlink("lib.a", dir.join("out/link")).unwrap();
    std::fs::write(dir.join("notes.txt"), "not kept").unwrap();
}

fn builds_then(harness: &Harness, then: Vec<Observed>) {
    harness.check_does(COMMAND, move |spec: &JobSpec| {
        writes_out(&spec.dir, "built");
        then.clone()
    });
}

fn session_done(harness: &Harness, claim: &Claim, clock: &dyn Clock) {
    harness.plan(SessionPlan::done("hello, world"));
    let mut store = harness.store();
    let mut setup = harness.setup_on(&mut store, &harness.worker, clock);
    let mut cx = Cx::new(&mut setup, claim);
    let workspace = cx.workspace().unwrap();
    cx.session(&workspace, &support::ask("fix")).unwrap();
}

fn built_as(harness: &Harness, claim: &Claim, clock: &dyn Clock, holder: &str) -> Built {
    built_with(harness, claim, clock, holder, &out_build())
}

fn built_with(
    harness: &Harness,
    claim: &Claim,
    clock: &dyn Clock,
    holder: &str,
    build: &Build,
) -> Built {
    let mut store = harness.store();
    let mut setup = harness.setup_on(&mut store, &harness.worker, clock);
    setup.settings.holder = holder.to_owned();
    let mut cx = Cx::new(&mut setup, claim);
    let workspace = cx.workspace().unwrap();
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("fix")).unwrap() else {
        panic!("not done");
    };
    cx.build(&candidate, build).unwrap()
}

fn built_on(harness: &Harness, claim: &Claim, clock: &dyn Clock) -> Built {
    built_as(harness, claim, clock, "lane")
}

fn unit(harness: &Harness, title: &str, holder: &str) -> Claim {
    let mut store = harness.store();
    tracker::Tracker::new(&mut store)
        .add(title, "Build it.", "unit", harness.clock.now())
        .unwrap();
    let claim = harness.claim_next(holder);
    session_done(harness, &claim, &*harness.clock);
    claim
}

fn there(built: &Built) -> lane::BuiltEntry {
    match built {
        Built::There(entry) => entry.clone(),
        other => panic!("not built: {other:?}"),
    }
}

fn state(harness: &Harness, key: &str) -> State {
    lane::state_of(harness.store().sql().unwrap(), key).unwrap()
}

fn entry_dir(harness: &Harness, key: &str) -> PathBuf {
    lane::Entries::of(&harness.state_dir).entry(key)
}

fn take(harness: &Harness, key: &str, into: &Path) -> Taken {
    std::fs::create_dir_all(into).unwrap();
    lane::take_entry(
        &harness.store(),
        &harness.state_dir,
        key,
        into,
        harness.clock.now(),
    )
    .unwrap()
}

fn expected_files() -> Vec<String> {
    ["out/lib.a", "out/link", "out/run.sh"]
        .map(String::from)
        .to_vec()
}

fn whole(harness: &Harness, key: &str) -> bool {
    let manifest = lane::Entries::of(&harness.state_dir).manifest(key);
    let Ok(manifest) = manifest else {
        return false;
    };
    let mut paths: Vec<String> = manifest.kept.iter().map(|kept| kept.path.clone()).collect();
    paths.sort();
    let files = entry_dir(harness, key).join(lane::FILES_DIR);
    paths == expected_files()
        && std::fs::read_to_string(files.join("out/lib.a")).is_ok_and(|text| text == "built")
        && std::fs::read_link(files.join("out/link")).is_ok_and(|to| to == Path::new("lib.a"))
        && files.join("out/run.sh").is_file()
}

#[test]
fn a_hit_gives_back_exactly_the_files_one_finished_run_wrote_at_their_paths_and_a_changed_copy_leaves_the_entry_as_it_was()
 {
    let harness = Harness::new();
    builds_then(&harness, vec![exited(0)]);
    let first = unit(&harness, "first", "lane");
    let built = there(&built_on(&harness, &first, &*harness.clock));
    assert!(!built.hit);
    let second = unit(&harness, "second", "lane");
    let hit = there(&built_on(&harness, &second, &*harness.clock));
    assert!(hit.hit, "{hit:?}");
    assert_eq!(hit.key, built.key);
    assert_eq!(hit.job, None);
    assert_eq!(hit.built_by, built.built_by);
    assert_eq!(starts_of(&harness, COMMAND).len(), 1);
    let into = harness.dir.path().join("taken");
    assert_eq!(
        take(&harness, &hit.key, &into),
        Taken::Files(expected_files())
    );
    assert_eq!(
        std::fs::read_to_string(into.join("out/lib.a")).unwrap(),
        "built"
    );
    assert_eq!(
        std::fs::read_link(into.join("out/link")).unwrap(),
        Path::new("lib.a")
    );
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&into.join("out/run.sh")), 0o755);
    assert!(!into.join("notes.txt").exists());
    std::fs::write(into.join("out/lib.a"), "changed in the copy").unwrap();
    let stored = entry_dir(&harness, &hit.key).join(lane::FILES_DIR);
    assert_eq!(
        mode(&stored.join("out/lib.a")) & 0o222,
        0,
        "stored read-only"
    );
    let again = harness.dir.path().join("again");
    take(&harness, &hit.key, &again);
    assert_eq!(
        std::fs::read_to_string(again.join("out/lib.a")).unwrap(),
        "built"
    );
    assert_eq!(
        std::fs::read_to_string(stored.join("out/lib.a")).unwrap(),
        "built"
    );
}

#[test]
fn a_build_that_fails_publishes_nothing_and_the_next_step_that_wants_its_key_runs_it_again() {
    let harness = Harness::new();
    builds_then(&harness, vec![exited(2)]);
    let first = unit(&harness, "first", "lane");
    let Built::Failed(findings) = built_on(&harness, &first, &*harness.clock) else {
        panic!("not failed");
    };
    assert_eq!(findings.check, "out");
    assert_eq!(findings.exit, Some(2));
    let keys: Vec<(String, String)> = harness
        .sql()
        .prepare("SELECT key, state FROM cache_entry")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].1, "absent");
    assert!(!entry_dir(&harness, &keys[0].0).exists());
    builds_then(&harness, vec![exited(0)]);
    let second = unit(&harness, "second", "lane");
    let built = there(&built_on(&harness, &second, &*harness.clock));
    assert!(!built.hit);
    assert_eq!(built.key, keys[0].0);
    assert_eq!(starts_of(&harness, COMMAND).len(), 2);
}

#[test]
fn a_build_whose_command_exits_0_but_writes_nothing_it_keeps_inside_its_tree_fails_and_says_so() {
    let harness = Harness::new();
    harness.check_does(COMMAND, |spec: &JobSpec| {
        let outside = spec.dir.parent().unwrap().join("outside");
        std::fs::create_dir_all(outside.join("lib")).unwrap();
        std::fs::write(outside.join("lib/lib.a"), "built outside").unwrap();
        std::os::unix::fs::symlink(&outside, spec.dir.join("out")).unwrap();
        vec![exited(0)]
    });
    let first = unit(&harness, "first", "lane");
    let Built::Failed(findings) = built_on(&harness, &first, &*harness.clock) else {
        panic!("not failed");
    };
    assert!(findings.why.contains("kept nothing"), "{}", findings.why);
    assert!(findings.why.contains("out/**"), "{}", findings.why);
    let state: String = harness
        .sql()
        .query_row("SELECT state FROM cache_entry", [], |row| row.get(0))
        .unwrap();
    assert_eq!(state, "absent");
}

fn build_rows(harness: &Harness) -> Vec<(String, String, Option<i64>)> {
    harness
        .sql()
        .prepare("SELECT key, state, builder FROM cache_entry ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn where_it_stopped(harness: &Harness) -> &'static str {
    let step: Option<bool> = harness
        .sql()
        .query_row(
            "SELECT result IS NOT NULL FROM effect WHERE kind = 'build'",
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
    let rows = build_rows(harness);
    let entry = rows
        .first()
        .map(|(key, state, _)| (state.clone(), entry_dir(harness, key).exists()));
    match (step, entry, job.as_deref()) {
        (None, _, _) => "before the build step",
        (Some(true), _, _) => "after the build step",
        (Some(false), None | Some((_, _)), None)
            if rows.first().is_none_or(|(_, state, _)| state == "absent") =>
        {
            "before the claim"
        }
        (Some(false), Some((state, _)), None) if state == "building" => {
            "after the claim, before launch"
        }
        (Some(false), Some((state, _)), _) if state == "published" => "after publishing",
        (Some(false), Some((_, true)), _) => "after the entry was moved into place",
        (Some(false), _, Some("exited" | "stopped" | "killed" | "lost")) => "after the job ended",
        (Some(false), _, Some(_)) => "after launch",
        _ => "somewhere unnamed",
    }
}

#[test]
fn a_build_killed_at_any_point_of_building_and_publishing_runs_its_command_once_and_ends_with_one_whole_entry()
 {
    quiet_crashes();
    let world = || {
        let harness = Harness::new();
        builds_then(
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
        let claim = unit(&harness, "first", "lane");
        (harness, claim)
    };
    let (clean, clean_claim) = world();
    let expected = there(&built_on(&clean, &clean_claim, &*clean.clock)).key;
    let mut seen = BTreeSet::new();
    for at in 0.. {
        let (harness, claim) = world();
        let clock = PanicAt {
            inner: harness.clock.clone(),
            calls: AtomicU32::new(0),
            at: Some(at),
        };
        let crashed = catch_unwind(AssertUnwindSafe(|| built_on(&harness, &claim, &clock)));
        if crashed.is_ok() {
            break;
        }
        let stopped = where_it_stopped(&harness);
        seen.insert(stopped);
        for (key, state, _) in build_rows(&harness) {
            if state == "published" || entry_dir(&harness, &key).exists() {
                assert!(
                    whole(&harness, &key),
                    "killed at call {at} {stopped}: an entry in place is not whole"
                );
            }
        }
        let built = there(&built_on(&harness, &claim, &*harness.clock));
        assert_eq!(built.key, expected, "killed at call {at} {stopped}");
        assert_eq!(
            starts_of(&harness, COMMAND).len(),
            1,
            "killed at call {at} {stopped}"
        );
        let rows = build_rows(&harness);
        assert_eq!(rows.len(), 1, "killed at call {at} {stopped}: {rows:?}");
        assert_eq!(rows[0].1, "published", "killed at call {at} {stopped}");
        assert!(whole(&harness, &expected), "killed at call {at} {stopped}");
    }
    for point in [
        "before the claim",
        "after the claim, before launch",
        "after launch",
        "after the job ended",
        "after the entry was moved into place",
        "after publishing",
    ] {
        assert!(seen.contains(point), "no kill {point}: {seen:?}");
    }
}

fn crash_after_launch(harness: &Harness, claim: &Claim) {
    quiet_crashes();
    let os = harness.os.clone();
    harness.clock.on_sleep(move |_| {
        if !starts_of_os(&os).is_empty() {
            std::panic::panic_any(support::CRASH);
        }
    });
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        built_on(harness, claim, &*harness.clock)
    }));
    harness.clock.clear_on_sleep();
    assert!(crashed.is_err());
}

fn starts_of_os(os: &test_services::Scripted) -> Vec<JobSpec> {
    os.starts()
        .into_iter()
        .filter(|spec| spec.command.first().map(String::as_str) == Some(COMMAND))
        .collect()
}

#[test]
fn a_builder_whose_job_ended_and_whose_claim_lapsed_is_lost_and_the_next_step_builds_the_key_itself()
 {
    let harness = Harness::new();
    builds_then(
        &harness,
        vec![Observed::Running {
            pid: 3,
            memory_in_use: None,
        }],
    );
    let first = unit(&harness, "first", "lane");
    crash_after_launch(&harness, &first);
    let rows = build_rows(&harness);
    assert_eq!(rows[0].1, "building");
    let first_job = starts_of(&harness, COMMAND)[0].name.clone();
    harness.os.set(&first_job, exited(0));
    harness
        .clock
        .advance(support::TTL + SignedDuration::from_mins(1));
    builds_then(&harness, vec![exited(0)]);
    let second = unit(&harness, "second", "other");
    let built = there(&built_as(&harness, &second, &*harness.clock, "other"));
    assert!(!built.hit);
    assert_eq!(built.key, rows[0].0);
    assert_eq!(starts_of(&harness, COMMAND).len(), 2);
    let events: Vec<String> = harness
        .sql()
        .prepare("SELECT event FROM transition WHERE machine = 'entry' ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(events, ["claim", "builder_lost", "claim", "publish"]);
    assert!(whole(&harness, &built.key));
}

enum FirstEnds {
    Passing,
    Failing,
}

fn second_lane_while_the_first_builds(first_ends: FirstEnds) -> (Harness, Built, Built) {
    let harness = Harness::new();
    let launches = Arc::new(AtomicU32::new(0));
    let counted = launches.clone();
    harness.check_does(COMMAND, move |spec: &JobSpec| {
        writes_out(&spec.dir, "built");
        if counted.fetch_add(1, Ordering::SeqCst) == 0 {
            vec![Observed::Running {
                pid: 3,
                memory_in_use: None,
            }]
        } else {
            vec![exited(0)]
        }
    });
    let first = unit(&harness, "first", "lane");
    crash_after_launch(&harness, &first);
    let second = unit(&harness, "second", "other");
    let (slept_tx, slept_rx) = std::sync::mpsc::channel::<()>();
    let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
    let go_rx = Mutex::new(go_rx);
    let second_clock = Arc::new(VirtualClock::new(harness.clock.now()));
    second_clock.on_sleep(move |_| {
        if slept_tx.send(()).is_ok() {
            let _ = go_rx.lock().unwrap().recv();
        }
    });
    let (first_built, second_built) = std::thread::scope(|scope| {
        let waiting = scope.spawn(|| built_as(&harness, &second, &*second_clock, "other"));
        slept_rx.recv().unwrap();
        assert_eq!(
            starts_of(&harness, COMMAND).len(),
            1,
            "the second lane launched a job of its own"
        );
        let first_job = starts_of(&harness, COMMAND)[0].name.clone();
        harness.os.set(
            &first_job,
            match first_ends {
                FirstEnds::Passing => exited(0),
                FirstEnds::Failing => exited(1),
            },
        );
        let first_built = built_on(&harness, &first, &*harness.clock);
        drop(slept_rx);
        drop(go_tx);
        (first_built, waiting.join().unwrap())
    });
    (harness, first_built, second_built)
}

fn open_waits(harness: &Harness) -> Vec<(String, tracker::WaitsOn, String)> {
    tracker::open_lane_waits(harness.store().sql().unwrap())
        .unwrap()
        .into_iter()
        .map(|wait| (wait.holder, wait.waits_on, wait.why))
        .collect()
}

#[test]
fn a_lane_that_waits_for_another_builder_shows_the_wait_until_it_has_the_entry() {
    let harness = Harness::new();
    builds_then(
        &harness,
        vec![Observed::Running {
            pid: 3,
            memory_in_use: None,
        }],
    );
    let first = unit(&harness, "first", "lane");
    crash_after_launch(&harness, &first);
    let second = unit(&harness, "second", "other");
    let (slept_tx, slept_rx) = std::sync::mpsc::channel::<()>();
    let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
    let go_rx = Mutex::new(go_rx);
    let second_clock = Arc::new(VirtualClock::new(harness.clock.now()));
    second_clock.on_sleep(move |_| {
        if slept_tx.send(()).is_ok() {
            let _ = go_rx.lock().unwrap().recv();
        }
    });
    let second_built = std::thread::scope(|scope| {
        let waiting = scope.spawn(|| built_as(&harness, &second, &*second_clock, "other"));
        slept_rx.recv().unwrap();
        let waits = open_waits(&harness);
        assert_eq!(waits.len(), 1, "{waits:?}");
        let (holder, on, why) = &waits[0];
        assert_eq!((holder.as_str(), *on), ("other", tracker::WaitsOn::Build));
        assert!(
            why.starts_with("the build out under key ") && why.contains("is being built by job"),
            "{why}"
        );
        let first_job = starts_of(&harness, COMMAND)[0].name.clone();
        harness.os.set(&first_job, exited(0));
        built_on(&harness, &first, &*harness.clock);
        drop(slept_rx);
        drop(go_tx);
        waiting.join().unwrap()
    });
    assert!(there(&second_built).hit);
    assert_eq!(open_waits(&harness), Vec::new());
}

#[test]
fn two_lanes_that_want_one_key_run_one_job_and_the_second_is_a_hit_once_the_first_publishes() {
    let (harness, first, second) = second_lane_while_the_first_builds(FirstEnds::Passing);
    let first = there(&first);
    let second = there(&second);
    assert!(!first.hit);
    assert!(second.hit, "{second:?}");
    assert_eq!(first.key, second.key);
    assert_eq!(starts_of(&harness, COMMAND).len(), 1);
}

#[test]
fn two_lanes_that_want_one_key_run_one_job_at_a_time_and_the_second_builds_itself_once_the_first_fails()
 {
    let (harness, first, second) = second_lane_while_the_first_builds(FirstEnds::Failing);
    assert!(matches!(first, Built::Failed(_)), "{first:?}");
    let second = there(&second);
    assert!(!second.hit);
    assert_eq!(starts_of(&harness, COMMAND).len(), 2);
    assert_eq!(state(&harness, &second.key), State::Published);
}

#[test]
fn a_build_whose_output_bytes_differ_between_runs_has_the_same_key_both_times() {
    let harness = Harness::new();
    let runs = Arc::new(AtomicU32::new(0));
    let counted = runs.clone();
    harness.check_does(COMMAND, move |spec: &JobSpec| {
        let run = counted.fetch_add(1, Ordering::SeqCst);
        writes_out(&spec.dir, &format!("built at run {run}"));
        vec![exited(0)]
    });
    let first = unit(&harness, "first", "lane");
    let once = there(&built_on(&harness, &first, &*harness.clock));
    harness
        .clock
        .advance(lane::DEFAULT_BUILDS_KEPT_UNUSED + SignedDuration::from_hours(1));
    tidy(&harness);
    assert_eq!(state(&harness, &once.key), State::Absent);
    let second = unit(&harness, "second", "lane");
    let twice = there(&built_on(&harness, &second, &*harness.clock));
    assert!(!twice.hit);
    assert_eq!(once.key, twice.key);
    assert_eq!(starts_of(&harness, COMMAND).len(), 2);
    let into = harness.dir.path().join("taken");
    take(&harness, &twice.key, &into);
    assert_eq!(
        std::fs::read_to_string(into.join("out/lib.a")).unwrap(),
        "built at run 1"
    );
}

fn tidy(harness: &Harness) -> lane::Tidied {
    let mut store = harness.store();
    lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap()
}

#[test]
fn pruning_removes_an_unused_entry_and_leaves_one_a_step_is_copying_from() {
    let harness = Harness::new();
    builds_then(&harness, vec![exited(0)]);
    let first = unit(&harness, "first", "lane");
    let kept = there(&built_on(&harness, &first, &*harness.clock)).key;
    let other_build = Build {
        name: String::from("other"),
        keeps: Keeps::new(["out/*.a"]).unwrap(),
        ..out_build()
    };
    let second = unit(&harness, "second", "lane");
    let unused = there(&built_with(
        &harness,
        &second,
        &*harness.clock,
        "lane",
        &other_build,
    ))
    .key;
    assert_ne!(kept, unused);
    harness
        .clock
        .advance(lane::DEFAULT_BUILDS_KEPT_UNUSED + SignedDuration::from_hours(1));
    let lock = harness
        .state_dir
        .join(lane::BUILDS_DIR)
        .join(lane::LOCKS_DIR)
        .join(&kept);
    let copying = std::fs::File::options().write(true).open(&lock).unwrap();
    copying.lock_shared().unwrap();
    let tidied = tidy(&harness);
    assert_eq!(tidied.builds.pruned, vec![unused.clone()]);
    assert_eq!(tidied.builds.in_use, vec![kept.clone()]);
    assert_eq!(state(&harness, &unused), State::Absent);
    assert!(!entry_dir(&harness, &unused).exists());
    assert_eq!(state(&harness, &kept), State::Published);
    assert!(whole(&harness, &kept));
    drop(copying);
    let tidied = tidy(&harness);
    assert_eq!(tidied.builds.pruned, vec![kept.clone()]);
    assert!(!entry_dir(&harness, &kept).exists());
}

#[test]
fn cleaning_takes_an_entry_used_lately_only_when_asked_for_the_cache() {
    let harness = Harness::new();
    builds_then(&harness, vec![exited(0)]);
    let first = unit(&harness, "first", "lane");
    let key = there(&built_on(&harness, &first, &*harness.clock)).key;
    let mut store = harness.store();
    tracker::Tracker::new(&mut store)
        .finish(first.unit.id, first.attempt, "", harness.clock.now())
        .unwrap();
    harness.clock.advance(SignedDuration::from_mins(1));
    let entry = entry_dir(&harness, &key);
    for cache in [false, true] {
        let mut clean = lane::Clean {
            store: &mut store,
            os: &*harness.os,
            state_dir: &harness.state_dir,
            root: &harness.root,
            git_limit: lane::DEFAULT_GIT_LIMIT,
            max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
            cache,
        };
        let found = clean.would_go(harness.clock.now()).unwrap();
        let named = found.goes.iter().any(|left| left.path == entry);
        assert_eq!(named, cache, "{found:?}");
        let done = clean.clear(harness.clock.now()).unwrap();
        assert_eq!(done.removed.contains(&entry), cache, "{done:?}");
        assert_eq!(entry.exists(), !cache);
    }
    assert_eq!(state(&harness, &key), State::Absent);
}

#[test]
fn an_entry_a_step_took_from_recently_is_not_pruned() {
    let harness = Harness::new();
    builds_then(&harness, vec![exited(0)]);
    let first = unit(&harness, "first", "lane");
    let key = there(&built_on(&harness, &first, &*harness.clock)).key;
    harness.clock.advance(SignedDuration::from_hours(10 * 24));
    take(&harness, &key, &harness.dir.path().join("taken"));
    harness.clock.advance(SignedDuration::from_hours(10 * 24));
    assert_eq!(tidy(&harness).builds.pruned, Vec::<String>::new());
    assert_eq!(state(&harness, &key), State::Published);
}

#[test]
fn a_build_whose_fence_cannot_be_made_gives_no_verdict_claims_nothing_and_runs_nothing() {
    let harness = Harness::new();
    builds_then(&harness, vec![exited(0)]);
    let state_dir = std::path::absolute(&harness.state_dir).unwrap();
    let sees_the_state = Build {
        keyed: Keyed::reads(["greeting.txt"])
            .unwrap()
            .sees([state_dir.to_str().unwrap()])
            .unwrap(),
        ..out_build()
    };
    let first = unit(&harness, "first", "lane");
    let built = built_with(&harness, &first, &*harness.clock, "lane", &sees_the_state);
    let Built::NoVerdict { build, why } = built else {
        panic!("{built:?}");
    };
    assert_eq!(build, "out");
    assert!(why.contains("the state folder"), "{why}");
    assert!(starts_of(&harness, COMMAND).is_empty());
    assert_eq!(build_rows(&harness), Vec::new());
}

#[test]
fn a_lane_build_whose_tree_was_made_again_for_another_run_before_it_was_published_publishes_nothing()
 {
    let harness = Harness::new();
    builds_then(
        &harness,
        vec![Observed::Running {
            pid: 3,
            memory_in_use: None,
        }],
    );
    let first = unit(&harness, "first", "lane");
    crash_after_launch(&harness, &first);
    let place = harness.state_dir.join(lane::KEYED_DIR).join("lane");
    std::fs::write(
        place.join(lane::KEYED_TREE).join("out/lib.a"),
        "another run's",
    )
    .unwrap();
    std::fs::write(place.join(lane::TREE_MADE_FOR), "t9.a1.s0").unwrap();
    let job = starts_of(&harness, COMMAND)[0].name.clone();
    harness.os.set(&job, exited(0));
    let built = built_on(&harness, &first, &*harness.clock);
    assert_eq!(
        built,
        Built::NoVerdict {
            build: String::from("out"),
            why: String::from(lane::TREE_REMADE)
        }
    );
    let rows = build_rows(&harness);
    assert_eq!(rows[0].1, "absent", "{rows:?}");
    assert!(!entry_dir(&harness, &rows[0].0).exists());
}

#[test]
fn a_kept_link_that_is_absolute_climbs_out_or_names_a_file_not_kept_fails_the_build_by_name() {
    for (target, why) in [
        ("/etc/hostname", "is absolute"),
        ("../../outside", "climbs out of its tree"),
        ("../notes.txt", "is not a file it keeps"),
        (
            "run.sh/../lib.a",
            "names a folder and then climbs back out of it",
        ),
    ] {
        let harness = Harness::new();
        harness.check_does(COMMAND, move |spec: &JobSpec| {
            writes_out(&spec.dir, "built");
            std::os::unix::fs::symlink(target, spec.dir.join("out/bad")).unwrap();
            vec![exited(0)]
        });
        let first = unit(&harness, "first", "lane");
        let Built::Failed(findings) = built_on(&harness, &first, &*harness.clock) else {
            panic!("{target}: not failed");
        };
        assert!(
            findings
                .why
                .contains(&format!("out/bad, a link to {target}, which {why}")),
            "{target}: {}",
            findings.why
        );
        let rows = build_rows(&harness);
        assert_eq!(rows[0].1, "absent", "{target}");
        assert!(!entry_dir(&harness, &rows[0].0).exists(), "{target}");
    }
}

#[test]
fn a_kept_link_to_another_kept_link_inside_the_tree_is_kept() {
    let harness = Harness::new();
    harness.check_does(COMMAND, |spec: &JobSpec| {
        writes_out(&spec.dir, "built");
        std::fs::create_dir_all(spec.dir.join("out/sub")).unwrap();
        std::os::unix::fs::symlink("../link", spec.dir.join("out/sub/again")).unwrap();
        vec![exited(0)]
    });
    let first = unit(&harness, "first", "lane");
    let built = there(&built_on(&harness, &first, &*harness.clock));
    let into = harness.dir.path().join("into");
    let Taken::Files(files) = take(&harness, &built.key, &into) else {
        panic!("not published");
    };
    assert!(files.contains(&String::from("out/sub/again")), "{files:?}");
    assert_eq!(
        std::fs::read_to_string(into.join("out/sub/again")).unwrap(),
        "built"
    );
}

#[test]
fn the_only_other_lane_waiting_on_a_builder_whose_lane_was_killed_and_never_restarted_builds_the_key_itself_once_the_lease_lapses()
 {
    let harness = Harness::new();
    builds_then(
        &harness,
        vec![Observed::Running {
            pid: 3,
            memory_in_use: None,
        }],
    );
    let first = unit(&harness, "first", "lane");
    crash_after_launch(&harness, &first);
    let first_job = starts_of(&harness, COMMAND)[0].name.clone();
    harness.os.set(&first_job, exited(0));
    builds_then(&harness, vec![exited(0)]);
    let second = unit(&harness, "second", "other");
    assert_eq!(
        harness.unit(&first).state,
        machines::unit::State::Claimed,
        "the first lane's claim lapsed before the second lane waited"
    );
    let built = there(&built_as(&harness, &second, &*harness.clock, "other"));
    assert!(!built.hit);
    assert_eq!(starts_of(&harness, COMMAND).len(), 2);
    assert_ne!(harness.unit(&first).state, machines::unit::State::Claimed);
    let events: Vec<String> = harness
        .sql()
        .prepare("SELECT event FROM transition WHERE machine = 'entry' ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(events, ["claim", "builder_lost", "claim", "publish"]);
    assert!(whole(&harness, &built.key));
}

fn session_then_build_with(cx: &mut Cx<'_>, build: &Build) -> Result<lane::Outcome, lane::Stop> {
    let workspace = cx.workspace()?;
    let Said::Done { candidate, .. } = cx.session(&workspace, &support::ask("fix"))? else {
        return Ok(lane::Outcome::Cant {
            why: String::from("the session did not say it was done"),
        });
    };
    Ok(match cx.build(&candidate, build)? {
        Built::There(entry) => lane::Outcome::Finished {
            note: format!("built {}", entry.key),
        },
        other => lane::Outcome::Cant {
            why: format!("{other:?}"),
        },
    })
}

fn session_then_build(cx: &mut Cx<'_>, _unit: &tracker::Unit) -> Result<lane::Outcome, lane::Stop> {
    session_then_build_with(cx, &out_build())
}

fn session_then_build_otherwise(
    cx: &mut Cx<'_>,
    _unit: &tracker::Unit,
) -> Result<lane::Outcome, lane::Stop> {
    let otherwise = Build {
        command: vec![String::from(COMMAND), String::from("--otherwise")],
        ..out_build()
    };
    session_then_build_with(cx, &otherwise)
}

fn run_on_build(
    harness: &Harness,
    build: os::Build,
    program: lane::Program,
    claim: &Claim,
) -> lane::Settled {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.build = build.into();
    lane::run(&mut setup, program, claim)
}

fn crash_while_building_on_the_first_wf_build(harness: &Harness, claim: &Claim) -> os::JobName {
    quiet_crashes();
    let os = harness.os.clone();
    harness.clock.on_sleep(move |_| {
        if !starts_of_os(&os).is_empty() {
            std::panic::panic_any(support::CRASH);
        }
    });
    let crashed = catch_unwind(AssertUnwindSafe(|| {
        run_on_build(harness, support::first_build(), session_then_build, claim)
    }));
    harness.clock.clear_on_sleep();
    assert!(
        crashed.is_err(),
        "{:?}",
        crashed.map(|settled| format!("{settled:?}"))
    );
    starts_of(harness, COMMAND)[0].name.clone()
}

#[test]
fn a_build_step_in_flight_replays_on_another_wf_build_that_asks_the_same_and_publishes_from_its_job()
 {
    let harness = Harness::new();
    builds_then(
        &harness,
        vec![Observed::Running {
            pid: 3,
            memory_in_use: None,
        }],
    );
    let claim = unit(&harness, "first", "lane");
    let job = crash_while_building_on_the_first_wf_build(&harness, &claim);
    harness.os.set(&job, exited(0));
    let settled = run_on_build(&harness, support::next_build(), session_then_build, &claim);
    assert!(
        matches!(settled.ended, Ok(lane::Outcome::Finished { .. })),
        "{settled:?}"
    );
    assert_eq!(starts_of(&harness, COMMAND).len(), 1);
    let rows = build_rows(&harness);
    assert_eq!(rows[0].1, "published", "{rows:?}");
    assert!(whole(&harness, &rows[0].0));
}

#[test]
fn a_build_step_another_wf_build_asks_otherwise_is_handed_back_uncounted_its_job_stopped_and_its_claim_on_the_key_lost()
 {
    let harness = Harness::new();
    builds_then(
        &harness,
        vec![Observed::Running {
            pid: 3,
            memory_in_use: None,
        }],
    );
    let claim = unit(&harness, "first", "lane");
    let job = crash_while_building_on_the_first_wf_build(&harness, &claim);
    let claimed_key = build_rows(&harness)[0].0.clone();
    harness
        .os
        .on_stop(|_| Some(support::ended(os::How::Signaled { signal: 15 })));
    let settled = run_on_build(
        &harness,
        support::next_build(),
        session_then_build_otherwise,
        &claim,
    );
    let Err(stop @ lane::Stop::FromAnotherBuild { .. }) = &settled.ended else {
        panic!("{settled:?}");
    };
    assert!(stop.to_string().contains("--otherwise"), "{stop}");
    assert_eq!(harness.unit(&claim).state, machines::unit::State::Queued);
    assert_eq!(
        tracker::not_counted(&harness.sql(), claim.unit.id, claim.attempt).unwrap(),
        Some(stop.to_string())
    );
    assert_eq!(harness.os.stops(), vec![job]);
    assert_eq!(starts_of(&harness, COMMAND).len(), 1);
    let next = harness.claim_next("lane");
    assert_eq!(next.attempt, claim.attempt + 1);
    harness.plan(SessionPlan::done("hello, world"));
    builds_then(&harness, vec![exited(0)]);
    let settled = run_on_build(&harness, support::next_build(), session_then_build, &next);
    assert!(
        matches!(settled.ended, Ok(lane::Outcome::Finished { .. })),
        "{settled:?}"
    );
    assert_eq!(state(&harness, &claimed_key), State::Published);
    assert!(whole(&harness, &claimed_key));
}

#[test]
fn a_build_records_its_name_and_the_inputs_of_its_key_and_says_its_key_was_fenced() {
    let harness = Harness::new();
    builds_then(&harness, vec![exited(0)]);
    let first = unit(&harness, "first", "lane");
    let built = there(&built_on(&harness, &first, &*harness.clock));
    let row = lane::entry_of(&harness.sql(), &built.key).unwrap().unwrap();
    let recorded = row.recorded.unwrap();
    assert_eq!(recorded.name, "out");
    assert_eq!(recorded.trust(), cache::Trust::Fenced);
    let named: Vec<(cache::InputKind, &str)> = recorded
        .inputs
        .iter()
        .map(|input| (input.kind, input.name.as_str()))
        .collect();
    assert_eq!(
        named,
        [
            (cache::InputKind::Value, "command"),
            (cache::InputKind::Content, "reads"),
            (cache::InputKind::Value, "environment"),
            (cache::InputKind::Value, "keeps"),
        ]
    );
    assert_eq!(recorded.inputs[0].shown.as_deref(), Some(COMMAND));
    assert_eq!(recorded.inputs[1].shown.as_deref(), Some("greeting.txt"));
    assert_eq!(
        lane::entry_of(&harness.sql(), &built.key)
            .unwrap()
            .unwrap()
            .builder,
        built.built_by.map(cache::Builder::Step)
    );
}

#[test]
fn a_lane_waits_while_a_process_holds_the_key_and_builds_it_itself_once_the_process_is_gone() {
    let harness = Harness::new();
    builds_then(&harness, vec![exited(0), exited(0)]);
    let first = unit(&harness, "first", "lane");
    let key = there(&built_on(&harness, &first, &*harness.clock)).key;
    std::fs::remove_dir_all(entry_dir(&harness, &key)).unwrap();
    harness
        .sql()
        .execute(
            "UPDATE cache_entry SET state = 'building', builder = NULL, used_at = NULL, writer = '{\"pid\":77,\"token\":\"elsewhere\"}' WHERE key = ?1",
            [&key],
        )
        .unwrap();
    let entries = lane::Entries::of(&harness.state_dir);
    let writing = entries
        .hold_writing(&key, cache::Lock::Exclusive)
        .unwrap()
        .unwrap();
    let inherited = writing.try_clone().unwrap();
    let writing = Mutex::new(Some(writing));
    let second = unit(&harness, "second", "lane");
    let database = harness.state_dir.join(cache::STATE_DATABASE);
    let polls = Arc::new(Mutex::new(Vec::new()));
    let seen = polls.clone();
    harness.clock.on_sleep(move |_| {
        let conn = rusqlite::Connection::open(&database).unwrap();
        let waits = tracker::open_lane_waits(&conn).unwrap();
        let [wait] = waits.as_slice() else {
            panic!("keep one wait open while the process holds the key: {waits:?}");
        };
        assert_eq!(wait.waits_on, tracker::WaitsOn::Build);
        assert!(wait.why.contains("process 77"), "{wait:?}");
        let mut seen = seen.lock().unwrap();
        seen.push(wait.id);
        match seen.len() {
            1 => drop(writing.lock().unwrap().take()),
            2 => inherited.unlock().unwrap(),
            _ => panic!("build on the first poll after the writing lock is free"),
        }
    });
    let built = there(&built_on(&harness, &second, &*harness.clock));
    harness.clock.clear_on_sleep();
    assert!(!built.hit);
    assert_eq!(built.key, key);
    let polls = polls.lock().unwrap();
    assert_eq!(polls.len(), 2, "wait for both copies of the writing lock");
    assert_eq!(polls[0], polls[1], "keep the same wait across polls");
    assert!(open_waits(&harness).is_empty());
    assert_eq!(starts_of(&harness, COMMAND).len(), 2);
    assert_eq!(state(&harness, &key), State::Published);
}

#[test]
fn a_process_waiting_on_a_key_a_lane_is_building_gets_the_entry_once_the_lane_publishes_it() {
    let harness = Harness::new();
    builds_then(
        &harness,
        vec![Observed::Running {
            pid: 3,
            memory_in_use: None,
        }],
    );
    let first = unit(&harness, "first", "lane");
    crash_after_launch(&harness, &first);
    let key = build_rows(&harness)[0].0.clone();
    let state_dir = harness.state_dir.clone();
    let waited_key = key.clone();
    let waiter = std::thread::spawn(move || {
        let mut cache = cache::Cache::open(&state_dir).unwrap();
        let hit = cache.wait(&waited_key).unwrap().expect("published");
        let into = state_dir.join("copied");
        hit.copy_to(&into).unwrap()
    });
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        !waiter.is_finished(),
        "the process waits while the lane builds"
    );
    let first_job = starts_of(&harness, COMMAND)[0].name.clone();
    harness.os.set(&first_job, exited(0));
    let built = there(&built_on(&harness, &first, &*harness.clock));
    assert_eq!(built.key, key);
    assert_eq!(waiter.join().unwrap(), expected_files());
}

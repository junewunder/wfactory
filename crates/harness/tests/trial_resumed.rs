#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use os::{JobName, Observed, Os, Systemd};
use serde_json::{Value, json};
use support::runner::Runner;
use support::trial_case::{CANNOT, Case, GREETS_THE_WORLD, files_in, logged};
use support::{EDITED, answers, git, succeeds};

const BUILDS: &str = "mkdir -p target/shut
echo '*' > target/.gitignore
head -c 33554432 /dev/urandom > target/shut/large
chmod 500 target/shut";
const LARGE: u64 = 32 << 20;
const EVIDENCE_AT_MOST: u64 = 8 << 20;

fn size(dir: &Path) -> u64 {
    os::DiskWalk::default().measure(dir).bytes
}

fn below(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut left = vec![dir.to_path_buf()];
    while let Some(dir) = left.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                left.push(entry.path());
            }
            found.push(entry.path());
        }
    }
    found.sort();
    found
}

fn holds_only_evidence(place: &Path) {
    let held = below(place);
    for gone in ["target", EDITED, "work", "origin.git", "worktrees"] {
        assert!(!held.iter().any(|path| path.ends_with(gone)), "{held:#?}");
    }
    let bytes = size(place);
    assert!(bytes < EVIDENCE_AT_MOST, "{bytes} bytes: {held:#?}");
    let state = place.join("world/state");
    assert!(wf::log_path(&state).is_file());
    for kept in ["jobs", "prompts"] {
        assert!(!below(&state.join(kept)).is_empty(), "{kept}: {held:#?}");
    }
}

#[test]
fn a_trial_whose_runner_died_goes_on_with_the_session_it_started_and_is_recorded_once() {
    for kill in [Runner::dies_alone, Runner::dies_with_its_lane] {
        let case = Case::new("development");
        kill(case.starts_a_worker_that_waits());
        assert!(case.kept_records().is_empty());

        let resumes = case.runs(&[]);
        let resumed = std::thread::spawn(move || answers(resumes));
        std::thread::sleep(Duration::from_millis(500));
        case.lets_the_worker_go_on();
        let shown = resumed.join().unwrap();

        let trial = &shown["trial"];
        assert_eq!(trial["verdict"], json!({"is": "pass"}), "{trial:#}");
        assert_eq!(trial["sessions"].as_array().unwrap().len(), 2);
        assert_eq!(case.github.world.saw(), ["started"]);
        assert_eq!(
            case.kept_records(),
            [PathBuf::from(shown["path"].as_str().unwrap())]
        );
    }
}

#[test]
fn a_second_runner_is_refused_by_the_name_of_the_first_and_changes_nothing() {
    let case = Case::new("development");
    let mut first = case.starts_a_worker_that_waits();
    let made = files_in(&case.worlds());

    let output = case.runs(&[]).output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{output:?}");
    for part in [
        "Greet the world (greet) under arm current, repeat 1",
        &format!("process {}", first.pid()),
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert_eq!(files_in(&case.worlds()), made);
    assert!(case.kept_records().is_empty());

    case.lets_the_worker_go_on();
    first.wait_until("the first runner recorded its trial", || {
        !case.kept_records().is_empty()
    });
    assert_eq!(case.github.world.saw(), ["started"]);
}

#[test]
fn a_world_whose_state_file_is_missing_gives_no_verdict_and_is_not_made_again() {
    let case = Case::new("development");
    case.hears_late_that_a_service_started();
    case.starts_a_worker_that_waits().dies_with_its_lane();
    let world = files_in(&case.worlds())
        .into_iter()
        .find(|path| path.is_dir())
        .unwrap();
    std::fs::remove_file(world.join("world/state/state.db")).unwrap();

    let trial = case.records(&[]);
    assert_eq!(trial["verdict"]["is"], "no_verdict", "{trial:#}");
    let reason = trial["verdict"]["reason"].as_str().unwrap();
    assert!(reason.contains("state file"), "{reason}");
    assert_eq!(trial["ending"]["how"], "cannot_resume");
    assert_eq!(
        trial["sessions"].as_array().unwrap().len(),
        1,
        "the session it spent is named: {trial:#}"
    );
    assert_eq!(case.records(&[]), trial);
    assert_eq!(case.kept_records().len(), 1);
    assert_eq!(case.github.world.saw(), ["started"]);
}

fn services_started_in(world: &Path) -> Vec<JobName> {
    support::logged(&world.join("state"), "job.launched")
        .iter()
        .map(|job| JobName::new(job["name"].as_str().unwrap()).unwrap())
        .collect()
}

fn worker_of(os: &Systemd, world: &Path) -> (JobName, PathBuf) {
    let session = services_started_in(world).pop().unwrap();
    match os.observe(&session) {
        Observed::Running { pid, .. } => (session, Path::new("/proc").join(pid.to_string())),
        other => panic!("the worker is not running: {other:?}"),
    }
}

#[test]
fn a_trial_that_cannot_be_resumed_stops_the_worker_it_left_and_no_other_trials() {
    std::thread::scope(|each| {
        for (missing, kill) in [
            ("state/state.db", Runner::dies_with_its_lane as fn(Runner)),
            ("bin/gh", Runner::dies_with_its_lane),
            ("bin/gh", Runner::dies_alone),
            ("repo/.git/HEAD", Runner::dies_alone),
        ] {
            each.spawn(move || {
                let case = Case::new("development");
                let checkout_around_the_worlds = case.github.world.at("state");
                git(&checkout_around_the_worlds, &["init", "-q"]);
                git(
                    &checkout_around_the_worlds,
                    &["commit", "-q", "--allow-empty", "-m", "around"],
                );
                let services = case.github.world.stand_in.as_ref().unwrap();
                let os = Systemd::new().with_systemctl(services.systemctl());
                let runner = case.starts_a_worker_that_waits();
                let _lane = runner.its_group_ends_with_the_test();
                kill(runner);
                case.starts_a_worker_that_waits_in_repeat(2)
                    .dies_with_its_lane();
                let world = case.world_of_repeat(1);
                let (_, worker) = worker_of(&os, &world);
                let (session_of_another, worker_of_another) =
                    worker_of(&os, &case.world_of_repeat(2));
                assert!(worker.exists());
                std::fs::remove_file(world.join(missing)).unwrap();

                let shown = answers(case.runs(&[]));
                let trial = &shown["trial"];
                assert_eq!(trial["ending"]["how"], "cannot_resume", "{trial:#}");
                assert_eq!(shown["not_stopped"], json!([]), "{shown:#}");
                assert!(!worker.exists(), "{missing}: the worker still runs");
                assert_eq!(
                    os.names(os::JOB_PREFIX)
                        .unwrap()
                        .into_iter()
                        .filter(|loaded| services_started_in(&world).contains(loaded))
                        .collect::<Vec<_>>(),
                    [],
                    "{missing}"
                );
                assert_eq!(
                    worker_of(&os, &case.world_of_repeat(2)),
                    (session_of_another, worker_of_another)
                );
                assert_eq!(case.github.world.saw(), ["started"; 2]);
            });
        }
    });
}

#[test]
fn a_service_the_manager_does_not_answer_for_is_named_and_its_trial_is_recorded() {
    std::thread::scope(|each| {
        for kill in [Runner::dies_with_its_lane, Runner::dies_alone] {
            each.spawn(move || {
                let case = Case::new("development");
                let runner = case.starts_a_worker_that_waits();
                let _lane = runner.its_group_ends_with_the_test();
                kill(runner);
                let world = case.world_of_repeat(1);
                let session = services_started_in(&world).pop().unwrap();
                std::fs::remove_file(world.join("state/state.db")).unwrap();
                case.github
                    .world
                    .installs("systemctl", "echo 'Failed to connect to bus' >&2\nexit 1");

                let said = succeeds(
                    case.command(&["trial", "run", "--case", "greet", "--arm", "current"]),
                );
                let said = String::from_utf8(said.stdout).unwrap();
                for part in [
                    "Failed to connect to bus",
                    &format!("run systemctl --user stop {session}.service"),
                ] {
                    assert!(said.contains(part), "{part}: {said}");
                }
                assert_eq!(case.kept_records().len(), 1);
            });
        }
    });
}

#[test]
fn a_runner_that_died_before_recording_an_ended_unit_does_not_attempt_it_again() {
    let case = Case::new("development");
    case.github
        .world
        .worker_first("echo started >> \"$saw\"\nexit 0");
    let trials = case.github.world.at("state/trials");
    std::fs::create_dir_all(&trials).unwrap();
    let unwritable = trials.join("no-experiment");
    std::os::unix::fs::symlink(trials.join("missing"), &unwritable).unwrap();
    let died = case.runs(&[]).output().unwrap();
    assert!(!died.status.success(), "{died:?}");
    assert_eq!(case.github.world.saw(), ["started"]);
    std::fs::remove_file(&unwritable).unwrap();
    let world = files_in(&case.worlds())
        .into_iter()
        .find(|path| path.is_dir())
        .unwrap();
    let begun = std::fs::read(world.join("world/begun.json")).unwrap();
    let begun: Value = serde_json::from_slice(&begun).unwrap();

    let trial = case.records(&[]);
    assert_eq!(trial["started"], begun["started"]);
    assert_eq!(trial["ending"]["how"], "silent", "{trial:#}");
    assert_eq!(trial["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(case.github.world.saw(), ["started"]);
}

#[test]
fn a_world_left_half_made_before_any_session_is_made_afresh() {
    let case = Case::new("development");
    let first = case.records(&[]);
    for record in case.kept_records() {
        std::fs::remove_file(record).unwrap();
    }
    let world = Path::new(first["evidence"].as_str().unwrap()).join("world");
    std::fs::remove_file(world.join("begun.json")).unwrap();

    let again = case.records(&[]);
    assert_eq!(again["ending"], json!({"how": "handed_in"}), "{again:#}");
    assert_eq!(again["evidence"], first["evidence"]);
    assert_ne!(again["sessions"], first["sessions"]);
}

#[test]
fn a_recorded_trial_is_down_to_evidence_its_sealed_check_can_judge_again() {
    let case = Case::new("development");
    let world = &case.github.world;
    world.gate_first(BUILDS);
    for (repeat, script, verdict, code) in
        [("1", "", "fail", 1), ("2", GREETS_THE_WORLD, "pass", 0)]
    {
        world.worker_first(script);
        let shown = answers(case.runs(&["--repeat", repeat]));
        assert_eq!(shown["not_tidied"], Value::Null, "{shown:#}");
        assert!(shown["freed_bytes"].as_u64().unwrap() >= LARGE, "{shown:#}");
        let trial = &shown["trial"];
        assert_eq!(trial["verdict"]["is"], verdict, "{trial:#}");
        let place = Path::new(trial["evidence"].as_str().unwrap());
        holds_only_evidence(place);
        assert_eq!(logged(trial, "run.ended").len(), 1);

        let commit = trial["facts"]["handed_in"].as_str().unwrap();
        let repo = place.join("world/repo");
        assert_eq!(git(&repo, &["rev-parse", "refs/trial/handed-in"]), commit);
        git(&repo, &["fsck", "--full", "--strict"]);
        let again = case
            .command(&[
                "case",
                "check",
                "greet",
                "--use",
                "development",
                "--candidate",
                commit,
                "--repo",
            ])
            .arg(&repo)
            .output()
            .unwrap();
        assert_eq!(again.status.code(), Some(code), "{again:?}");
    }

    world.worker_first(CANNOT);
    let nothing = case.records(&["--repeat", "3"]);
    let place = Path::new(nothing["evidence"].as_str().unwrap());
    assert!(!place.join("world/repo").exists());
    assert_eq!(logged(&nothing, "run.ended").len(), 1);
}

#[test]
fn tidy_reduces_a_trial_only_once_it_has_a_record_that_names_its_commit() {
    let case = Case::new("development");
    let world = &case.github.world;
    let tidy = || case.command(&["--json", "trial", "tidy"]);
    let none = answers(tidy());
    assert_eq!(
        none,
        json!({"freed_bytes": 0, "recorded": 0, "without_a_record": 0, "failed": []})
    );

    let mut record = case.records(&[]);
    let at_the_base = git(&world.repo(), &["rev-parse", "origin/main"]);
    world.gate_first(BUILDS);
    let place = case.worlds().canonicalize().unwrap().join("interrupted");
    let ended = world.runs_a_trial(
        &at_the_base,
        &world.freezes_an_issue(),
        &place.join("world"),
    );
    let whole = below(&place);
    let left = answers(tidy());
    assert_eq!(left["recorded"], 1, "{left:#}");
    assert_eq!(left["without_a_record"], 1, "{left:#}");
    assert_eq!(below(&place), whole);
    assert!(size(&place) >= LARGE);
    let said = succeeds(case.command(&["trial", "tidy"])).stdout;
    let said = String::from_utf8(said).unwrap();
    assert!(said.contains("without a record: 1"), "{said}");

    record["repeat"] = json!(2);
    record["evidence"] = json!(place);
    record["facts"] = json!({});
    let add = || case.command(&["--json", "experiment", "trial", "add"]);
    let added = support::told(add(), &record);
    assert!(added.status.success(), "{added:?}");
    let added: Value = serde_json::from_slice(&added.stdout).unwrap();
    let refused = tidy().output().unwrap();
    assert!(!refused.status.success(), "{refused:?}");
    assert!(String::from_utf8_lossy(&refused.stderr).contains("but not which"));
    assert_eq!(below(&place), whole);

    let commit = ended.handed_in.unwrap();
    record["facts"] = json!({"handed_in": commit});
    std::fs::write(added["path"].as_str().unwrap(), record.to_string()).unwrap();
    let reduced = answers(tidy());
    assert_eq!(reduced["recorded"], 2, "{reduced:#}");
    assert_eq!(reduced["without_a_record"], 0, "{reduced:#}");
    assert!(
        reduced["freed_bytes"].as_u64().unwrap() >= LARGE,
        "{reduced:#}"
    );
    holds_only_evidence(&place);
    assert_eq!(
        git(&ended.repo, &["show", &format!("{commit}:{EDITED}")]),
        "hello"
    );
    assert_eq!(answers(tidy())["freed_bytes"], 0);
}

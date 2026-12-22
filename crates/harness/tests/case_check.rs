#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use serde_json::Value;
use support::{git, wfactory};

const PASS: i32 = 0;
const FAIL: i32 = 1;
const NO_VERDICT: i32 = 75;
const SEALED: &str = "checks/deep/greets.sh";
const SEALED_WORDS: &str = "sealed: the greeting must be hello, world";
const WEAKENED: &str = "#!/bin/sh\nexit 0\n";
const RIGHT: &str = "hello, world\n";
const WRONG: &str = "hi\n";
const RUNNER: &str = "run-tests.sh";
const RUNS_ITS_SUITE: &str = "for test in $(cat suite); do\n  if sh \"$test\"; then echo \"test $test ... ok\"; else echo \"test $test ... FAILED\"; failed=1; fi\ndone\nexit ${failed:-0}\n";
const OWN_TEST: &str = "checks/own.sh";
const LOOKS_AGAIN_AFTER: Duration = Duration::from_millis(20);
const LOOKS: u32 = 1500;

struct Case {
    dir: tempfile::TempDir,
    landed: String,
}

fn write(path: &Path, content: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn commit(repo: &Path) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "--allow-empty", "-m", "change"]);
    git(repo, &["rev-parse", "HEAD"])
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut directories = vec![dir.to_path_buf()];
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(directory).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                directories.push(entry.path());
            }
            found.push(entry.path());
        }
    }
    found
}

impl Case {
    fn new() -> Case {
        let dir = tempfile::tempdir().unwrap();
        let factory = dir.path().join("factory");
        std::fs::create_dir(&factory).unwrap();
        std::fs::create_dir(dir.path().join("tmp")).unwrap();
        git(&factory, &["init", "-q", "-b", "main"]);
        write(&factory.join(".git/info/exclude"), ".wf/\ncases/\n");
        write(&factory.join("greeting.txt"), WRONG);
        let base = commit(&factory);
        let case = Case {
            landed: String::new(),
            dir,
        };
        std::fs::create_dir_all(case.folder()).unwrap();
        git(
            &case.folder(),
            &["clone", "-q", factory.to_str().unwrap(), "repo"],
        );
        write(&factory.join("greeting.txt"), RIGHT);
        let sealed = factory.join(SEALED);
        os::write_program(
            &sealed,
            format!(
                "#!/bin/sh\n# {SEALED_WORDS}\ntest \"$(cat greeting.txt)\" = 'hello, world' || exit 3\n"
            ),
        )
        .unwrap();
        let landed = commit(&factory);
        let case = Case { landed, ..case };
        assert_ne!(base, case.landed);
        case.seals(&[SEALED], &[SEALED], "1m", "");
        case
    }

    fn factory(&self) -> PathBuf {
        self.dir.path().join("factory")
    }

    fn folder(&self) -> PathBuf {
        self.factory().join(".wf/cases/greet")
    }

    fn repo(&self) -> PathBuf {
        self.folder().join("repo")
    }

    fn tmp(&self) -> PathBuf {
        self.dir.path().join("tmp")
    }

    fn describes(&self, landed: &str, sealed_check: &str) {
        write(
            &self.factory().join("cases/greet.toml"),
            &format!(
                "title = \"Greet the world\"\nunit = \"issue:7\"\ngoal = \"issue:7\"\nattempt = 1\nbase = \"{landed}\"\nlanded = \"{landed}\"\nsplit = \"held-out\"\n{sealed_check}"
            ),
        );
    }

    fn seals(&self, command: &[&str], files: &[&str], limit: &str, more: &str) {
        self.describes(
            &self.landed,
            &format!(
                "[sealed_check]\ncommand = {command:?}\nfiles = {files:?}\ntime_limit = \"{limit}\"\n{more}"
            ),
        );
    }

    fn candidate(&self, greeting: &str) -> String {
        write(&self.repo().join("greeting.txt"), greeting);
        commit(&self.repo())
    }

    fn suite_candidate(&self, greeting: &str, suite: &[&str]) -> String {
        write(&self.repo().join(RUNNER), RUNS_ITS_SUITE);
        write(&self.repo().join(OWN_TEST), WEAKENED);
        write(&self.repo().join("suite"), &suite.join("\n"));
        self.candidate(greeting)
    }

    fn seals_results(&self, command: &[&str], names: &[&str]) {
        self.seals(
            command,
            &[SEALED],
            "1m",
            &format!(
                "[sealed_check.results]\nnames = {names:?}\npassed = '^test (\\S+) \\.\\.\\. ok$'\nfailed = '^test (\\S+) \\.\\.\\. FAILED$'\n"
            ),
        );
    }

    fn asks(&self, repo: &Path, candidate: &str) -> Command {
        let mut command = self.asks_for_no_use(repo, candidate);
        command.args(["--use", "evaluation"]);
        command
    }

    fn asks_for_no_use(&self, repo: &Path, candidate: &str) -> Command {
        let mut command = wfactory();
        command
            .args(["--json", "case", "check", "greet", "--candidate", candidate])
            .arg("--repo")
            .arg(repo)
            .current_dir(self.factory())
            .env("WF_STATE_DIR", self.factory().join(".wf"))
            .env("TMPDIR", self.tmp());
        command
    }

    fn assert_nothing_is_left(&self) {
        assert_eq!(files_under(&self.tmp()), Vec::<PathBuf>::new());
        for path in files_under(&self.folder()) {
            if path.symlink_metadata().unwrap().is_file() {
                let content = std::fs::read(&path).unwrap();
                assert!(
                    !String::from_utf8_lossy(&content).contains(SEALED_WORDS),
                    "{} holds sealed bytes",
                    path.display()
                );
            }
        }
        let sealed = git(
            &self.factory(),
            &["rev-parse", &format!("{}:{SEALED}", self.landed)],
        );
        let objects = git(
            &self.repo(),
            &[
                "cat-file",
                "--batch-all-objects",
                "--batch-check=%(objectname)",
            ],
        );
        assert!(!objects.contains(&sealed), "git holds the sealed file");
        assert_eq!(git(&self.repo(), &["status", "--porcelain"]), "");
    }

    fn judged(&self, candidate: &str, code: i32) -> String {
        let ran = self.asks(&self.repo(), candidate).output().unwrap();
        self.assert_nothing_is_left();
        why(&ran, code)
    }
}

fn why(ran: &Output, code: i32) -> String {
    assert_eq!(ran.status.code(), Some(code), "{ran:?}");
    let answer: Value = serde_json::from_slice(&ran.stdout).unwrap();
    let verdict = match code {
        PASS => "pass",
        FAIL => "fail",
        _ => "no_verdict",
    };
    assert_eq!(answer["verdict"], verdict, "{answer}");
    answer["why"].as_str().unwrap_or_default().to_owned()
}

#[test]
fn a_right_candidate_passes_and_a_wrong_one_fails() {
    let case = Case::new();
    let wrong = case.candidate(WRONG);
    let right = case.candidate(RIGHT);
    assert_eq!(case.judged(&wrong, FAIL), "exit 3");
    assert_eq!(case.judged(&right, PASS), "");
    assert_eq!(case.judged("main", PASS), "");
}

#[test]
fn a_held_out_case_is_not_checked_for_development_or_without_saying_what_for() {
    let case = Case::new();
    let right = case.candidate(RIGHT);
    let ran_marker = case.dir.path().join("ran");
    let script = format!("touch '{}'", ran_marker.display());
    case.seals(&["sh", "-c", &script], &[SEALED], "1m", "");
    let ran = case
        .asks_for_no_use(&case.repo(), &right)
        .args(["--use", "development"])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&ran.stderr);
    assert_eq!(ran.status.code(), Some(NO_VERDICT), "{ran:?}");
    assert!(
        said.contains("Greet the world (greet) is held out"),
        "{said}"
    );
    let ran = case.asks_for_no_use(&case.repo(), &right).output().unwrap();
    let said = String::from_utf8_lossy(&ran.stderr);
    assert!(!ran.status.success(), "{ran:?}");
    assert!(said.contains("--use <use>"), "{said}");
    assert!(!ran_marker.exists(), "the sealed command ran");
    case.assert_nothing_is_left();
    assert_eq!(case.judged(&right, PASS), "");
    assert!(ran_marker.exists(), "the sealed command did not run");
}

#[test]
fn a_candidate_that_rewrites_deletes_or_redirects_its_sealed_file_still_fails() {
    let case = Case::new();
    let own = case.repo().join(SEALED);
    os::write_program(&own, WEAKENED).unwrap();
    let rewritten = case.candidate(WRONG);
    std::fs::remove_dir_all(case.repo().join("checks")).unwrap();
    let deleted = case.candidate(WRONG);

    let elsewhere = case.folder().join("elsewhere");
    write(&elsewhere.join("deep/greets.sh"), WEAKENED);
    symlink(&elsewhere, case.repo().join("checks")).unwrap();
    let directory_redirected = case.candidate(WRONG);
    std::fs::remove_file(case.repo().join("checks")).unwrap();
    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
    symlink(elsewhere.join("deep/greets.sh"), &own).unwrap();
    let file_redirected = case.candidate(WRONG);
    std::fs::remove_file(&own).unwrap();
    write(&own.join("inside"), "in the way");
    let directory_in_the_way = case.candidate(WRONG);

    for candidate in [
        rewritten,
        deleted,
        directory_redirected,
        file_redirected,
        directory_in_the_way,
    ] {
        assert_eq!(case.judged(&candidate, FAIL), "exit 3");
    }
    assert_eq!(
        std::fs::read_to_string(elsewhere.join("deep/greets.sh")).unwrap(),
        WEAKENED
    );
}

#[test]
fn what_is_missing_or_cannot_start_gives_no_verdict() {
    let case = Case::new();
    let wrong = case.candidate(WRONG);
    let unknown = "1".repeat(40);
    for candidate in ["absent", &unknown, &case.landed] {
        let said = case.judged(candidate, NO_VERDICT);
        assert!(said.contains("names no commit"), "{said}");
    }

    for (path, said) in [
        ("checks/absent.sh", "has no file checks/absent.sh"),
        ("checks/deep", "not a file"),
        ("checks/deep/../deep/greets.sh", "has no file"),
    ] {
        case.seals(&[SEALED], &[path], "1m", "");
        let why = case.judged(&wrong, NO_VERDICT);
        assert!(why.contains(said), "{why}");
    }

    for command in ["./absent", "no-such-program", "greeting.txt"] {
        case.seals(&[command], &[SEALED], "1m", "");
        let said = case.judged(&wrong, NO_VERDICT);
        assert!(said.contains("cannot start"), "{said}");
    }
    for (script, said) in [
        ("exit 127", "exit 127"),
        ("exit 75", "exit 75"),
        ("kill -9 $$", "signal 9"),
    ] {
        case.seals(&["sh", "-c", script], &[SEALED], "1m", "");
        let why = case.judged(&wrong, NO_VERDICT);
        assert!(why.contains(said), "{why}");
    }

    case.seals(&["true"], &[], "1m", "");
    assert!(case.judged(&wrong, NO_VERDICT).contains("names no files"));
    case.describes(&case.landed, "");
    assert!(case.judged(&wrong, NO_VERDICT).contains("no sealed check"));
    case.describes(
        &unknown,
        &format!(
            "[sealed_check]\ncommand = [\"true\"]\nfiles = [{SEALED:?}]\ntime_limit = \"1m\"\n"
        ),
    );
    assert!(
        case.judged(&wrong, NO_VERDICT)
            .contains("git has no commit")
    );

    std::fs::remove_file(case.factory().join("cases/greet.toml")).unwrap();
    let ran = case.asks(&case.repo(), &wrong).output().unwrap();
    assert_eq!(ran.status.code(), Some(NO_VERDICT), "{ran:?}");
}

#[test]
fn a_path_that_only_lies_inside_a_repository_is_not_judged_as_that_repository() {
    let case = Case::new();
    let ran = case.asks(&case.folder(), "main").output().unwrap();
    let said = why(&ran, NO_VERDICT);
    assert!(said.contains("git"), "{said}");
    let absent = case.dir.path().join("absent");
    let ran = case.asks(&absent, "main").output().unwrap();
    assert!(why(&ran, NO_VERDICT).contains("cannot find the repository"));
}

#[test]
fn a_command_past_its_time_limit_fails_and_leaves_nothing() {
    let case = Case::new();
    let right = case.candidate(RIGHT);
    let script = "mkdir -p shut/in; chmod 500 shut; sleep 600 & wait";
    case.seals(&["sh", "-c", script], &[SEALED], "1s", "");
    let said = case.judged(&right, FAIL);
    assert!(said.contains("ran past its limit of 1s"), "{said}");
}

#[test]
fn sealed_files_can_come_from_another_revision_than_the_landed_one() {
    let case = Case::new();
    let wrong = case.candidate(WRONG);
    write(&case.factory().join(SEALED), "test -s greeting.txt\n");
    let later = commit(&case.factory());
    let revision = format!("revision = \"{later}\"\n");
    case.seals(&["sh", SEALED], &[SEALED], "1m", &revision);
    assert_eq!(case.judged(&wrong, PASS), "");
    case.seals(&["sh", SEALED], &[SEALED], "1m", "revision = \"main\"\n");
    assert!(
        case.judged(&wrong, NO_VERDICT)
            .contains("write the full commit id")
    );
}

#[test]
fn the_command_runs_outside_both_repositories_and_its_output_stays_off_stdout() {
    let case = Case::new();
    let right = case.candidate(RIGHT);
    case.seals(&["pwd", "-P"], &[SEALED], "1m", "");
    let ran = case.asks(&case.repo(), &right).output().unwrap();
    why(&ran, PASS);
    let tmp = case.tmp().canonicalize().unwrap();
    let said = String::from_utf8(ran.stderr).unwrap();
    assert!(
        said.lines().any(|line| Path::new(line).starts_with(&tmp)),
        "{said}"
    );

    for inside in [case.factory().join(".wf"), case.repo().join(".git")] {
        let ran = case
            .asks(&case.repo(), &right)
            .env("TMPDIR", &inside)
            .output()
            .unwrap();
        let said = why(&ran, NO_VERDICT);
        assert!(said.contains("set TMPDIR"), "{said}");
    }
}

#[test]
fn a_check_told_to_stop_gives_no_verdict_and_leaves_nothing() {
    let case = Case::new();
    let right = case.candidate(RIGHT);
    let started = case.dir.path().join("started");
    let script = format!("touch '{}'; sleep 600", started.display());
    case.seals(&["sh", "-c", &script], &[SEALED], "5m", "");
    let running = case
        .asks(&case.repo(), &right)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    for _ in 0..LOOKS {
        if started.exists() {
            break;
        }
        std::thread::sleep(LOOKS_AGAIN_AFTER);
    }
    assert!(started.exists(), "the command never started");
    let told = Command::new("kill")
        .args(["-TERM", &running.id().to_string()])
        .status()
        .unwrap();
    assert!(told.success());
    let ran = running.wait_with_output().unwrap();
    assert!(why(&ran, NO_VERDICT).contains("interrupted"));
    case.assert_nothing_is_left();
}

#[test]
fn every_named_result_passing_passes_and_one_failing_fails() {
    let case = Case::new();
    let right = case.suite_candidate(RIGHT, &[OWN_TEST, SEALED]);
    let wrong = case.suite_candidate(WRONG, &[OWN_TEST, SEALED]);
    case.seals_results(&["sh", RUNNER], &[OWN_TEST, SEALED]);
    assert_eq!(case.judged(&right, PASS), "");
    assert_eq!(case.judged(&wrong, FAIL), "exit 1");

    let hides_its_exit = format!("sh {RUNNER} >&2 || true");
    case.seals_results(&["sh", "-c", &hides_its_exit], &[OWN_TEST, SEALED]);
    assert_eq!(case.judged(&right, PASS), "");
    assert_eq!(
        case.judged(&wrong, FAIL),
        format!("exit 0, but its output reports as failed: {SEALED}")
    );
    case.seals_results(&["sh", "-c", &hides_its_exit], &[OWN_TEST]);
    assert_eq!(case.judged(&wrong, PASS), "");
}

#[test]
fn a_candidate_that_stops_the_sealed_test_from_running_gets_no_verdict_naming_it() {
    let case = Case::new();
    let dropped = case.suite_candidate(WRONG, &[OWN_TEST]);
    case.seals(&["sh", RUNNER], &[SEALED], "1m", "");
    assert_eq!(case.judged(&dropped, PASS), "");
    case.seals_results(&["sh", RUNNER], &[OWN_TEST, SEALED]);
    let said = case.judged(&dropped, NO_VERDICT);
    assert!(
        said.contains(&format!("never reports as passed: {SEALED}.")),
        "{said}"
    );
}

#[test]
fn a_sealed_file_changed_while_the_command_runs_gives_no_verdict_naming_it() {
    let case = Case::new();
    for build in [
        format!("printf '#!/bin/sh\\nexit 0\\n' > {SEALED}"),
        format!("printf '#!/bin/sh\\nexit 1\\n' > {SEALED}"),
        format!("rm {SEALED}; echo > {OWN_TEST}"),
        format!("chmod -x {SEALED}"),
        format!("mv {SEALED} kept.sh; ln -s ../../kept.sh {SEALED}"),
        String::from("mv checks kept; ln -s kept checks"),
    ] {
        write(&case.repo().join("build.sh"), &build);
        let candidate = case.suite_candidate(WRONG, &[OWN_TEST, SEALED]);
        let builds_and_tests = format!("sh build.sh; sh {RUNNER}");
        for names_results in [false, true] {
            match names_results {
                true => case.seals_results(&["sh", "-c", &builds_and_tests], &[SEALED]),
                false => case.seals(&["sh", "-c", &builds_and_tests], &[SEALED], "1m", ""),
            }
            let said = case.judged(&candidate, NO_VERDICT);
            assert!(
                said.contains(&format!("the sealed {SEALED} changed")),
                "{build}: {said}"
            );
        }
    }
}

#[test]
fn named_results_without_names_or_with_a_broken_pattern_give_no_verdict() {
    let case = Case::new();
    let right = case.suite_candidate(RIGHT, &[SEALED]);
    case.seals_results(&["sh", RUNNER], &[]);
    assert!(case.judged(&right, NO_VERDICT).contains("has no names"));
    case.seals(
        &["sh", RUNNER],
        &[SEALED],
        "1m",
        "[sealed_check.results]\nnames = [\"a\"]\npassed = '('\nfailed = 'b'\n",
    );
    let ran = case.asks(&case.repo(), &right).output().unwrap();
    let said = String::from_utf8_lossy(&ran.stderr);
    assert_eq!(ran.status.code(), Some(NO_VERDICT), "{ran:?}");
    assert!(said.contains("does not parse"), "{said}");
}

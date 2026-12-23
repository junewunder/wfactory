#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use support::{git, wfactory};

const NO_VERDICT: i32 = 75;
const LOOKS_AGAIN_AFTER: Duration = Duration::from_millis(20);
const AFTER_THE_LATE_WRITE: Duration = Duration::from_millis(1500);
const LOOKS: u32 = 1500;

struct Candidate {
    dir: tempfile::TempDir,
    commit: String,
}

impl Candidate {
    fn new() -> Candidate {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        let commit = |files: &[(&str, &str)]| {
            for (name, content) in files {
                std::fs::write(repo.join(name), content).unwrap();
            }
            git(&repo, &["add", "-A"]);
            git(&repo, &["commit", "-q", "-m", "change"]);
            git(&repo, &["rev-parse", "HEAD"])
        };
        commit(&[("named", "base\n"), ("other", "base\n")]);
        git(&repo, &["tag", "base"]);
        let commit = commit(&[
            ("named", "candidate\n"),
            ("other", "candidate\n"),
            ("added", "candidate\n"),
        ]);
        Candidate { dir, commit }
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn with_base(&self, base: &str, script: &str) -> Command {
        let mut command = wfactory();
        command
            .args(["proof", "with-base", "--base", base])
            .args(["--path", "named", "--path", "added", "--"])
            .args(["sh", "-c", script])
            .current_dir(self.repo())
            .env("WF_STATE_DIR", self.dir.path().join("state"));
        command
    }

    fn assert_put_back(&self) {
        assert_eq!(git(&self.repo(), &["status", "--porcelain"]), "");
        assert_eq!(git(&self.repo(), &["rev-parse", "HEAD"]), self.commit);
        assert_eq!(read(&self.repo().join("named")), "candidate\n");
        assert_eq!(read(&self.repo().join("added")), "candidate\n");
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn the_command_sees_the_bases_named_paths_and_its_status_is_passed_on() {
    let candidate = Candidate::new();
    for status in [0, 3] {
        let script = format!("cat named other; test ! -e added || echo added; exit {status}");
        let ran = candidate.with_base("base", &script).output().unwrap();
        assert_eq!(ran.status.code(), Some(status), "{ran:?}");
        assert_eq!(
            String::from_utf8(ran.stdout).unwrap(),
            "base\ncandidate\n",
            "added must not exist while the command runs"
        );
        candidate.assert_put_back();
    }
}

#[test]
fn an_unknown_revision_a_dirty_tree_and_a_state_that_cannot_open_give_no_verdict() {
    let candidate = Candidate::new();
    let unknown = candidate.with_base("absent", "echo ran").output().unwrap();
    assert_eq!(unknown.status.code(), Some(NO_VERDICT), "{unknown:?}");
    assert!(unknown.stdout.is_empty());
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("\"absent\" names no commit"));

    let state = candidate.dir.path().join("broken");
    std::fs::create_dir_all(state.join("state.db")).unwrap();
    let broken = candidate
        .with_base("base", "echo ran")
        .env("WF_STATE_DIR", &state)
        .output()
        .unwrap();
    assert_eq!(broken.status.code(), Some(NO_VERDICT), "{broken:?}");
    candidate.assert_put_back();

    let state = candidate.dir.path().join("file");
    std::fs::write(&state, "").unwrap();
    let not_a_directory = candidate
        .with_base("base", "echo ran")
        .env("WF_STATE_DIR", &state)
        .output()
        .unwrap();
    assert_eq!(
        not_a_directory.status.code(),
        Some(NO_VERDICT),
        "{not_a_directory:?}"
    );
    assert!(not_a_directory.stdout.is_empty());
    candidate.assert_put_back();

    let bare = candidate.dir.path().join("bare");
    let linked = candidate.dir.path().join("linked");
    let (bare_shown, linked_shown) = (bare.to_str().unwrap(), linked.to_str().unwrap());
    git(
        &candidate.repo(),
        &["clone", "-q", "--bare", ".", bare_shown],
    );
    git(&bare, &["worktree", "add", "-q", linked_shown, "main"]);
    let unrecorded = candidate
        .with_base("base", "echo ran")
        .current_dir(&linked)
        .env_remove("WF_STATE_DIR")
        .output()
        .unwrap();
    assert_eq!(unrecorded.status.code(), Some(NO_VERDICT), "{unrecorded:?}");
    assert!(unrecorded.stdout.is_empty());
    assert!(String::from_utf8_lossy(&unrecorded.stderr).contains("--state-dir"));

    let edited = candidate.repo().join("other");
    std::fs::write(&edited, "mine\n").unwrap();
    std::fs::write(candidate.repo().join("untracked"), "mine\n").unwrap();
    let before = git(&candidate.repo(), &["status", "--porcelain"]);
    let dirty = candidate.with_base("base", "echo ran").output().unwrap();
    assert_eq!(dirty.status.code(), Some(NO_VERDICT), "{dirty:?}");
    assert!(dirty.stdout.is_empty());
    assert_eq!(git(&candidate.repo(), &["status", "--porcelain"]), before);
    assert_eq!(read(&edited), "mine\n");
    assert_eq!(read(&candidate.repo().join("named")), "candidate\n");
}

#[test]
fn a_run_told_who_acts_for_the_owner_is_refused_with_no_verdict() {
    let candidate = Candidate::new();
    let refused = wfactory()
        .args(["--by", "overseer", "proof", "with-base", "--base", "base"])
        .args(["--path", "named", "--", "echo", "ran"])
        .current_dir(candidate.repo())
        .env("WF_STATE_DIR", candidate.dir.path().join("state"))
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(NO_VERDICT), "{refused:?}");
    assert!(refused.stdout.is_empty());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("takes no --by overseer"));
    candidate.assert_put_back();
}

#[test]
fn a_run_told_to_stop_ends_its_command_and_puts_the_tree_back() {
    let candidate = Candidate::new();
    let started = candidate.dir.path().join("started");
    let script = format!(
        "(trap '' TERM; touch '{}'; sleep 1; echo late > named) >/dev/null 2>&1 & sleep 600",
        started.display()
    );
    let mut running = candidate
        .with_base("base", &script)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    for _ in 0..LOOKS {
        if started.exists() {
            break;
        }
        std::thread::sleep(LOOKS_AGAIN_AFTER);
    }
    assert!(started.exists(), "the command never started");
    assert_eq!(read(&candidate.repo().join("named")), "base\n");
    let told = Command::new("kill")
        .args(["-TERM", &running.id().to_string()])
        .status()
        .unwrap();
    assert!(told.success());
    assert_eq!(running.wait().unwrap().code(), Some(NO_VERDICT));
    candidate.assert_put_back();
    std::thread::sleep(AFTER_THE_LATE_WRITE);
    candidate.assert_put_back();
}

#[test]
fn old_tests_are_reported_on_stdout_with_the_answer_as_the_status() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join("tests")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    for expected in [1, 2] {
        let test = format!("#[test]\nfn answers() {{\n    assert_eq!(answer(), {expected});\n}}\n");
        std::fs::write(repo.join("tests/toy.rs"), test).unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "change"]);
    }
    for (base, script, status, says) in [
        (
            "HEAD~1",
            "echo 'test answers ... ok'",
            0,
            "- still passes: answers",
        ),
        (
            "HEAD~1",
            "echo 'test answers ... FAILED'; exit 101",
            1,
            "- fails on the candidate: answers",
        ),
        ("HEAD~1", "exit 0", NO_VERDICT, "- could not tell: answers"),
        ("HEAD", "exit 9", 0, "the command was not run"),
        ("absent", "exit 0", NO_VERDICT, ""),
    ] {
        let ran = wfactory()
            .args([
                "proof",
                "base-tests",
                "--base",
                base,
                "--",
                "sh",
                "-c",
                script,
            ])
            .current_dir(&repo)
            .env("WF_STATE_DIR", dir.path().join("state"))
            .output()
            .unwrap();
        assert_eq!(ran.status.code(), Some(status), "{ran:?}");
        let said = String::from_utf8(ran.stdout).unwrap();
        assert!(said.contains(says), "{said}");
        assert_eq!(git(&repo, &["status", "--porcelain"]), "");
    }
}

#[test]
fn new_tests_are_listed_apart_from_the_commands_output_and_the_verdict_is_the_status() {
    let candidate = Candidate::new();
    let repo = candidate.repo();
    std::fs::create_dir(repo.join("tests")).unwrap();
    std::fs::write(repo.join("tests/it.rs"), "#[test]\nfn holds() {}\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "test"]);
    let tied =
        "grep -q candidate named && echo 'test holds ... ok' || echo 'test holds ... FAILED'";
    for (base, script, status, said) in [
        (
            "base",
            tied,
            0,
            "tests/it.rs: holds: fails without the change\n",
        ),
        (
            "base",
            "echo 'test holds ... ok'",
            1,
            "tests/it.rs: holds: passes either way\n",
        ),
        (
            "base",
            "exit 0",
            NO_VERDICT,
            "tests/it.rs: holds: could not tell (the command printed no result for it)\n",
        ),
        ("HEAD", tied, 1, "the candidate added no tests\n"),
    ] {
        let ran = wfactory()
            .args(["proof", "new-tests", "--base", base, "--"])
            .args(["sh", "-c", script])
            .current_dir(&repo)
            .env("WF_STATE_DIR", candidate.dir.path().join("state"))
            .output()
            .unwrap();
        assert_eq!(ran.status.code(), Some(status), "{ran:?}");
        assert_eq!(String::from_utf8(ran.stdout).unwrap(), said);
        assert_eq!(git(&repo, &["status", "--porcelain"]), "");
    }
}

#[test]
fn a_goal_check_says_what_the_command_tells_and_the_verdict_is_the_status() {
    let candidate = Candidate::new();
    for (script, status, said) in [
        (
            "echo noise; grep -q candidate named",
            0,
            "the command judges the goal: it passes on the candidate and fails without the change (exit 1)\n",
        ),
        (
            "echo noise; exit 3",
            1,
            "the command fails on the candidate (exit 3)\n",
        ),
        (
            "echo noise; exit 0",
            1,
            "the command passes without the change, so it cannot tell the work from no work\n",
        ),
        (
            "echo noise; grep -q candidate named || exit 127",
            NO_VERDICT,
            "could not tell: without the change the command exited with 127, which says it did not run or gave no verdict\n",
        ),
    ] {
        let ran = wfactory()
            .args(["proof", "goal-check", "--base", "base", "--"])
            .args(["sh", "-c", script])
            .current_dir(candidate.repo())
            .env("WF_STATE_DIR", candidate.dir.path().join("state"))
            .output()
            .unwrap();
        assert_eq!(ran.status.code(), Some(status), "{ran:?}");
        assert_eq!(String::from_utf8(ran.stdout).unwrap(), said);
        assert!(String::from_utf8_lossy(&ran.stderr).contains("noise"));
        candidate.assert_put_back();
    }
}

#[test]
fn a_kept_table_is_what_the_proof_printed_and_is_gone_when_there_is_no_answer() {
    let candidate = Candidate::new();
    let repo = candidate.repo();
    std::fs::create_dir(repo.join("tests")).unwrap();
    std::fs::write(repo.join("tests/it.rs"), "#[test]\nfn holds() {}\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "a test"]);
    let commit = git(&repo, &["rev-parse", "HEAD"]);
    let tables = candidate.dir.path().join("tables");
    std::fs::create_dir(&tables).unwrap();
    for proof in ["new-tests", "base-tests"] {
        let kept = tables.join(format!("{proof}-{commit}.txt"));
        let runs = |base: &str| {
            wfactory()
                .args(["proof", proof, "--base", base, "--table-in", "../tables"])
                .args(["--", "sh", "-c", "echo 'test holds ... ok'"])
                .current_dir(&repo)
                .env("WF_STATE_DIR", candidate.dir.path().join("state"))
                .output()
                .unwrap()
        };
        let ran = runs("base");
        assert!(!ran.stdout.is_empty(), "{ran:?}");
        assert_eq!(read(&kept), String::from_utf8(ran.stdout).unwrap());
        let ran = runs("no-such-revision");
        assert_eq!(ran.status.code(), Some(NO_VERDICT), "{ran:?}");
        assert!(!kept.exists(), "Remove the table of an earlier run first");
    }
}

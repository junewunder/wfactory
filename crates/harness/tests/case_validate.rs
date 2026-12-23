#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use support::{git, wfactory};

const VALID: i32 = 0;
const INVALID: i32 = 1;
const UNPROVEN: i32 = 75;
const PROGRAM: &str = "greet.sh";
const LIBRARY: &str = "lib.sh";
const SEALED: &str = "checks/greets.sh";
const SAYS_HI: &str = "echo hi\n";
const LANDED_PROGRAM: &str = ". ./lib.sh\ngreeting_for \"$1\"\n";
const LANDED_LIBRARY: &str = "greeting_for() { echo \"hello, $1\"; }\n";
const OTHER_PROGRAM: &str = ". ./lib.sh\nsalute \"$1\"\n";
const OTHER_LIBRARY: &str = "salute() { printf 'hello, %s\\n' \"$1\"; }\n";
const ONLY_THE_EXAMPLE: &str = "test \"$1\" = world && echo 'hello, world' || echo hi\n";
const BY_BEHAVIOUR: &str = "for name in world moon; do\n  test \"$(sh greet.sh $name)\" = \"hello, $name\" || exit 3\ndone\n";
const BY_THE_LANDED_NAME: &str =
    ". ./lib.sh\ntest \"$(greeting_for moon)\" = 'hello, moon' || exit 3\n";
const BY_THE_EXAMPLE: &str = "test \"$(sh greet.sh world)\" = 'hello, world' || exit 3\n";
const LOOKS_AGAIN_AFTER: Duration = Duration::from_millis(20);
const LOOKS: u32 = 1500;

struct Case {
    dir: tempfile::TempDir,
    base: String,
}

fn write(path: &Path, content: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn commit(repo: &Path) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", "change"]);
    git(repo, &["rev-parse", "HEAD"])
}

impl Case {
    fn sealed_by(sealed: &str) -> Case {
        Case::with_command(sealed, &["sh", SEALED])
    }

    fn with_command(sealed: &str, command: &[&str]) -> Case {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("factory");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(dir.path().join("tmp")).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        write(&root.join(".gitignore"), ".wf/\n");
        write(&root.join(PROGRAM), SAYS_HI);
        let base = commit(&root);
        write(&root.join(PROGRAM), LANDED_PROGRAM);
        write(&root.join(LIBRARY), LANDED_LIBRARY);
        write(&root.join(SEALED), sealed);
        let landed = commit(&root);
        write(
            &root.join("cases/greet.toml"),
            &format!(
                "title = \"Greet by name\"\nunit = \"issue:7\"\ngoal = \"issue:7\"\nattempt = 1\nbase = \"{base}\"\nlanded = \"{landed}\"\nsplit = \"development\"\n[sealed_check]\ncommand = {command:?}\nfiles = [{SEALED:?}]\ntime_limit = \"5m\"\n"
            ),
        );
        commit(&root);
        Case { dir, base }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("factory")
    }

    fn state_dir(&self) -> PathBuf {
        self.root().join(".wf")
    }

    fn result_file(&self) -> PathBuf {
        self.state_dir()
            .join("cases/greet")
            .join(cases::VALIDITY_FILE)
    }

    fn tracks(&self, alternative: &str, content: &str) {
        write(&self.root().join("cases/greet").join(alternative), content);
        commit(&self.root());
    }

    fn alternative(&self, alternative: &str, files: &[(&str, &str)]) {
        let work = tempfile::tempdir().unwrap();
        let repo = work.path().join("repo");
        git(
            work.path(),
            &["clone", "-q", self.root().to_str().unwrap(), "repo"],
        );
        git(&repo, &["checkout", "-q", &self.base]);
        for (path, content) in files {
            write(&repo.join(path), content);
        }
        git(&repo, &["add", "-A"]);
        let patch = git(&repo, &["diff", "--binary", "--cached"]);
        self.tracks(alternative, &format!("{patch}\n"));
    }

    fn other_right(&self) {
        self.alternative(
            "right/other-names.patch",
            &[(PROGRAM, OTHER_PROGRAM), (LIBRARY, OTHER_LIBRARY)],
        );
    }

    fn known_wrong(&self) {
        self.alternative(
            "wrong/only-the-example.patch",
            &[(PROGRAM, ONLY_THE_EXAMPLE)],
        );
    }

    fn asks(&self) -> Command {
        let mut command = wfactory();
        command
            .args(["case", "validate", "greet", "--use", "development"])
            .current_dir(self.root())
            .env("WF_STATE_DIR", self.state_dir())
            .env("TMPDIR", self.dir.path().join("tmp"));
        command
    }

    fn validated(&self, code: i32) -> Value {
        let ran = self.asks().arg("--json").output().unwrap();
        assert_eq!(ran.status.code(), Some(code), "{ran:?}");
        self.assert_only_the_state_directory_changed();
        let answer: Value = serde_json::from_slice(&ran.stdout).unwrap();
        let written: Value =
            serde_json::from_slice(&std::fs::read(self.result_file()).unwrap()).unwrap();
        assert_eq!(answer, written);
        answer
    }

    fn refused(&self) -> String {
        let ran = self.asks().output().unwrap();
        assert_eq!(ran.status.code(), Some(UNPROVEN), "{ran:?}");
        assert!(!self.result_file().exists());
        said(&ran)
    }

    fn assert_only_the_state_directory_changed(&self) {
        assert_eq!(git(&self.root(), &["status", "--porcelain"]), "");
        let left = std::fs::read_dir(self.dir.path().join("tmp")).unwrap();
        assert_eq!(left.count(), 0, "a temporary repository is left");
    }
}

fn said(ran: &Output) -> String {
    String::from_utf8_lossy(&ran.stderr).into_owned()
}

fn verdicts(answer: &Value) -> Vec<(&str, &str)> {
    answer["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|run| {
            (
                run["run"].as_str().unwrap(),
                run["verdict"].as_str().unwrap(),
            )
        })
        .collect()
}

#[test]
fn a_check_that_passes_another_right_patch_and_fails_a_wrong_one_is_valid() {
    let case = Case::sealed_by(BY_BEHAVIOUR);
    case.other_right();
    case.known_wrong();
    let answer = case.validated(VALID);
    assert_eq!(answer["result"], "valid", "{answer}");
    assert_eq!(
        verdicts(&answer),
        [
            ("base", "fail"),
            ("landed", "pass"),
            ("no such revision", "no_verdict"),
            ("right/other-names.patch", "pass"),
            ("wrong/only-the-example.patch", "fail"),
        ]
    );
    let ran = case.asks().output().unwrap();
    let words = String::from_utf8(ran.stdout).unwrap();
    for line in [
        "base: fail, as it must (exit 3)",
        "right/other-names.patch: pass, as it must",
        "Greet by name (greet): valid",
    ] {
        assert!(words.lines().any(|said| said == line), "{line}: {words}");
    }
}

#[test]
fn a_check_that_calls_the_landed_changes_function_is_invalid_by_the_right_patch() {
    let case = Case::sealed_by(BY_THE_LANDED_NAME);
    case.other_right();
    case.known_wrong();
    let answer = case.validated(INVALID);
    assert_eq!(answer["result"], "invalid", "{answer}");
    assert_eq!(answer["disagreed"], json!(["right/other-names.patch"]));
    assert_eq!(
        verdicts(&answer)[..2],
        [("base", "fail"), ("landed", "pass")]
    );
}

#[test]
fn a_check_that_only_replays_the_reported_example_is_invalid_by_the_wrong_patch() {
    let case = Case::sealed_by(BY_THE_EXAMPLE);
    case.other_right();
    case.known_wrong();
    let answer = case.validated(INVALID);
    assert_eq!(answer["disagreed"], json!(["wrong/only-the-example.patch"]));
}

#[test]
fn a_patch_that_does_not_apply_gives_no_verdict_and_the_case_is_not_valid() {
    for side in ["right", "wrong"] {
        let case = Case::sealed_by(BY_BEHAVIOUR);
        case.other_right();
        case.known_wrong();
        let stale = format!("{side}/stale.patch");
        case.tracks(
            &stale,
            "--- a/greet.sh\n+++ b/greet.sh\n@@ -1 +1 @@\n-echo hey\n+echo hello\n",
        );
        let answer = case.validated(INVALID);
        assert_eq!(answer["disagreed"], json!([stale]));
        let runs = answer["runs"].as_array().unwrap();
        let run = runs.iter().find(|run| run["run"] == *stale).unwrap();
        assert_eq!(run["verdict"], "no_verdict", "{run}");
        let why = run["why"].as_str().unwrap();
        assert!(why.contains("does not apply"), "{why}");
    }
}

#[test]
fn a_case_without_a_right_or_a_wrong_alternative_is_unproven() {
    let case = Case::sealed_by(BY_BEHAVIOUR);
    let answer = case.validated(UNPROVEN);
    assert_eq!(answer["result"], "unproven", "{answer}");
    assert_eq!(answer["lacks"], json!(["right", "wrong"]));
    case.other_right();
    assert_eq!(case.validated(UNPROVEN)["lacks"], json!(["wrong"]));
    case.known_wrong();
    assert_eq!(case.validated(VALID)["result"], "valid");
}

#[test]
fn a_case_whose_unit_has_not_landed_is_proven_by_its_alternatives_alone() {
    let case = Case::sealed_by(BY_BEHAVIOUR);
    case.other_right();
    case.known_wrong();
    let file = case.root().join("cases/greet.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    let landed = text
        .lines()
        .find_map(|line| line.strip_prefix("landed = "))
        .unwrap();
    let unlanded = text.replace(&format!("landed = {landed}\n"), "").replace(
        "[sealed_check]\n",
        &format!("[sealed_check]\nrevision = {landed}\n"),
    );
    write(&file, &unlanded);
    commit(&case.root());
    let answer = case.validated(VALID);
    assert_eq!(
        verdicts(&answer),
        [
            ("base", "fail"),
            ("no such revision", "no_verdict"),
            ("right/other-names.patch", "pass"),
            ("wrong/only-the-example.patch", "fail"),
        ]
    );
}

#[test]
fn a_disagreement_is_invalid_even_without_alternatives() {
    let case = Case::sealed_by("exit 0\n");
    let answer = case.validated(INVALID);
    assert_eq!(answer["disagreed"], json!(["base"]));
}

#[test]
fn a_file_among_the_alternatives_that_is_no_patch_is_refused_by_name() {
    let case = Case::sealed_by(BY_BEHAVIOUR);
    case.tracks("right/other.diff", "");
    let said = case.refused();
    assert!(
        said.contains("right/other.diff is not a patch file"),
        "{said}"
    );
}

#[test]
fn a_validation_told_to_stop_runs_nothing_more_and_writes_no_result() {
    let dir = tempfile::tempdir().unwrap();
    let started = dir.path().join("started");
    let script = format!("echo run >> '{}'; sleep 600", started.display());
    let case = Case::with_command(BY_BEHAVIOUR, &["sh", "-c", &script]);
    let running = case
        .asks()
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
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
    assert_eq!(ran.status.code(), Some(UNPROVEN), "{ran:?}");
    assert!(said(&ran).contains("nothing more is run"), "{ran:?}");
    assert_eq!(std::fs::read_to_string(&started).unwrap(), "run\n");
    assert!(!case.result_file().exists());
    case.assert_only_the_state_directory_changed();
}

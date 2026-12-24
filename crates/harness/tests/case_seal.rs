#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::{Value, json};
use support::{git, wfactory};

const NO_VERDICT: i32 = 75;
const FIX: &str = "src/greeting.txt";
const RIGHT: &str = "hello, world\n";
const WRONG: &str = "hi\n";
const LANDED_TEST: &str = "tests/greets.sh";
const TESTS_THE_FIX: &str = "test \"$(cat src/greeting.txt)\" = 'hello, world'\n";
const PASSES_ANYWHERE: &str = "exit 0\n";
const RUNS_EACH_TEST: &str = "echo ran >> \"$RAN\"\nfor test in tests/*.sh; do\n  if sh \"$test\"; then echo \"test $test ... ok\"; else echo \"test $test ... FAILED\"; failed=1; fi\ndone\nexit ${failed:-0}\n";
const RUNS: &[&str] = &["sh", "run-tests.sh"];

struct Fixture {
    dir: tempfile::TempDir,
    base: String,
    landed: String,
}

fn commit(repo: &Path, files: &[(&str, &str)]) -> String {
    for (path, content) in files {
        let path = repo.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "--allow-empty", "-m", "change"]);
    git(repo, &["rev-parse", "HEAD"])
}

impl Fixture {
    fn new(before: &[(&str, &str)], landed: &[(&str, &str)]) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let factory = dir.path().join("factory");
        std::fs::create_dir_all(factory.join("cases")).unwrap();
        std::fs::create_dir(dir.path().join("tmp")).unwrap();
        git(&factory, &["init", "-q", "-b", "main"]);
        std::fs::write(factory.join(".git/info/exclude"), ".wf/\ncases/\n").unwrap();
        commit(&factory, &[("run-tests.sh", RUNS_EACH_TEST), (FIX, WRONG)]);
        let base = commit(&factory, before);
        let landed = commit(&factory, landed);
        let fixture = Fixture { dir, base, landed };
        fixture.describes(&fixture.base, &fixture.landed, "");
        fixture
    }

    fn factory(&self) -> PathBuf {
        self.dir.path().join("factory")
    }

    fn manifest(&self) -> PathBuf {
        self.factory().join("cases/greet.toml")
    }

    fn describes(&self, base: &str, landed: &str, more: &str) {
        std::fs::write(
            self.manifest(),
            format!("# kept\ntitle = \"Greet the world\"\nunit = \"issue:7\"\ngoal = \"issue:7\"\nattempt = 1\nbase = \"{base}\"\nlanded = \"{landed}\"\nsplit = \"held-out\"\n{more}"),
        )
        .unwrap();
    }

    fn case(&self, args: &[&str]) -> Output {
        wfactory(self.dir.path())
            .args(["--json", "case"])
            .args(args)
            .current_dir(self.factory())
            .env("WF_STATE_DIR", self.factory().join(".wf"))
            .env("TMPDIR", self.dir.path().join("tmp"))
            .env("RAN", self.ran())
            .output()
            .unwrap()
    }

    fn ran(&self) -> PathBuf {
        self.dir.path().join("ran")
    }

    fn seals(&self, options: &[&str], command: &[&str]) -> Value {
        let before = std::fs::read_to_string(self.manifest()).unwrap();
        let ran = self.case(&[&["seal", "greet"], options, &["--"], command].concat());
        assert!(ran.status.success(), "{ran:?}");
        let after = std::fs::read_to_string(self.manifest()).unwrap();
        assert!(after.starts_with(&before), "{after}");
        serde_json::from_slice(&ran.stdout).unwrap()
    }

    fn refused(&self, command: &[&str]) -> String {
        let before = std::fs::read(self.manifest()).unwrap();
        let ran = self.case(&[&["seal", "greet", "--"], command].concat());
        assert_eq!(ran.status.code(), Some(NO_VERDICT), "{ran:?}");
        assert_eq!(std::fs::read(self.manifest()).unwrap(), before);
        let entries = std::fs::read_dir(self.factory().join("cases")).unwrap();
        assert_eq!(entries.count(), 1);
        let said = String::from_utf8(ran.stderr).unwrap();
        assert!(
            said.contains("cannot seal Greet the world (greet)"),
            "{said}"
        );
        said
    }

    fn sealed_check(&self) -> toml::Table {
        let text = std::fs::read_to_string(self.manifest()).unwrap();
        let mut manifest: toml::Table = toml::from_str(&text).unwrap();
        match manifest.remove("sealed_check").unwrap() {
            toml::Value::Table(sealed) => sealed,
            other => panic!("{other}"),
        }
    }

    fn checks(&self, candidate: &str) -> Value {
        let repo = self.factory();
        let ran = self.case(&[
            "check",
            "greet",
            "--use",
            "evaluation",
            "--repo",
            repo.to_str().unwrap(),
            "--candidate",
            candidate,
        ]);
        let answer: Value = serde_json::from_slice(&ran.stdout).unwrap();
        answer["verdict"].clone()
    }
}

#[test]
fn a_landed_test_beside_its_fix_is_sealed_alone_and_tells_the_work_from_the_base() {
    let fixture = Fixture::new(
        &[("tests/old.sh", PASSES_ANYWHERE)],
        &[(FIX, RIGHT), (LANDED_TEST, TESTS_THE_FIX)],
    );
    let answer = fixture.seals(&["--time-limit", "5m"], RUNS);
    assert_eq!(answer["files"], json!([LANDED_TEST]));
    assert_eq!(answer["names"], json!([LANDED_TEST, "tests/old.sh"]));
    assert_eq!(answer["failed_at_base"], json!([LANDED_TEST]));
    assert_eq!(answer["base_failed_with"], "exit 1");

    let sealed = fixture.sealed_check();
    assert_eq!(sealed["files"], toml::Value::from(vec![LANDED_TEST]));
    assert_eq!(sealed["command"], toml::Value::from(RUNS.to_vec()));
    assert_eq!(sealed["time_limit"].as_str(), Some("5m"));
    assert_eq!(
        sealed["results"]["names"],
        toml::Value::from(vec![LANDED_TEST, "tests/old.sh"])
    );
    assert_eq!(fixture.checks(&fixture.landed), "pass");
    assert_eq!(fixture.checks(&fixture.base), "fail");
    assert!(fixture.refused(RUNS).contains("has a sealed check already"));
}

#[test]
fn a_changed_test_file_is_sealed_but_a_removed_one_is_not() {
    let fixture = Fixture::new(
        &[
            (LANDED_TEST, PASSES_ANYWHERE),
            ("tests/gone.sh", "exit 0\n"),
        ],
        &[],
    );
    std::fs::remove_file(fixture.factory().join("tests/gone.sh")).unwrap();
    let landed = commit(
        &fixture.factory(),
        &[(FIX, RIGHT), (LANDED_TEST, TESTS_THE_FIX)],
    );
    fixture.describes(&fixture.base, &landed, "");
    assert_eq!(fixture.seals(&[], RUNS)["files"], json!([LANDED_TEST]));
}

fn merge(repo: &Path, branch: &str) -> String {
    git(repo, &["merge", "-q", "--no-ff", "-m", "land", branch]);
    git(repo, &["rev-parse", "HEAD"])
}

#[test]
fn a_merge_is_sealed_by_its_own_tests_and_never_by_those_that_landed_meanwhile() {
    const BOTH: &str = "tests/both.sh";
    const MEANWHILE: &str = "tests/meanwhile.sh";
    const TESTS_THE_OTHER: &str = "test -f src/other.txt\n";
    let fixture = Fixture::new(&[(BOTH, "exit 0\n\n\n\nexit 0\n")], &[]);
    let repo = fixture.factory();
    git(&repo, &["checkout", "-q", "-b", "work", &fixture.base]);
    commit(
        &repo,
        &[
            (FIX, RIGHT),
            (LANDED_TEST, TESTS_THE_FIX),
            (BOTH, "exit 0\n\n\n\nexit 0 # work\n"),
        ],
    );
    git(&repo, &["checkout", "-q", "main"]);
    commit(
        &repo,
        &[
            ("src/other.txt", "other\n"),
            (MEANWHILE, TESTS_THE_OTHER),
            (BOTH, "exit 0 # other\n\n\n\nexit 0\n"),
        ],
    );
    let landed = merge(&repo, "work");
    fixture.describes(&fixture.base, &landed, "");
    let answer = fixture.seals(&[], RUNS);
    assert_eq!(
        [&answer["files"], &answer["left_out"]],
        [&json!([LANDED_TEST]), &json!([BOTH])]
    );
    assert_eq!(answer["names"], json!([BOTH, LANDED_TEST]));
    assert_eq!(answer["never_reported_at_base"], json!([MEANWHILE]));
    git(&repo, &["checkout", "-q", "-b", "candidate", &fixture.base]);
    let candidate = commit(&repo, &[(FIX, RIGHT)]);
    git(&repo, &["checkout", "-q", "main"]);
    assert_eq!(fixture.checks(&candidate), "pass");

    fixture.describes(
        &fixture.base,
        &landed,
        &format!("test_paths = [\"{BOTH}\"]\n"),
    );
    let said = fixture.refused(RUNS);
    assert!(
        said.contains(&format!("did ({BOTH}), so none holds its tests alone")),
        "{said}"
    );

    fixture.describes(&fixture.base, &landed, "");
    let said = fixture.refused(&["false"]);
    assert!(
        said.contains(&format!(
            "since other work changed them after its base too: {BOTH}"
        )),
        "{said}"
    );
}

#[test]
fn landed_tests_that_never_run_at_the_base_are_refused() {
    let fixture = Fixture::new(&[], &[(FIX, RIGHT), (LANDED_TEST, TESTS_THE_FIX)]);
    let does_not_compile = "grep -q world src/greeting.txt || exit 101; sh run-tests.sh";
    let said = fixture.refused(&["sh", "-c", does_not_compile]);
    assert!(
        said.contains(&format!(
            "reports none of the landed results with the landed {LANDED_TEST}"
        )),
        "{said}"
    );

    let fixture = Fixture::new(
        &[("tests/old.sh", PASSES_ANYWHERE)],
        &[(FIX, RIGHT), (LANDED_TEST, TESTS_THE_FIX)],
    );
    let only_the_old_runs = "grep -q world src/greeting.txt || { echo 'test tests/old.sh ... ok'; exit 101; }; sh run-tests.sh";
    let said = fixture.refused(&["sh", "-c", only_the_old_runs]);
    assert!(
        said.contains(&format!("It never reports {LANDED_TEST}")),
        "{said}"
    );
}

#[test]
fn a_landed_revision_that_is_no_merge_and_landed_after_other_work_is_doubted() {
    let fixture = Fixture::new(&[], &[]);
    let landed = commit(
        &fixture.factory(),
        &[(FIX, RIGHT), (LANDED_TEST, TESTS_THE_FIX)],
    );
    fixture.describes(&fixture.base, &landed, "");
    assert_eq!(fixture.seals(&[], RUNS)["may_hold_others"], json!(true));
    fixture.describes(&fixture.landed, &landed, "");
    assert_eq!(fixture.seals(&[], RUNS)["may_hold_others"], json!(false));
}

#[test]
fn landed_tests_that_pass_at_the_base_are_refused_by_name() {
    let holds_the_fix = Fixture::new(&[], &[(FIX, RIGHT), (LANDED_TEST, TESTS_THE_FIX)]);
    holds_the_fix.describes(
        &holds_the_fix.base,
        &holds_the_fix.landed,
        "test_paths = [\"**/tests/**\", \"src/*\"]\n",
    );
    let said = holds_the_fix.refused(RUNS);
    assert!(
        said.contains(&format!("base passes with the landed {FIX}, {LANDED_TEST}")),
        "{said}"
    );

    let passed_before = Fixture::new(&[], &[(FIX, RIGHT), (LANDED_TEST, PASSES_ANYWHERE)]);
    let said = passed_before.refused(RUNS);
    assert!(
        said.contains(&format!("base passes with the landed {LANDED_TEST}")),
        "{said}"
    );

    let fails_for_another_reason = "sh run-tests.sh && grep -q world src/greeting.txt";
    let said = passed_before.refused(&["sh", "-c", fails_for_another_reason]);
    assert!(said.contains("passes there too"), "{said}");
}

#[test]
fn a_landed_revision_that_does_not_descend_from_the_base_is_refused_before_anything_runs() {
    let fixture = Fixture::new(&[], &[(FIX, RIGHT), (LANDED_TEST, TESTS_THE_FIX)]);
    fixture.describes(&fixture.landed, &fixture.base, "");
    assert!(
        fixture
            .refused(RUNS)
            .contains("does not descend from its base")
    );
    fixture.describes(&fixture.base, &"1".repeat(40), "");
    assert!(fixture.refused(RUNS).contains("its landed revision"));
    fixture.describes(
        &fixture.base,
        &fixture.landed,
        "test_paths = [\"checks/**\"]\n",
    );
    assert!(
        fixture
            .refused(RUNS)
            .contains("no file that matches checks/**")
    );
    assert!(!fixture.ran().exists(), "the command ran");
}

#[test]
fn a_landed_revision_that_fails_or_reports_nothing_is_refused() {
    let fixture = Fixture::new(&[], &[(LANDED_TEST, TESTS_THE_FIX)]);
    assert!(fixture.refused(RUNS).contains("landed revision fails"));

    let fixture = Fixture::new(&[], &[(FIX, RIGHT), (LANDED_TEST, TESTS_THE_FIX)]);
    let said = fixture.refused(&["sh", LANDED_TEST]);
    assert!(said.contains("no line of the output matches"), "{said}");
}

#[test]
fn a_case_edited_while_its_check_runs_keeps_the_edit() {
    let fixture = Fixture::new(&[], &[(FIX, RIGHT), (LANDED_TEST, TESTS_THE_FIX)]);
    let edits = format!(
        "echo '# edited' >> '{}'; sh run-tests.sh",
        fixture.manifest().display()
    );
    let ran = fixture.case(&["seal", "greet", "--", "sh", "-c", &edits]);
    let said = String::from_utf8_lossy(&ran.stderr);
    assert_eq!(ran.status.code(), Some(NO_VERDICT), "{ran:?}");
    assert!(said.contains("changed while the check ran"), "{said}");
    let text = std::fs::read_to_string(fixture.manifest()).unwrap();
    assert!(text.ends_with("# edited\n"), "{text}");
    assert!(!text.contains("sealed_check"), "{text}");
}

#[test]
fn a_cargo_test_that_should_panic_is_named_without_that_note() {
    let fixture = Fixture::new(&[], &[(FIX, RIGHT), (LANDED_TEST, TESTS_THE_FIX)]);
    let reports = "if sh tests/greets.sh; then echo 'test greets - should panic ... ok'; else echo 'test greets - should panic ... FAILED'; exit 1; fi";
    let answer = fixture.seals(&[], &["sh", "-c", reports]);
    assert_eq!(answer["names"], json!(["greets"]));
}

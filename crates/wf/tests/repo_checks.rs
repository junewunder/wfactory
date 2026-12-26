#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};
use test_services::command_in_world;

fn listed(repo: &Path, world: &Path, args: &[&str]) -> Vec<u8> {
    let output = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), world)
        .arg("repo-checks")
        .args(args)
        .current_dir(repo)
        .env_remove("WF_STATE_DIR")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    output.stdout
}

#[test]
fn plain_wf_lists_a_repositorys_checks_as_text_and_json_and_leaves_nothing_behind() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(repo.join("web")).unwrap();
    let made = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .unwrap();
    assert!(made.success());
    let write = |name: &str, text: &str| std::fs::write(repo.join(name), text).unwrap();
    write(
        "web/package.json",
        r#"{"scripts": {"lint": "eslint .", "check:deploy": "npm run lint && git push"}}"#,
    );
    write(
        "Makefile",
        "verify:\n\tcd web && npm run lint\nother:\n\t./x\n",
    );
    write("justfile", "what is this\n");
    std::fs::create_dir_all(repo.join(".github/workflows")).unwrap();
    write(
        ".github/workflows/ci.yml",
        "\
name: CI
on:
  pull_request:
    paths: [web/**]
jobs:
  lint:
    name: Lint it
    if: github.actor != 'x'
    runs-on: some-runner
    strategy:
      matrix:
        node: [18, 20]
    steps:
      - uses: actions/checkout@v4
      - run: |
          echo hi
          npm run lint
        working-directory: web
        env:
          TOKEN: ${{ secrets.NPM }}
  shared:
    uses: example/shared/.github/workflows/x.yml@v1
",
    );

    let json: Value = serde_json::from_slice(&listed(&repo, temp.path(), &["--json"])).unwrap();
    let lint = json!([{"command": "npm run lint", "directory": "web"}]);
    assert_eq!(
        json["checks"],
        json!([
            {"command": "npm run lint", "directory": "web", "file": "web/package.json", "calls": [], "kind": "lint", "from": {"by": "name", "words": ["lint"]}},
            {"command": "make verify", "directory": ".", "file": "Makefile", "calls": lint, "kind": "lint", "from": {"by": "calls", "words": ["npm run lint"]}},
            {"command": "make other", "directory": ".", "file": "Makefile", "calls": [], "kind": "cannot_tell", "from": null},
        ])
    );
    assert_eq!(
        json["not_checks"],
        json!([{"command": "npm run check:deploy", "directory": "web", "file": "web/package.json", "calls": lint, "does": "publishes", "from": {"by": "tools", "words": ["git push"]}}])
    );
    assert_eq!(
        json["ci"][0]["steps"][1],
        json!({
            "name": null, "command": "echo hi\nnpm run lint", "directory": "web", "calls": lint, "if": null, "runs_here": "no",
            "because": [{"why": "cannot_tell_the_system", "runners": ["some-runner"]}, {"why": "reads_a_secret", "names": ["NPM"]}],
        })
    );
    assert_eq!(json["ci"][0]["if"], json!(["github.actor != 'x'"]));
    assert_eq!(json["not_read"][0]["file"], "justfile");

    let text = String::from_utf8(listed(&repo, temp.path(), &["web"])).unwrap();
    let (_, table) = text.split_once('\n').unwrap();
    assert_eq!(
        table,
        "\
COMMAND       DIRECTORY  KIND         FROM                 FILE              CALLS
npm run lint  web        lint         name: lint           web/package.json  -
make verify   .          lint         calls: npm run lint  Makefile          npm run lint in web
make other    .          cannot tell  -                    Makefile          -

Not checks:
COMMAND               DIRECTORY  DOES       FROM             FILE              CALLS
npm run check:deploy  web        publishes  tools: git push  web/package.json  npm run lint

CI job Lint it (${{ matrix.node }}):
workflow: CI
file: .github/workflows/ci.yml
on: pull_request; paths: web/**
if: github.actor != 'x'
runs on: some-runner
matrix: {\"node\":[18,20]}
COMMAND                   DIRECTORY  RUNS HERE                                      IF  CALLS
uses actions/checkout@v4  -          no: uses an action; runs on some-runner        -   -
echo hi ⏎ npm run lint    web        no: runs on some-runner; reads the secret NPM  -   npm run lint

CI job shared:
workflow: CI
file: .github/workflows/ci.yml
on: pull_request; paths: web/**
not followed: example/shared/.github/workflows/x.yml@v1, because it is in another repository

Not read:
justfile: line 1: neither a recipe, a setting nor an assignment
"
    );
    assert!(!repo.join(".wf").exists());
}

#[test]
fn a_project_kept_inside_is_named_with_the_reason_and_include_reads_it() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(repo.join("theirs/.github")).unwrap();
    let made = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .unwrap();
    assert!(made.success());
    for name in ["LICENSE", "README.md", ".github/x.yml"] {
        std::fs::write(repo.join("theirs").join(name), "").unwrap();
    }
    std::fs::write(repo.join("theirs/Makefile"), "test:\n\tgo test\n").unwrap();

    let text = String::from_utf8(listed(&repo, temp.path(), &[])).unwrap();
    assert!(text.starts_with("No check is written down in "), "{text}");
    let (_, left) = text.split_once("\n\n").unwrap();
    assert_eq!(
        left,
        "\
Left out as not the repository's own (--include FOLDER reads one):
FOLDER  FILES  WHY
theirs  4      a project of its own, with LICENSE, README.md and .github
"
    );
    let answer = listed(&repo, temp.path(), &["--json"]);
    let json: Value = serde_json::from_slice(&answer).unwrap();
    assert_eq!(
        json["left_out"],
        json!([{"folder": "theirs", "why": "a_project_of_its_own", "licence": "LICENSE", "readme": "README.md", "ci": ".github", "files": 4, "of": 4}])
    );
    let args = ["--include", "theirs", "--json"];
    let json: Value = serde_json::from_slice(&listed(&repo, temp.path(), &args)).unwrap();
    assert_eq!(json["checks"][0]["file"], "theirs/Makefile");
    assert_eq!(json["left_out"], json!([]));
}

#[test]
fn what_the_guides_recommend_and_discourage_is_listed_with_its_sentence() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(repo.join(".github/workflows")).unwrap();
    let made = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .unwrap();
    assert!(made.success());
    let write = |name: &str, text: &str| std::fs::write(repo.join(name), text).unwrap();
    write(
        "AGENTS.md",
        "Before you push, run `x check`. Do not run every test (`x test -r`) unless asked.\n",
    );
    write("package.json", r#"{"scripts": {"all": "x test -r"}}"#);
    write(
        ".github/workflows/ci.yml",
        "on: pull_request\njobs:\n  all:\n    runs-on: ubuntu-latest\n    steps:\n      - run: x test -r\n",
    );
    let said = json!([{
        "file": "AGENTS.md", "line": 1, "command": "x test -r",
        "sentence": "Do not run every test (`x test -r`) unless asked.", "advice": "discouraged",
    }]);
    let json: Value = serde_json::from_slice(&listed(&repo, temp.path(), &["--json"])).unwrap();
    assert_eq!(json["checks"].as_array().unwrap().len(), 2);
    assert_eq!(json["checks"][0]["command"], "npm run all");
    assert_eq!(json["checks"][0]["advice"], "discouraged");
    assert_eq!(json["checks"][0]["guides"], said);
    assert_eq!(json["ci"][0]["steps"][0]["guides"], said);

    let text = String::from_utf8(listed(&repo, temp.path(), &[])).unwrap();
    for part in [
        "package.json, AGENTS.md",
        "\n\nGuides call these recommended:\nx check\n  AGENTS.md:1: Before you push, run `x check`.\n\n",
        "Guides call these discouraged:\nnpm run all\n  AGENTS.md:1: Do not run every test (`x test -r`) unless asked.\n\n",
        "\ndiscouraged: x test -r (AGENTS.md:1: Do not run every test (`x test -r`) unless asked.)",
    ] {
        assert!(text.contains(part), "{part}\n{text}");
    }
}

#[test]
fn a_command_from_convention_says_so_and_a_project_that_gives_none_says_what_is_missing() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(repo.join("tools/api")).unwrap();
    let made = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .unwrap();
    assert!(made.success());
    std::fs::write(repo.join("tools/api/go.mod"), "module x\n").unwrap();
    std::fs::write(repo.join("CMakeLists.txt"), "").unwrap();

    let json: Value = serde_json::from_slice(&listed(&repo, temp.path(), &["--json"])).unwrap();
    assert_eq!(
        json["checks"][1],
        json!({"command": "go test ./...", "directory": "tools/api", "file": "tools/api/go.mod", "calls": [], "kind": "tests", "from": {"by": "convention", "words": ["go.mod"]}})
    );
    assert_eq!(json["no_command"][0]["file"], "CMakeLists.txt");

    let text = String::from_utf8(listed(&repo, temp.path(), &[])).unwrap();
    let (_, table) = text.split_once('\n').unwrap();
    assert_eq!(
        table,
        "\
COMMAND        DIRECTORY  KIND   FROM                                                FILE              CALLS
go vet ./...   tools/api  lint   convention: go.mod, written in no script or recipe  tools/api/go.mod  -
go test ./...  tools/api  tests  convention: go.mod, written in no script or recipe  tools/api/go.mod  -

No command known:
CMakeLists.txt: its tests need a build folder and nothing says which: what is missing is a CMakePresets.json beside it with a test preset that is neither hidden nor disabled on this system
"
    );
}

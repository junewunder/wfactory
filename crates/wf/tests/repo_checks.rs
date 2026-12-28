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
        .env("HOME", world)
        .env("CLAUDE_CONFIG_DIR", world.join("config"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(!String::from_utf8_lossy(&output.stderr).contains("private-"));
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

No session transcripts found. There is no evidence of which commands ran.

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
No session transcripts found. There is no evidence of which commands ran.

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

No session transcripts found. There is no evidence of which commands ran.

No command known:
CMakeLists.txt: its tests need a build folder and nothing says which: what is missing is a CMakePresets.json beside it with a test preset that is neither hidden nor disabled on this system
"
    );
}

fn with_scripts(world: &Path) -> std::path::PathBuf {
    let repo = world.join("repo");
    std::fs::create_dir_all(repo.join("web")).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(repo.join("web/package.json"),
        r#"{"packageManager":"pnpm@9", "scripts":{"lint":"eslint .","build":"tsc","test":"vitest","publish":"npm publish"}}"#,
    ).unwrap();
    repo
}

fn projects(world: &Path, repo: &Path) -> std::path::PathBuf {
    world
        .join("config/projects")
        .join(lane::project_dir_name(&repo.canonicalize().unwrap()))
}

fn session(folder: &Path, name: &str, calls: &[(u8, &str)]) {
    std::fs::create_dir_all(folder).unwrap();
    let lines: Vec<_> = calls.iter().map(|(day, command)| json!({
        "type":"assistant", "timestamp":format!("2026-01-{day:02}T10:00:00Z"),
        "message":{"content":[
            {"type":"text","text":"private-reply"},
            {"type":"tool_use","name":"Bash","input":{"command":command,"description":"private-description"}}
        ]}
    }).to_string()).collect();
    std::fs::write(folder.join(format!("{name}.jsonl")), lines.join("\n")).unwrap();
}

#[test]
fn rank_by_sessions_not_calls_and_take_the_latest_run_even_within_one_session() {
    let world = tempfile::tempdir().unwrap();
    let repo = with_scripts(world.path());
    let folder = projects(world.path(), &repo);
    for day in 1..=3 {
        session(
            &folder,
            &format!("private-{day}"),
            &[(day, "cd web && timeout 60 pnpm lint")],
        );
    }
    session(
        &folder.join("private-1/subagents"),
        "agent",
        &[(8, "cd web && TOKEN=private-token pnpm run 'lint'")],
    );
    let mut repeated = vec![(4, "cd web && pnpm build"); 40];
    repeated.push((7, "cd web && pnpm test --watch && pnpm run publish"));
    session(&folder, "loop", &repeated);
    let json: Value =
        serde_json::from_slice(&listed(&repo, world.path(), &["web", "--json"])).unwrap();
    assert_eq!(json["sessions"], 4);
    let checks = &json["checks"];
    assert_eq!(checks[0]["command"], "pnpm run lint");
    assert_eq!(checks[0]["sessions"], 3);
    assert_eq!(checks[0]["last_run"], "2026-01-08T10:00:00Z");
    assert_eq!(checks[1]["command"], "pnpm run build");
    assert_eq!(checks[1]["sessions"], 1);
    assert_eq!(checks[2]["command"], "pnpm run test");
    assert_eq!(checks[2]["sessions"], 0);
    assert_eq!(checks[2]["last_run"], Value::Null);
    assert_eq!(json["not_checks"][0]["sessions"], 1);
    let text = String::from_utf8(listed(&repo, world.path(), &[])).unwrap();
    let plain = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        plain.contains("pnpm run lint 3 2026-01-08T10:00:00Z"),
        "{text}"
    );
    assert!(plain.contains("pnpm run test 0 never"), "{text}");
    assert!(plain.find("pnpm run lint").unwrap() < plain.find("pnpm run build").unwrap());
    assert!(!text.contains("private-") && !json.to_string().contains("private-"));
}

#[test]
fn only_frequent_undocumented_commands_appear_and_only_in_their_public_form() {
    let world = tempfile::tempdir().unwrap();
    let repo = with_scripts(world.path());
    let folder = projects(world.path(), &repo);
    std::fs::create_dir_all(repo.join(".github/workflows")).unwrap();
    std::fs::write(repo.join(".github/workflows/test.yml"),
        "on: pull_request\njobs:\n  check:\n    runs-on: ubuntu-latest\n    steps:\n      - run: cargo fmt\n"
    ).unwrap();
    for day in 1..=5 {
        let command = format!(
            "TOKEN=private-{day} timeout 30 cargo clippy --private-option=private-secret | tee /tmp/private-log"
        );
        let almost = format!("cargo test private-{day}");
        session(
            &folder,
            &format!("private-{day}"),
            &[
                (day, &command),
                (day, &almost),
                (day, "cd web && pnpm lint && eslint . && pnpm run publish"),
                (day, "cargo fmt"),
            ],
        );
    }
    let bytes = listed(&repo, world.path(), &["--json"]);
    let json: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        json["undocumented"],
        json!([
            {"command":"cargo clippy <flag>=<v>","sessions":5,"last_run":"2026-01-05T10:00:00Z"},
            {"command":"tee <outside>","sessions":5,"last_run":"2026-01-05T10:00:00Z"}
        ])
    );
    let text = String::from_utf8(listed(&repo, world.path(), &[])).unwrap();
    assert!(
        text.contains("Undocumented commands:") && text.contains("cargo clippy <flag>=<v>"),
        "{text}"
    );
    assert!(!text.contains("private-") && !String::from_utf8(bytes).unwrap().contains("private-"));
}

#[test]
fn no_transcripts_is_distinct_from_never_run_and_no_sessions_skips_even_discovery() {
    let world = tempfile::tempdir().unwrap();
    let repo = with_scripts(world.path());
    let text = String::from_utf8(listed(&repo, world.path(), &[])).unwrap();
    assert!(
        text.contains("no evidence") && !text.contains("never"),
        "{text}"
    );
    let json: Value = serde_json::from_slice(&listed(&repo, world.path(), &["--json"])).unwrap();
    assert_eq!(json["sessions"], 0);
    assert!(json["checks"][0].get("sessions").is_none());
    std::fs::write(world.path().join("config"), "this is not a directory").unwrap();
    let text = String::from_utf8(listed(&repo, world.path(), &["--no-sessions"])).unwrap();
    assert!(
        !text.contains("session") && text.contains("pnpm run lint"),
        "{text}"
    );
    let json: Value =
        serde_json::from_slice(&listed(&repo, world.path(), &["--json", "--no-sessions"])).unwrap();
    assert!(json.get("sessions").is_none());
}

#[test]
fn a_change_of_directory_distinguishes_identical_scripts() {
    let world = tempfile::tempdir().unwrap();
    let repo = with_scripts(world.path());
    std::fs::copy(repo.join("web/package.json"), repo.join("package.json")).unwrap();
    session(
        &projects(world.path(), &repo),
        "one",
        &[(1, "cd web && env TOKEN=private-token timeout 20 pnpm lint")],
    );
    let json: Value = serde_json::from_slice(&listed(&repo, world.path(), &["--json"])).unwrap();
    let lint: Vec<_> = json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|check| check["command"] == "pnpm run lint")
        .map(|check| (&check["directory"], &check["sessions"]))
        .collect();
    assert_eq!(json!(lint), json!([["web", 1], [".", 0]]));
}

fn five_sessions(world: &Path, repo: &Path, command: &str) {
    let folder = projects(world, repo);
    for day in 1..=5 {
        session(&folder, &format!("session-{day}"), &[(day, command)]);
    }
}

fn check_named<'a>(json: &'a Value, name: &str) -> &'a Value {
    json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|check| check["command"] == name)
        .unwrap_or_else(|| panic!("expected {name} among the checks in {json}"))
}

#[test]
fn a_guide_that_enters_the_checkout_from_home_counts_the_same_runs_as_the_make_target() {
    let world = tempfile::tempdir().unwrap();
    let repo = with_scripts(world.path());
    std::fs::write(repo.join("Makefile"), "lint:\n\teslint .\n").unwrap();
    let command = "cd ~/repo && make lint";
    std::fs::write(repo.join("AGENTS.md"), format!("```sh\n{command}\n```\n")).unwrap();
    five_sessions(world.path(), &repo, command);
    let json: Value = serde_json::from_slice(&listed(&repo, world.path(), &["--json"])).unwrap();
    for name in ["make lint", command] {
        let check = check_named(&json, name);
        assert_eq!(check["sessions"], 5, "{check}");
        assert_eq!(check["last_run"], "2026-01-05T10:00:00Z");
    }
}

#[test]
fn a_guide_uses_the_worktree_relative_directory_or_its_own_for_an_outside_path() {
    let world = tempfile::tempdir().unwrap();
    let repo = with_scripts(world.path());
    std::fs::copy(repo.join("web/package.json"), repo.join("package.json")).unwrap();
    let web = format!("cd '{}' && pnpm lint", repo.join("web").display());
    let outside = "cd ~/elsewhere && pnpm build";
    std::fs::write(
        repo.join("AGENTS.md"),
        format!("```sh\n{web}\n{outside}\n```\n"),
    )
    .unwrap();
    let folder = projects(world.path(), &repo);
    session(&folder, "top", &[(1, "pnpm build")]);
    session(&folder, "web", &[(2, "cd web && pnpm lint")]);
    let json: Value = serde_json::from_slice(&listed(&repo, world.path(), &["--json"])).unwrap();
    for (name, last) in [
        (web.as_str(), "2026-01-02T10:00:00Z"),
        (outside, "2026-01-01T10:00:00Z"),
    ] {
        let check = check_named(&json, name);
        assert_eq!(check["sessions"], 1, "{check}");
        assert_eq!(check["last_run"], last, "{check}");
    }
}

#[test]
fn undocumented_paths_name_only_repository_files_from_the_top() {
    let world = tempfile::tempdir().unwrap();
    let repo = with_scripts(world.path());
    std::fs::create_dir(repo.join("web/scripts")).unwrap();
    for file in ["check.sh", "gen.py"] {
        std::fs::write(repo.join("web/scripts").join(file), "").unwrap();
    }
    std::fs::write(repo.join(".gitignore"), "private-*\n").unwrap();
    std::fs::write(repo.join("web/private-ignored"), "").unwrap();
    five_sessions(
        world.path(),
        &repo,
        "cd web && ./scripts/check.sh && python3 scripts/gen.py; F=private-token; cat $F; cat private-ignored scripts/gen.py",
    );
    let json: Value = serde_json::from_slice(&listed(&repo, world.path(), &["--json"])).unwrap();
    let text = String::from_utf8(listed(&repo, world.path(), &[])).unwrap();
    for command in [
        "web/scripts/check.sh",
        "python3 web/scripts/gen.py",
        "cat <outside>",
        "cat <outside> web/scripts/gen.py",
    ] {
        assert!(
            json["undocumented"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["command"] == command && row["sessions"] == 5),
            "{json}"
        );
        assert!(text.contains(command), "{text}");
    }
    assert!(!text.contains("private-") && !json.to_string().contains("private-"));
}

#[test]
fn an_undocumented_script_reaches_five_sessions_even_when_some_folders_are_unknown() {
    let world = tempfile::tempdir().unwrap();
    let repo = with_scripts(world.path());
    std::fs::create_dir(repo.join("scripts")).unwrap();
    std::fs::write(repo.join("scripts/check.sh"), "").unwrap();
    let folder = projects(world.path(), &repo);
    let known = "./scripts/check.sh";
    let unknown = r#"cd "$DIR" && ./scripts/check.sh"#;
    session(&folder, "one", &[(1, unknown)]);
    session(&folder, "two", &[(2, known)]);
    session(&folder, "three", &[(3, known), (6, unknown)]);
    session(&folder, "four", &[(4, known)]);
    session(&folder, "five", &[(5, unknown)]);
    let json: Value = serde_json::from_slice(&listed(&repo, world.path(), &["--json"])).unwrap();
    assert_eq!(
        json["undocumented"],
        json!([{"command":"scripts/check.sh","sessions":5,"last_run":"2026-01-06T10:00:00Z"}])
    );
}

#[test]
fn a_missing_file_and_an_unknown_folder_count_with_the_one_known_file() {
    let world = tempfile::tempdir().unwrap();
    let repo = with_scripts(world.path());
    std::fs::create_dir(repo.join("scripts")).unwrap();
    std::fs::write(repo.join("scripts/gen.py"), "").unwrap();
    let folder = projects(world.path(), &repo);
    for day in 1..=4 {
        session(
            &folder,
            &format!("top-{day}"),
            &[(day, "python3 scripts/gen.py")],
        );
    }
    session(
        &folder,
        "missing",
        &[(5, "cd web && python3 scripts/gen.py")],
    );
    session(
        &folder,
        "unknown",
        &[(6, "source .venv/bin/activate && python3 scripts/gen.py")],
    );
    let json: Value = serde_json::from_slice(&listed(&repo, world.path(), &["--json"])).unwrap();
    assert_eq!(
        json["undocumented"],
        json!([{"command":"python3 scripts/gen.py","sessions":6,"last_run":"2026-01-06T10:00:00Z"}])
    );
}

#[test]
fn a_script_without_dot_slash_keeps_its_name_when_one_folder_has_no_script() {
    let world = tempfile::tempdir().unwrap();
    let repo = with_scripts(world.path());
    std::fs::create_dir(repo.join("scripts")).unwrap();
    std::fs::write(repo.join("scripts/check.sh"), "").unwrap();
    let folder = projects(world.path(), &repo);
    for day in 1..=4 {
        session(&folder, &format!("top-{day}"), &[(day, "scripts/check.sh")]);
    }
    session(&folder, "missing", &[(5, "cd web && scripts/check.sh")]);
    let read =
        || serde_json::from_slice::<Value>(&listed(&repo, world.path(), &["--json"])).unwrap();
    assert_eq!(
        read()["undocumented"],
        json!([{"command":"scripts/check.sh","sessions":5,"last_run":"2026-01-05T10:00:00Z"}])
    );
    session(
        &folder,
        "unknown",
        &[(6, r#"cd "$DIR" && scripts/check.sh"#)],
    );
    assert_eq!(
        read()["undocumented"],
        json!([{"command":"scripts/check.sh","sessions":6,"last_run":"2026-01-06T10:00:00Z"}])
    );
}

#[test]
fn frequent_commands_that_look_alike_after_masking_share_one_public_row() {
    let world = tempfile::tempdir().unwrap();
    let repo = with_scripts(world.path());
    let folder = projects(world.path(), &repo);
    for day in 1..=6 {
        let mut calls = Vec::new();
        if day <= 5 {
            calls.push((day, "cat /elsewhere/private-one"));
        }
        if day >= 2 {
            calls.push((day, "cat /elsewhere/private-two"));
        }
        session(&folder, &format!("day-{day}"), &calls);
    }
    let json: Value = serde_json::from_slice(&listed(&repo, world.path(), &["--json"])).unwrap();
    assert_eq!(
        json["undocumented"],
        json!([{"command":"cat <outside>","sessions":6,"last_run":"2026-01-06T10:00:00Z"}])
    );
}

#[test]
fn interpreter_runs_match_by_script_path_and_keep_private_arguments_distinct() {
    let world = tempfile::tempdir().unwrap();
    let repo = with_scripts(world.path());
    std::fs::write(repo.join("web/gen.py"), "").unwrap();
    let folder = projects(world.path(), &repo);
    for day in 1..=5 {
        let path = if day <= 3 {
            "web/gen.py"
        } else {
            "./web/gen.py"
        };
        let different = format!("python3 {path} private-{day}");
        session(
            &folder,
            &format!("day-{day}"),
            &[(day, &different), (day, &format!("python3 {path}"))],
        );
    }
    let json: Value = serde_json::from_slice(&listed(&repo, world.path(), &["--json"])).unwrap();
    assert_eq!(
        json["undocumented"],
        json!([{"command":"python3 web/gen.py","sessions":5,"last_run":"2026-01-05T10:00:00Z"}])
    );
}

#[test]
fn a_frequent_command_with_no_frequent_file_counts_distinct_sessions_without_naming_a_file() {
    let world = tempfile::tempdir().unwrap();
    let repo = with_scripts(world.path());
    for file in ["check.sh", "web/check.sh"] {
        std::fs::write(repo.join(file), "").unwrap();
    }
    let folder = projects(world.path(), &repo);
    let top = "./check.sh";
    let web = "cd web && ./check.sh";
    let unknown = r#"cd "$DIR" && ./check.sh"#;
    session(&folder, "one", &[(1, web), (7, top)]);
    session(&folder, "two", &[(2, top)]);
    session(&folder, "three", &[(3, web), (6, unknown)]);
    session(&folder, "four", &[(4, unknown)]);
    let read =
        || serde_json::from_slice::<Value>(&listed(&repo, world.path(), &["--json"])).unwrap();
    assert!(read().get("undocumented").is_none());
    session(&folder, "five", &[(5, top)]);
    assert_eq!(
        read()["undocumented"],
        json!([{"command":"<outside>","sessions":5,"last_run":"2026-01-07T10:00:00Z"}])
    );
    session(&folder, "six", &[(8, web)]);
    session(&folder, "seven", &[(9, web)]);
    session(&folder, "eight", &[(10, web)]);
    assert_eq!(
        read()["undocumented"],
        json!([{"command":"web/check.sh","sessions":5,"last_run":"2026-01-10T10:00:00Z"}])
    );
}

#[test]
fn identical_relative_commands_that_name_different_files_count_separately() {
    let world = tempfile::tempdir().unwrap();
    let repo = with_scripts(world.path());
    for file in ["check.sh", "web/check.sh"] {
        std::fs::write(repo.join(file), "").unwrap();
    }
    let folder = projects(world.path(), &repo);
    five_sessions(world.path(), &repo, "./check.sh");
    for day in 6..=10 {
        session(
            &folder,
            &format!("web-{day}"),
            &[(day, "cd ~/repo/web && ./check.sh")],
        );
    }
    let json: Value = serde_json::from_slice(&listed(&repo, world.path(), &["--json"])).unwrap();
    assert_eq!(
        json["undocumented"],
        json!([
            {"command":"check.sh","sessions":5,"last_run":"2026-01-05T10:00:00Z"},
            {"command":"web/check.sh","sessions":5,"last_run":"2026-01-10T10:00:00Z"}
        ])
    );
}

#[test]
fn a_symlink_into_the_checkout_places_both_listed_and_undocumented_commands() {
    let world = tempfile::tempdir().unwrap();
    let repo = with_scripts(world.path());
    std::fs::copy(repo.join("web/package.json"), repo.join("package.json")).unwrap();
    std::fs::write(repo.join("web/check.sh"), "").unwrap();
    let link = world.path().join("link");
    std::os::unix::fs::symlink(&repo, &link).unwrap();
    let command = format!("cd '{}/web' && pnpm lint && ./check.sh", link.display());
    five_sessions(world.path(), &repo, &command);
    let json: Value = serde_json::from_slice(&listed(&repo, world.path(), &["--json"])).unwrap();
    assert_eq!(json["checks"][0]["command"], "pnpm run lint");
    assert_eq!(json["checks"][0]["directory"], "web");
    assert_eq!(json["checks"][0]["sessions"], 5);
    assert_eq!(json["undocumented"][0]["command"], "web/check.sh");
    assert_eq!(json["undocumented"][0]["sessions"], 5);
}

#[test]
fn a_known_folder_outside_every_worktree_counts_for_neither_list() {
    let world = tempfile::tempdir().unwrap();
    let repo = with_scripts(world.path());
    std::os::unix::fs::symlink(world.path(), repo.join("away")).unwrap();
    five_sessions(
        world.path(),
        &repo,
        "(cd away && pnpm lint && cargo fmt); cd /elsewhere/other && pnpm lint && cargo fmt",
    );
    let json: Value = serde_json::from_slice(&listed(&repo, world.path(), &["--json"])).unwrap();
    assert!(json.get("undocumented").is_none(), "{json}");
    let text = String::from_utf8(listed(&repo, world.path(), &[])).unwrap();
    let plain = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(plain.contains("pnpm run lint 0 never"), "{text}");
}

#[test]
fn a_guide_line_counts_only_sessions_that_ran_every_part() {
    let world = tempfile::tempdir().unwrap();
    let repo = with_scripts(world.path());
    std::fs::write(
        repo.join("AGENTS.md"),
        "```sh\ncargo fmt && cargo test\n```\n",
    )
    .unwrap();
    let folder = projects(world.path(), &repo);
    session(&folder, "fmt", &[(8, "cargo fmt")]);
    session(&folder, "test", &[(9, "cargo test")]);
    let entry = || {
        let json: Value =
            serde_json::from_slice(&listed(&repo, world.path(), &["--json"])).unwrap();
        check_named(&json, "cargo fmt && cargo test").clone()
    };
    assert_eq!(entry()["sessions"], 0);
    session(&folder, "both", &[(2, "cargo fmt"), (3, "cargo test")]);
    let check = entry();
    assert_eq!(check["sessions"], 1);
    assert_eq!(check["last_run"], "2026-01-03T10:00:00Z");
}

fn add_worktrees(repo: &Path, trees: &[&str]) {
    let git = |args: &[&str]| {
        let result = Command::new("git")
            .args([
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@localhost",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    };
    git(&["add", "."]);
    git(&["commit", "-qm", "first"]);
    for tree in trees {
        git(&["worktree", "add", "-q", "--detach", tree]);
    }
}

#[test]
fn equivalent_script_paths_across_worktrees_count_once_per_session_and_per_file() {
    let world = tempfile::tempdir().unwrap();
    let repo = with_scripts(world.path());
    for dir in ["scripts", "web/scripts"] {
        std::fs::create_dir(repo.join(dir)).unwrap();
        std::fs::write(repo.join(dir).join("check.sh"), "").unwrap();
    }
    add_worktrees(&repo, &["../sibling"]);
    let folder = projects(world.path(), &repo);
    session(
        &folder,
        "one",
        &[(1, "./scripts/check.sh"), (8, "scripts/check.sh")],
    );
    session(&folder, "two", &[(2, "scripts/check.sh")]);
    session(&folder, "three", &[(3, "cd web && ../scripts/check.sh")]);
    for (name, tree) in [("four", &repo), ("five", &world.path().join("sibling"))] {
        let path = tree.join("scripts/check.sh").canonicalize().unwrap();
        session(
            &projects(world.path(), tree),
            name,
            &[(4, path.to_str().unwrap())],
        );
    }
    session(&folder, "web-one", &[(1, "web/scripts/check.sh")]);
    for day in 2..=5 {
        session(
            &folder,
            &format!("web-{day}"),
            &[(day, "cd web && scripts/check.sh")],
        );
    }
    let json: Value = serde_json::from_slice(&listed(&repo, world.path(), &["--json"])).unwrap();
    assert_eq!(
        json["undocumented"],
        json!([
            {"command":"scripts/check.sh","sessions":5,"last_run":"2026-01-08T10:00:00Z"},
            {"command":"web/scripts/check.sh","sessions":5,"last_run":"2026-01-05T10:00:00Z"}
        ])
    );
}

#[test]
fn a_session_can_enter_a_sibling_or_nested_worktree_without_transcripts_of_its_own() {
    let world = tempfile::tempdir().unwrap();
    let repo = with_scripts(world.path());
    std::fs::copy(repo.join("web/package.json"), repo.join("package.json")).unwrap();
    add_worktrees(&repo, &["../sibling", "nested"]);
    for (name, tree) in [("one", "../sibling"), ("two", "nested")] {
        let web = repo.join(tree).join("web").canonicalize().unwrap();
        session(
            &projects(world.path(), &repo),
            name,
            &[(1, &format!("cd '{}' && pnpm lint", web.display()))],
        );
    }
    let json: Value = serde_json::from_slice(&listed(&repo, world.path(), &["--json"])).unwrap();
    assert_eq!(json["checks"][0]["command"], "pnpm run lint");
    assert_eq!(json["checks"][0]["directory"], "web");
    assert_eq!(json["checks"][0]["sessions"], 2);
}

#[test]
fn an_unplaced_run_is_possible_in_each_matching_directory() {
    let world = tempfile::tempdir().unwrap();
    let repo = with_scripts(world.path());
    std::fs::write(
        repo.join("package.json"),
        r#"{"packageManager":"pnpm@9","scripts":{"lint":"eslint ."}}"#,
    )
    .unwrap();
    session(
        &projects(world.path(), &repo),
        "unknown",
        &[(1, "cd \"$DIR\" && pnpm lint && pnpm build")],
    );
    std::fs::create_dir(repo.join("other")).unwrap();
    session(
        &projects(world.path(), &repo),
        "unmatched",
        &[(2, "cd other && pnpm lint && pnpm lint")],
    );
    let json: Value = serde_json::from_slice(&listed(&repo, world.path(), &["--json"])).unwrap();
    let checks = json["checks"].as_array().unwrap();
    assert_eq!(checks[0]["command"], "pnpm run build");
    assert_eq!(checks[0]["sessions"], 1);
    let lint: Vec<_> = checks
        .iter()
        .filter(|check| check["command"] == "pnpm run lint")
        .collect();
    assert_eq!(lint.len(), 2);
    for check in lint {
        assert_eq!(check["sessions"], 0);
        assert_eq!(check["unplaced_sessions"], 2);
    }
    let text = String::from_utf8(listed(&repo, world.path(), &[])).unwrap();
    for line in text
        .lines()
        .filter(|line| line.starts_with("pnpm run lint"))
    {
        assert!(
            line.contains("possible") && !line.contains("never"),
            "{text}"
        );
    }
}

#[test]
fn a_make_target_and_a_guide_command_can_be_documented_without_being_listed() {
    let world = tempfile::tempdir().unwrap();
    let repo = with_scripts(world.path());
    std::fs::write(repo.join("Makefile"), "dist/app.js:\n\tnode build.js\n").unwrap();
    std::fs::write(
        repo.join("AGENTS.md"),
        "Run `git fetch origin`.\n\n```sh\nmkdir -p build\n```\n",
    )
    .unwrap();
    five_sessions(
        world.path(),
        &repo,
        "make dist/app.js && node build.js && git fetch origin && mkdir -p build",
    );
    let json: Value = serde_json::from_slice(&listed(&repo, world.path(), &["--json"])).unwrap();
    assert!(json.get("undocumented").is_none(), "{json}");
    assert_eq!(json["checks"].as_array().unwrap().len(), 3);
    assert_eq!(json["not_checks"].as_array().unwrap().len(), 1);
}

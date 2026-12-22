#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

const NEW: [&str; 8] = [
    "experiment",
    "new",
    "--name",
    "Made-up reminder",
    "--question",
    "Does a made-up reminder help?",
    "--goal",
    "#12",
];

struct Checkout {
    _dir: tempfile::TempDir,
    main: PathBuf,
    second: PathBuf,
    state_dir: PathBuf,
}

fn git(at: &Path, args: &[&str]) {
    let ran = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(at)
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
}

impl Checkout {
    fn new() -> Checkout {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main");
        let second = dir.path().join("second");
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "-b", "main"]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "seed"]);
        git(&main, &["worktree", "add", "-q", second.to_str().unwrap()]);
        Checkout {
            state_dir: main.join(".wf"),
            _dir: dir,
            main,
            second,
        }
    }

    fn runs(&self, at: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_wfactory"))
            .args(args)
            .current_dir(at)
            .env("WF_STATE_DIR", &self.state_dir)
            .env_remove("WFACTORY_CODEX_MODEL")
            .env_remove("WFACTORY_CODEX_SHARE")
            .env_remove("WFACTORY_CODEX_REVIEWS")
            .env_remove("WFACTORY_RED_BASE")
            .output()
            .unwrap()
    }

    fn says(&self, at: &Path, args: &[&str]) -> String {
        let output = self.runs(at, args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn json(&self, at: &Path, args: &[&str]) -> Value {
        serde_json::from_str(&self.says(at, &[&["--json"], args].concat())).unwrap()
    }

    fn refuses(&self, args: &[&str]) -> String {
        let output = self.runs(&self.main, args);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stderr).unwrap()
    }
}

#[test]
fn new_numbers_experiments_and_show_and_list_name_each_with_its_status_and_goal() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    let first = checkout.says(at, &NEW);
    assert!(first.contains("Made-up reminder (E-001)"), "{first}");
    let mut second = NEW;
    second[3] = "Made-up nudge";
    second[7] = "made/up#13";
    assert_eq!(checkout.json(at, &second)["title"], "Made-up nudge (E-002)");
    for id in ["E-001", "E-002"] {
        assert!(at.join(format!("experiments/{id}.toml")).is_file(), "{id}");
    }
    assert_eq!(
        checkout.says(at, &["experiment", "list"]),
        "Made-up reminder (E-001)  open  goal #12\nMade-up nudge (E-002)  open  goal made/up#13\n"
    );
    assert_eq!(
        checkout.says(at, &["experiment", "show", "E-001"]),
        "Made-up reminder (E-001)  open  goal #12\nquestion: Does a made-up reminder help?\n"
    );
    let listed = checkout.json(at, &["experiment", "list"]);
    let shown = checkout.json(at, &["experiment", "show", "E-002"]);
    assert_eq!(listed[1], shown);
    for (key, value) in [
        ("title", "Made-up nudge (E-002)"),
        ("id", "E-002"),
        ("status", "open"),
        ("goal", "made/up#13"),
    ] {
        assert_eq!(shown[key], value, "{key}");
    }
}

#[test]
fn show_prints_each_finding_on_a_line_and_the_keys_of_a_table_after_its_name() {
    let checkout = Checkout::new();
    let at = &checkout.main;
    checkout.says(at, &NEW);
    let path = at.join("experiments/E-001.toml");
    let mut text = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\"open\"", "\"closed\"");
    text.push_str(
        "outcome = \"refuted\"\nlearned = [\"it did not help\", \"it was read\"]\nuncertain = \"whether two help\"\nnext = \"try two\"\n[arms]\nbaseline = \"plain\"\nchanged = \"reminded\"\nrepeats = 3\n",
    );
    std::fs::write(path, text).unwrap();
    let shown = checkout.says(at, &["experiment", "show", "E-001"]);
    for line in [
        "learned: it did not help",
        "learned: it was read",
        "arms changed: reminded",
        "arms repeats: 3",
    ] {
        assert!(shown.lines().any(|found| found == line), "{line}: {shown}");
    }
}

#[test]
fn an_experiment_lives_in_the_work_tree_it_was_started_in_and_not_beside_the_shared_state() {
    let checkout = Checkout::new();
    let nested = checkout.second.join("nested");
    std::fs::create_dir(&nested).unwrap();
    checkout.says(&nested, &NEW);
    assert!(checkout.second.join("experiments/E-001.toml").is_file());
    assert!(!checkout.main.join("experiments").exists());
    let list = ["experiment", "list"];
    assert_eq!(checkout.json(&checkout.main, &list), Value::Array(vec![]));
    let there = checkout.json(&checkout.second, &list);
    assert_eq!(there[0]["title"], "Made-up reminder (E-001)");
}

#[test]
fn a_missing_flag_a_bad_goal_and_an_unknown_id_are_refused_naming_the_fix() {
    let checkout = Checkout::new();
    for flag in ["--name", "--question", "--goal"] {
        let at = NEW.iter().position(|arg| *arg == flag).unwrap();
        let without = [&NEW[..at], &NEW[at + 2..]].concat();
        let refused = checkout.refuses(&without);
        assert!(refused.contains(&format!("{flag} <")), "{refused}");
    }
    let mut vague = NEW;
    vague[7] = "ship faster";
    let refused = checkout.refuses(&vague);
    assert!(refused.contains("owner/repo#12"), "{refused}");
    let refused = checkout.refuses(&["experiment", "show", "E-009"]);
    assert!(refused.contains("experiment list shows"), "{refused}");
    assert!(!checkout.main.join("experiments").exists());
}

#[test]
fn a_record_with_an_unknown_key_is_refused_by_show_and_list_naming_the_file_and_the_key() {
    let checkout = Checkout::new();
    checkout.says(&checkout.main, &NEW);
    let path = checkout.main.join("experiments/E-001.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{text}stop_rul = \"soon\"\n")).unwrap();
    for args in [
        &["experiment", "list"][..],
        &["experiment", "show", "E-001"],
    ] {
        let refused = checkout.refuses(args);
        for part in ["E-001.toml", "`stop_rul`", "`stop_rule`", "respelling"] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
    }
}

#[test]
fn every_command_refuses_a_checkout_with_a_problem_in_any_record() {
    let checkout = Checkout::new();
    checkout.says(&checkout.main, &NEW);
    let first = checkout.main.join("experiments/E-001.toml");
    let text = std::fs::read_to_string(first).unwrap();
    let third = checkout.main.join("experiments/E-003.toml");
    std::fs::write(
        third,
        text.replace("E-001", "E-003").replace("reminder", "nudge"),
    )
    .unwrap();
    let mut other = NEW;
    other[3] = "Made-up sign";
    for args in [
        &["experiment", "list"][..],
        &["experiment", "show", "E-001"],
        &other,
    ] {
        let refused = checkout.refuses(args);
        assert!(refused.contains("E-002.toml is missing"), "{refused}");
    }
    assert!(!checkout.main.join("experiments/E-004.toml").exists());
}

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

const RIGHT: [(&str, &str); 2] = [
    (
        "slugify",
        "import re\n\n\ndef slugify(text):\n    return \"-\".join(re.findall(r\"[a-z0-9]+\", text.lower()))\n",
    ),
    (
        "clamp",
        "def clamp(value, low, high):\n    return max(low, min(high, value))\n",
    ),
];

const WRONG: [(&str, &str); 2] = [
    ("slugify", "def slugify(text):\n    return text\n"),
    ("clamp", "def clamp(value, low, high):\n    return value\n"),
];

struct Toy {
    _dir: tempfile::TempDir,
    root: PathBuf,
    origin: PathBuf,
    repo: PathBuf,
}

impl Toy {
    fn new(first_try: &[(&str, &str)]) -> Toy {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let seeded = toy::seed(&root.join("world"), &["slugify", "clamp"]).unwrap();
        for (round, implementations) in [("first", first_try), ("right", &RIGHT[..])] {
            let at = root.join("impls").join(round);
            std::fs::create_dir_all(&at).unwrap();
            for (name, code) in implementations {
                std::fs::write(at.join(format!("{name}.py")), code).unwrap();
            }
        }
        let worker = root.join("worker.sh");
        std::fs::write(
            &worker,
            format!(
                r#"#!/bin/bash
set -eu
name=$(grep -o 'Implement the function `[a-z_]*`' "$WF_PROMPT_FILE" | head -1 | cut -d'`' -f2)
round=first
if grep -q 'did not pass' "$WF_PROMPT_FILE"; then round=right; fi
cp "{impls}/$round/$name.py" "src/toy/$name.py"
eval "$WF_SUBMIT --outcome done --report 'wrote $name from $round'"
"#,
                impls = root.join("impls").display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o755)).unwrap();
        Toy {
            _dir: dir,
            root,
            origin: seeded.origin,
            repo: seeded.repo,
        }
    }

    fn toy(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_toy"));
        command
            .args(args)
            .current_dir(&self.repo)
            .env_remove("WF_STATE_DIR")
            .env("TOY_WORKER", self.root.join("worker.sh"));
        command
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut with_json = vec!["--json"];
        with_json.extend_from_slice(args);
        let output = self.toy(&with_json).output().unwrap();
        assert!(output.status.success(), "toy {args:?}: {output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn lane(&self) -> Output {
        let output = Command::new("timeout")
            .args(["--kill-after=10", "240", env!("CARGO_BIN_EXE_toy")])
            .args(["lane", "--name", "t", "--until-empty"])
            .current_dir(&self.repo)
            .env_remove("WF_STATE_DIR")
            .env("TOY_WORKER", self.root.join("worker.sh"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "the lane failed or ran past four minutes: {output:?}"
        );
        output
    }

    fn logged(&self, name: &str) -> Vec<Value> {
        self.json(&["log", "--name", name, "--limit", "500"])
            .as_array()
            .unwrap()
            .clone()
    }

    fn tasks(&self) -> Vec<Value> {
        self.json(&["tracker", "list"]).as_array().unwrap().clone()
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn units_left(toy: &Toy) -> Vec<String> {
    toy.json(&["job", "list"])
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|job| {
            let unit = format!("{}.service", job["name"].as_str().unwrap());
            let listed = Command::new("systemctl")
                .args(["--user", "list-units", "--all", "--no-legend", &unit])
                .output()
                .unwrap();
            let listed = String::from_utf8(listed.stdout).unwrap();
            (!listed.trim().is_empty()).then_some(unit)
        })
        .collect()
}

#[test]
fn a_lane_lands_both_seeded_functions_on_the_remote() {
    let toy = Toy::new(&RIGHT);
    let lane = toy.lane();
    let printed = String::from_utf8(lane.stdout).unwrap();
    assert_eq!(printed.lines().count(), 2, "{printed}");
    assert!(printed.contains("task 1 at attempt 1: landed"), "{printed}");
    let tasks = toy.tasks();
    for task in &tasks {
        assert_eq!(task["state"], "done", "{task}");
        assert_eq!(task["attempt"], 1, "{task}");
    }
    let fresh = toy.root.join("fresh");
    git(
        &toy.root,
        &["clone", "-q", toy.origin.to_str().unwrap(), "fresh"],
    );
    for (name, code) in RIGHT {
        assert_eq!(
            std::fs::read_to_string(fresh.join("src/toy").join(format!("{name}.py"))).unwrap(),
            code
        );
    }
    let suite = Command::new("python3")
        .args(["-m", "unittest", "discover", "-s", "tests"])
        .current_dir(&fresh)
        .output()
        .unwrap();
    assert!(suite.status.success(), "{suite:?}");
    let ran = String::from_utf8_lossy(&suite.stderr).into_owned();
    assert!(ran.contains("Ran 5 tests"), "{ran}");
    assert!(!ran.contains("skipped"), "{ran}");
    for event in ["run.ended", "session.ended", "check.ended", "land.ended"] {
        let tasks: Vec<i64> = toy
            .logged(event)
            .iter()
            .map(|logged| logged["fields"]["task"].as_i64().unwrap())
            .collect();
        assert!(
            tasks.contains(&1) && tasks.contains(&2),
            "{event}: {tasks:?}"
        );
    }
    assert!(units_left(&toy).is_empty(), "{:?}", units_left(&toy));
    let work = toy.repo.join(".wf").join("work");
    let left: Vec<_> = std::fs::read_dir(&work)
        .map(|entries| entries.map(|entry| entry.unwrap().path()).collect())
        .unwrap_or_default();
    assert!(left.is_empty(), "{left:?}");
    assert_eq!(
        git(&toy.repo, &["branch", "--list", "wf/*"]),
        "",
        "landed branches are deleted"
    );
}

#[test]
fn a_wrong_first_try_gets_the_findings_and_lands_on_the_second_session() {
    let toy = Toy::new(&WRONG);
    toy.json(&["tracker", "drop", "2"]);
    toy.lane();
    let task = &toy.tasks()[0];
    assert_eq!(
        (&task["state"], &task["attempt"]),
        (&"done".into(), &1.into())
    );
    let sessions = toy.logged("session.ended");
    assert_eq!(sessions.len(), 2, "{sessions:?}");
    let checks: Vec<String> = toy
        .logged("check.ended")
        .iter()
        .map(|logged| logged["fields"]["verdict"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(checks, ["fail", "pass", "pass"]);
    let second = toy.repo.join(".wf").join("prompts").join("t1.a1.s3.txt");
    let prompt = std::fs::read_to_string(&second).unwrap();
    assert!(
        prompt.contains("The last try did not pass: the check tests failed"),
        "{prompt}"
    );
    assert!(units_left(&toy).is_empty());
}

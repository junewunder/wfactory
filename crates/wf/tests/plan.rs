#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use test_services::command_in_world;

struct Queue {
    dir: tempfile::TempDir,
}

impl Queue {
    fn new() -> Queue {
        Queue {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn plan(&self, text: &str) -> PathBuf {
        let path = self.dir.path().join("plan.jsonl");
        std::fs::write(&path, text).unwrap();
        path
    }

    fn wf(&self, args: &[&str]) -> Output {
        command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), self.dir.path())
            .args(args)
            .current_dir(self.dir.path())
            .env("GIT_CEILING_DIRECTORIES", self.dir.path().parent().unwrap())
            .env("WF_STATE_DIR", self.dir.path().join("state"))
            .output()
            .unwrap()
    }

    fn says(&self, args: &[&str]) -> String {
        let output = self.wf(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let args: Vec<&str> = std::iter::once("--json")
            .chain(args.iter().copied())
            .collect();
        serde_json::from_str(&self.says(&args)).unwrap()
    }

    fn refuses(&self, args: &[&str]) -> String {
        let output = self.wf(args);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stderr).unwrap()
    }

    fn listed(&self) -> usize {
        if !self.dir.path().join("state/state.db").exists() {
            return 0;
        }
        self.json(&["tracker", "list"]).as_array().unwrap().len()
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

const PLAN: &str = r#"{"name":"docs","title":"Write the docs","key":"k/docs","needs":["api"]}

{"name":"api","title":"Write the API","key":"k/api","kind":"review","body":"in full","payload":{"n":1},"labels":["big"],"priority":2}
"#;

#[test]
fn a_plan_file_is_added_whole_and_the_answer_maps_each_name_to_its_id() {
    let queue = Queue::new();
    let file = queue.plan(PLAN);
    let file = file.to_str().unwrap();
    let previewed = queue.says(&["tracker", "add", "--file", file, "--dry-run"]);
    assert_eq!(
        previewed,
        "would add 2 units, in the order they could be worked:\n\
         api: \"Write the API\", kind review, key k/api, labels big, priority 2\n\
         docs: \"Write the docs\", kind unit, key k/docs, needs api\n"
    );
    assert_eq!(queue.listed(), 0);

    let added = queue.json(&["tracker", "add", "--file", file]);
    assert_eq!(added["added"], 2);
    assert_eq!(added["ids"], json!({"api": 1, "docs": 2}));
    assert_eq!(added["units"][1]["line"], 1);
    assert_eq!(
        added["units"][1]["needs"],
        json!([{"name": "api", "on": {"unit": 1}}])
    );
    let shown = queue.json(&["tracker", "show", "1"]);
    let unit = &shown["unit"];
    assert_eq!(
        (&unit["body"], &unit["payload"], &unit["kind"]),
        (&json!("in full"), &json!({"n": 1}), &json!("review"))
    );
    let shown = queue.json(&["tracker", "show", "2"]);
    assert_eq!(shown["needs"][0]["on"]["id"], 1);

    let again = queue.says(&["tracker", "add", "--file", file]);
    assert_eq!(
        again,
        "added nothing. 2 entries stand for the units still open under their keys:\n\
         api: unit 1 \"Write the API\", kind review, key k/api, labels big, priority 2, already open, not added\n\
         docs: unit 2 \"Write the docs\", kind unit, key k/docs, already open, not added\n"
    );
    let again = queue.json(&["tracker", "add", "--file", file]);
    assert_eq!((&again["added"], &again["ids"]), (&json!(0), &added["ids"]));
    assert_eq!(queue.listed(), 2);
}

#[test]
fn a_line_that_cannot_be_read_refuses_the_file_and_names_the_line() {
    let queue = Queue::new();
    let good = r#"{"title":"good"}"#;
    for (bad, says) in [
        (r#"{"title":"b","#, "line 3: column"),
        (
            r#"{"title":"b","need":["a"]}"#,
            "line 3: column 19: unknown field `need`, expected one of `name`, `title`",
        ),
        (r#"{"body":"b"}"#, "missing field `title`"),
        (
            r#"{"title":"b","needs":[true]}"#,
            "a need is another entry's name, a unit id",
        ),
        (
            r#"{"title":"b","needs":["after:soon"]}"#,
            "\"soon\" is not a time",
        ),
        (
            r#"{"title":"b","needs":["probe:up:x"]}"#,
            "line 3: plain wf knows no factory's probes",
        ),
        (
            r#"{"title":"b","start":"HEAD"}"#,
            "line 3: start names a commit",
        ),
        (
            r#"{"title":"b","needs":["nobody"]}"#,
            "line 3: it needs \"nobody\", which is no entry's name in this file (no entry has one)",
        ),
    ] {
        let file = queue.plan(&format!("{good}\n\n{bad}\n"));
        let refused = queue.refuses(&["tracker", "add", "--file", file.to_str().unwrap()]);
        assert!(refused.contains("nothing of the plan"), "{refused}");
        assert!(refused.contains("line 3: "), "{refused}");
        assert!(refused.contains(says), "{refused}, not {says}");
        assert_eq!(queue.listed(), 0, "{bad}");
    }
    let empty = queue.plan("\n");
    let refused = queue.refuses(&["tracker", "add", "--file", empty.to_str().unwrap()]);
    assert!(refused.contains("it holds no units"), "{refused}");
}

#[test]
fn a_file_stands_alone_and_a_dry_run_needs_one() {
    let queue = Queue::new();
    let file = queue.plan(PLAN);
    let file = file.to_str().unwrap();
    queue.refuses(&["tracker", "add"]);
    queue.refuses(&["tracker", "add", "a title", "--dry-run"]);
    queue.refuses(&["tracker", "add", "a title", "--file", file]);
    queue.refuses(&["tracker", "add", "--file", file, "--kind", "review"]);
    assert_eq!(queue.listed(), 0);

    queue.says(&["tracker", "add", "an earlier unit"]);
    let refused = queue.refuses(&["tracker", "add", "--like", "1", "--file", file]);
    assert!(refused.contains("cannot be used with"), "{refused}");
    assert_eq!(queue.listed(), 1);
}

#[test]
fn an_entrys_start_is_resolved_and_kept_for_its_own_unit() {
    let queue = Queue::new();
    let repo = queue.dir.path();
    git(repo, &["init", "-q", "-b", "main"]);
    git(repo, &["commit", "-q", "--allow-empty", "-m", "begun"]);
    let commit = git(repo, &["rev-parse", "HEAD"]);
    let file = queue.plan(
        "{\"title\":\"second\",\"start\":\"main\",\"needs\":[\"first\"]}\n{\"name\":\"first\",\"title\":\"first\"}\n",
    );
    let file = file.to_str().unwrap();
    queue.says(&["tracker", "add", "--file", file, "--dry-run"]);
    assert_eq!(git(repo, &["for-each-ref", "refs/wf/start"]), "");
    let added = queue.json(&["tracker", "add", "--file", file]);
    assert_eq!(added["units"][1]["starts_from"], commit.as_str());
    assert_eq!(
        git(
            repo,
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                "refs/wf/start"
            ]
        ),
        format!("refs/wf/start/t2 {commit}")
    );
}

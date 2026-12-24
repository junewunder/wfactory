#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::{Command, Output};

use serde_json::{Value, json};
use test_services::command_in_world;

const COUNT: &str = r#"title = "Made-up line counter"

[old]
name = "count-v1"
path = "tools/count-v1"

[new]
name = "count-v2"
path = "tools/count-v2"

[[route]]
name = "ascii"
authoritative = "new"
evidence = ["E-001"]

[[route]]
name = "crlf"
authoritative = "old"
advance_when = """
a made-up trial
counts both line ends"""

[[route]]
name = "empty-file"
authoritative = "old"
advance_when = "a made-up trial counts an empty file"
"#;

const PLAIN_TEXT: &str = r##"id = "E-001"
name = "Made-up plain text"
status = "closed"
goal = "#12"
question = "Do both count alike?"
outcome = "supported"
learned = ["they do"]
uncertain = "nothing"
next = "nothing"
"##;

struct Checkout {
    dir: tempfile::TempDir,
}

impl Checkout {
    fn with_a_migration() -> Checkout {
        let dir = tempfile::tempdir().unwrap();
        let ran = Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
        let checkout = Checkout { dir };
        checkout.writes("experiments/E-001.toml", PLAIN_TEXT);
        checkout.writes("experiments/migrations/count.toml", COUNT);
        checkout
    }

    fn writes(&self, path: &str, text: &str) {
        let path = self.dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn runs(&self, args: &[&str]) -> Output {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_wfactory"), self.dir.path());
        for setting in [
            "WFACTORY_CODEX_MODEL",
            "WFACTORY_CODEX_SHARE",
            "WFACTORY_CODEX_REVIEWS",
            "WFACTORY_CLAUDE_EFFORT",
            "WFACTORY_CODEX_EFFORT",
            "WFACTORY_RED_BASE",
            "WFACTORY_CHOSEN_TESTS",
            "WFACTORY_SECOND_ARM",
            "WFACTORY_SECOND_ARM_SHARE",
        ] {
            command.env_remove(setting);
        }
        command
            .args(args)
            .current_dir(&self.dir)
            .env("WF_STATE_DIR", self.dir.path().join(".wf"))
            .output()
            .unwrap()
    }

    fn says(&self, args: &[&str]) -> String {
        let output = self.runs(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn refuses(&self, args: &[&str]) -> String {
        let output = self.runs(args);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stderr).unwrap()
    }
}

#[test]
fn show_prints_each_route_on_a_line_with_its_side_and_why_under_the_title() {
    let checkout = Checkout::with_a_migration();
    assert_eq!(
        checkout.says(&["migration", "show", "count"]),
        "Made-up line counter (count)
  ascii  new: count-v2 at tools/count-v2  evidence: Made-up plain text (E-001)
  crlf  old: count-v1 at tools/count-v1  advances when: a made-up trial counts both line ends
  empty-file  old: count-v1 at tools/count-v1  advances when: a made-up trial counts an empty file\n"
    );
    let shown: Value =
        serde_json::from_str(&checkout.says(&["--json", "migration", "show", "count"])).unwrap();
    assert_eq!(
        shown,
        json!({
            "slug": "count",
            "title": "Made-up line counter (count)",
            "old": { "name": "count-v1", "path": "tools/count-v1", "can_be_retired": false },
            "new": { "name": "count-v2", "path": "tools/count-v2" },
            "routes": [
                {
                    "name": "ascii",
                    "authoritative": "new",
                    "evidence": [{ "id": "E-001", "title": "Made-up plain text (E-001)" }],
                },
                {
                    "name": "crlf",
                    "authoritative": "old",
                    "advance_when": "a made-up trial\ncounts both line ends",
                },
                {
                    "name": "empty-file",
                    "authoritative": "old",
                    "advance_when": "a made-up trial counts an empty file",
                },
            ],
        })
    );
}

#[test]
fn show_refuses_an_unknown_migration_and_one_whose_evidence_does_not_stand() {
    let checkout = Checkout::with_a_migration();
    let refused = checkout.refuses(&["migration", "show", "counter"]);
    assert!(
        refused.contains("There are: Made-up line counter (count)"),
        "{refused}"
    );
    let refused = checkout.refuses(&["migration", "show", "../count"]);
    assert!(refused.contains("is no slug"), "{refused}");
    checkout.writes(
        "experiments/E-001.toml",
        &PLAIN_TEXT.replace("supported", "refuted"),
    );
    let refused = checkout.refuses(&["migration", "show", "count"]);
    assert!(
        refused.contains("Made-up plain text (E-001), which is closed as refuted"),
        "{refused}"
    );
}

const CRLF: [&str; 4] = ["migration", "advance", "count", "crlf"];

#[test]
fn a_route_is_advanced_and_returned_by_command_and_both_moves_are_logged() {
    let checkout = Checkout::with_a_migration();
    let refused = checkout.refuses(&[&CRLF[..], &["--evidence", "E-009"]].concat());
    assert!(
        refused.contains("there is no experiment E-009"),
        "{refused}"
    );
    let shown = checkout.says(&[&CRLF[..], &["--evidence", "E-001"]].concat());
    assert!(
        shown.contains("  crlf  new: count-v2 at tools/count-v2  evidence: Made-up plain text (E-001)\n  empty-file  old:"),
        "{shown}"
    );
    checkout.says(&[
        "migration",
        "return",
        "count",
        "crlf",
        "--reason",
        "it lost a line",
    ]);
    assert_eq!(
        checkout.says(&["migration", "show", "count"]),
        "Made-up line counter (count)
  ascii  new: count-v2 at tools/count-v2  evidence: Made-up plain text (E-001)
  crlf  old: count-v1 at tools/count-v1  advances when: a made-up trial counts both line ends
    moved back: it lost a line  evidence until then: Made-up plain text (E-001)
  empty-file  old: count-v1 at tools/count-v1  advances when: a made-up trial counts an empty file\n"
    );
    let shown: Value =
        serde_json::from_str(&checkout.says(&["--json", "migration", "show", "count"])).unwrap();
    assert_eq!(
        shown["routes"][1]["returned"],
        json!([{
            "evidence": [{ "id": "E-001", "title": "Made-up plain text (E-001)" }],
            "reason": "it lost a line",
        }])
    );

    let logged: Value =
        serde_json::from_str(&checkout.says(&["--json", "log", "--name", "transition"])).unwrap();
    let mut moves: Vec<String> = logged
        .as_array()
        .unwrap()
        .iter()
        .map(|event| {
            ["machine", "migration", "route", "from", "event", "to"]
                .map(|field| event["fields"][field].as_str().unwrap())
                .join(" ")
        })
        .collect();
    moves.sort();
    assert_eq!(
        moves,
        [
            "migration_route count crlf new return old",
            "migration_route count crlf old advance new",
        ]
    );
}

#[test]
fn show_says_the_old_implementation_can_be_retired_once_no_route_needs_it() {
    let checkout = Checkout::with_a_migration();
    checkout.says(&[&CRLF[..], &["--evidence", "E-001"]].concat());
    let shown = checkout.says(&["migration", "show", "count"]);
    assert!(!shown.contains("retire"), "{shown}");
    let shown = checkout.says(&[
        "migration",
        "advance",
        "count",
        "empty-file",
        "--evidence",
        "E-001",
    ]);
    let last = "every route is on the new side, so the old implementation, count-v1 at tools/count-v1, can be retired: delete it, then record that with experiment retire --path tools/count-v1\n";
    assert!(shown.ends_with(last), "{shown}");
    assert_eq!(checkout.says(&["migration", "show", "count"]), shown);
    checkout.says(&[
        "experiment",
        "retire",
        "--title",
        "Made-up removal",
        "--path",
        "tools/count-v1",
        "--evidence",
        "E-001",
        "--return-when",
        "it is missed",
    ]);
    let shown = checkout.says(&["migration", "show", "count"]);
    let last = "the old implementation, count-v1 at tools/count-v1, is retired by Made-up removal (R-001)\n";
    assert!(shown.ends_with(last), "{shown}");
}

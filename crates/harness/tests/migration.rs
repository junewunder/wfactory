#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::{Command, Output};

use serde_json::{Value, json};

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
        let mut command = Command::new(env!("CARGO_BIN_EXE_wfactory"));
        for setting in [
            "WFACTORY_CODEX_MODEL",
            "WFACTORY_CODEX_SHARE",
            "WFACTORY_CODEX_REVIEWS",
            "WFACTORY_CLAUDE_EFFORT",
            "WFACTORY_CODEX_EFFORT",
            "WFACTORY_RED_BASE",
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
            "old": { "name": "count-v1", "path": "tools/count-v1" },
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

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use serde_json::{Value, json};
use test_services::command_in_world;

const SCRIPTED_CLAUDE: &str = r##"#!/bin/bash
set -eu
root=$(dirname "$0")
calls() {
  local input
  for input in "$@"; do
    echo "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"name\":${input%%|*},\"input\":${input#*|}}]}}"
  done
}
used() {
  echo "{\"type\":\"result\",\"subtype\":\"success\",\"usage\":{\"input_tokens\":$1,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":$2,\"output_tokens\":$3}}"
}
inputs='"Read"|{"file_path":".wf-gathered/inputs.md"}'
again='"Bash"|{"command":"cat .wf-gathered/inputs.md"}'
look='"Bash"|{"command":"git log --oneline"}'
edit='"Edit"|{"file_path":"src/toy/clamp.py"}'
if grep -q 'Implement the function `slugify`' "$WF_PROMPT_FILE"; then
  calls "$inputs" "$look" "$look" "$edit"
  cp "$root/slugify.py" src/toy/slugify.py
  used 100 1000 10
elif grep -q 'did not pass' "$WF_PROMPT_FILE"; then
  calls "$look" "$edit"
  cp "$root/clamp.py" src/toy/clamp.py
  used 30 300 3
else
  calls "$inputs" "$again" "$again" "$look" "$edit"
  printf 'def clamp(value, low, high):\n    return value\n' > src/toy/clamp.py
  used 200 2000 20
fi
eval "$WF_SUBMIT --outcome done --report 'wrote it'"
"##;

struct Toy {
    _dir: tempfile::TempDir,
    root: PathBuf,
    repo: PathBuf,
}

impl Toy {
    fn new() -> Toy {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let seeded = toy::seed(&root.join("world"), &["slugify", "clamp"]).unwrap();
        os::write_program(root.join("claude"), SCRIPTED_CLAUDE).unwrap();
        for name in ["slugify", "clamp"] {
            let right = toy::function_named(name).unwrap().right[0].code;
            std::fs::write(root.join(format!("{name}.py")), right).unwrap();
        }
        Toy {
            _dir: dir,
            root,
            repo: seeded.repo,
        }
    }

    fn said(&self, args: &[&str]) -> String {
        let path = std::env::join_paths(
            std::iter::once(self.root.clone())
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        let output = command_in_world("timeout", &self.root)
            .args(["--kill-after=10", "240", env!("CARGO_BIN_EXE_toy")])
            .args(args)
            .current_dir(&self.repo)
            .env("PATH", path)
            .env("CLAUDE_CONFIG_DIR", self.root.join("claude-config"))
            .env("WF_USAGE_FILE", self.root.join("usage.json"))
            .env("WF_GITHUB_FILE", self.root.join("github.json"))
            .env(toy::POLL_MS_ENV, "100")
            .env_remove(toy::SCOPES_ENV)
            .env_remove("TOY_WORKER")
            .env_remove("TOY_CODEX_MODEL")
            .env_remove("TOY_FIX_WITH")
            .output()
            .unwrap();
        assert!(output.status.success(), "toy {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.said(&[&["--json"], args].concat())).unwrap()
    }
}

const EVERY_REPORT: [&[&str]; 9] = [
    &["cost", "units"],
    &["cost", "summary"],
    &["cost", "forecast"],
    &["friction", "list"],
    &["friction", "list", "--sessions", "lanes"],
    &["friction", "shared"],
    &["friction", "news"],
    &["friction", "offered"],
    &["friction", "sent-back"],
];

fn figures(sessions: u64, tokens: Option<[u64; 3]>) -> Value {
    let [input, cached, output] = tokens.map_or([None; 3], |known| known.map(Some));
    json!({
        "sessions": sessions, "usage_unknown": 0,
        "input_tokens": input, "cached_input_tokens": cached, "output_tokens": output,
    })
}

#[test]
fn cost_and_friction_give_the_numbers_the_scripted_sessions_imply() {
    let toy = Toy::new();
    for args in EVERY_REPORT {
        assert!(!toy.said(args).trim().is_empty(), "{args:?}");
    }
    toy.said(&["lane", "--name", "t", "--until-empty"]);
    toy.said(&["lander", "--until-empty"]);
    for args in EVERY_REPORT {
        assert!(!toy.said(args).trim().is_empty(), "{args:?}");
    }

    let cost = toy.json(&["cost", "units"]);
    let landed = cost["landed"]["units"].as_array().unwrap();
    let of_units: Vec<_> = landed
        .iter()
        .map(|unit| {
            let steps = ["implementation", "repair", "review", "total"].map(|step| &unit[step]);
            (unit["title"].as_str().unwrap(), steps)
        })
        .collect();
    let (none, slugify) = (figures(0, None), figures(1, Some([100, 1000, 10])));
    let (first, repair) = (
        figures(1, Some([200, 2000, 20])),
        figures(1, Some([30, 300, 3])),
    );
    let clamp = figures(2, Some([230, 2300, 23]));
    assert_eq!(
        of_units,
        [
            ("Write slugify", [&slugify, &none, &none, &slugify]),
            ("Write clamp", [&first, &repair, &none, &clamp]),
        ]
    );
    assert_eq!(
        cost["landed"]["totals"]["total"],
        figures(3, Some([330, 3300, 33]))
    );

    let listed = toy.json(&["friction", "list"]);
    let counted = |field: &str| listed[field].as_u64().unwrap();
    assert_eq!(
        (counted("sessions_examined"), counted("sessions_judged")),
        (3, 3)
    );
    let recurring: Vec<_> = listed["friction"]
        .as_array()
        .unwrap()
        .iter()
        .map(|friction| {
            let count = |field: &str| friction[field].as_u64().unwrap();
            (
                friction["title"].as_str().unwrap(),
                [count("sessions"), count("units"), count("calls")],
            )
        })
        .collect();
    assert_eq!(
        recurring,
        [
            ("git log --oneline", [3, 2, 4]),
            (".wf-gathered/inputs.md", [2, 2, 4]),
            ("assignment-reread", [1, 1, 2]),
            ("cat <path>", [1, 1, 2]),
        ]
    );
}

#[test]
fn friction_says_when_there_are_no_transcripts_of_opened_sessions_to_read() {
    let toy = Toy::new();
    let list = ["friction", "list"];
    let missing = toy.root.join("claude-config/projects");
    let human = toy.said(&list);
    assert!(
        human.contains(&format!(
            "sessions someone opened are not known: Claude Code keeps their transcripts in {}, which does not exist",
            missing.display()
        )),
        "{human}"
    );
    assert_eq!(
        toy.json(&list)["no_transcripts_at"],
        json!(missing.to_str().unwrap())
    );
    let of_lanes = toy.said(&["friction", "list", "--sessions", "lanes"]);
    assert!(!of_lanes.contains("not known"), "{of_lanes}");
    std::fs::create_dir_all(&missing).unwrap();
    let human = toy.said(&list);
    assert!(!human.contains("not known"), "{human}");
    assert_eq!(toy.json(&list).get("no_transcripts_at"), None);
}

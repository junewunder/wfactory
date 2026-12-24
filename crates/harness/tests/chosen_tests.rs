#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::process::Command;

use serde_json::{Value, json};
use support::github::GitHub;
use support::{EDITED, answers, logged, succeeds};

const LEFT_OUT: &str = "failed test: tests/loud.rs: shouts";

struct Factory {
    github: GitHub,
}

impl Factory {
    fn whose_sessions(edit: &str) -> Factory {
        let github = GitHub::with_a_ready_issue();
        let world = &github.world;
        let target = |name: &str| json!({"kind": ["test"], "name": name, "test": true, "src_path": format!("/w/tests/{name}.rs")});
        let metadata = json!({
            "workspace_root": "/w",
            "packages": [{"name": "greets", "targets": [target("quiet"), target("loud")]}],
        });
        std::fs::write(world.at("metadata"), metadata.to_string()).unwrap();
        world.gate_first(&format!(
            r#"if [ "$1" = metadata ]; then exec cat '{metadata}'; fi
echo "cargo $*" >> '{calls}'
case "$*" in
  *check-but-tests | *"--test quiet") exit 0 ;;
esac
if [ -f {EDITED} ] && ! grep -q HELLO {EDITED}; then
  echo '{LEFT_OUT}'
  exit 1
fi
exit 0"#,
            metadata = world.at("metadata").display(),
            calls = world.at("calls").display(),
        ));
        world.workers_edit_by(&format!(
            r#"wf=$(eval "set -- $WF_SUBMIT"; echo "$1")
chooses() {{
  echo '{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"choose_tests","arguments":'"$1"'}}}}' | "$wf" mcp
}}
{edit}"#
        ));
        Factory { github }
    }

    fn runs(&self, args: &[&str]) -> Command {
        let mut command = self.github.runs(args);
        command.env("WFACTORY_CHOSEN_TESTS", "all");
        command
    }

    fn works(&self) {
        succeeds(self.runs(&["lane", "--name", "t", "--once"]));
    }

    fn merge_check(&self) {
        succeeds(self.runs(&["stack-lander", "--once"]));
        succeeds(self.runs(&["schedule", "run", "probes"]));
    }

    fn checks(&self) -> Vec<String> {
        self.github
            .world
            .cargo_calls()
            .into_iter()
            .filter(|call| call.contains("xtask"))
            .collect()
    }

    fn work_prompts(&self) -> Vec<String> {
        let prompts = self.github.world.prompts();
        prompts
            .into_iter()
            .filter(|(role, _)| role == "work")
            .map(|(_, prompt)| prompt)
            .collect()
    }

    fn logged(&self, name: &str) -> Vec<Value> {
        logged(&self.github.world.at("state"), name)
    }
}

#[test]
fn a_change_that_fails_a_test_its_session_left_out_never_lands_and_comes_back_with_its_name() {
    let factory = Factory::whose_sessions(&format!(
        r#"if grep -q 'What the pull request needs' "$WF_PROMPT_FILE"; then
  echo HELLO > {EDITED}
  chooses '{{"targets":["-p greets --test loud"],"why":"it is the one that failed"}}'
else
  echo hello > {EDITED}
  chooses '{{"targets":["-p greets --test quiet"],"why":"the greeting is quiet"}}'
fi"#
    ));
    let github = &factory.github;
    factory.works();
    let quiet = ["xtask check-but-tests", "xtask test -p greets --test quiet"];
    assert_eq!(factory.checks(), quiet);
    let body = github.pull_request_body();
    for shown in [
        "`-p greets --test quiet`",
        "in the worker's words: the greeting is quiet",
        "`cargo xtask check-but-tests && cargo xtask test -p greets --test quiet` passed on",
    ] {
        assert!(body.contains(shown), "{shown} is missing from:\n{body}");
    }
    assert!(!body.contains("`cargo xtask check` passed"), "{body}");

    factory.merge_check();
    assert_eq!(github.greeting_on_main(), None, "a red change landed");
    factory.works();
    let prompts = factory.work_prompts();
    assert!(prompts[1].contains(LEFT_OUT), "{}", prompts[1]);
    let checks = factory.checks();
    assert_eq!(
        checks[checks.len() - 2..],
        ["xtask check-but-tests", "xtask test -p greets --test loud"],
        "a repair is checked with what its own session chose"
    );

    factory.merge_check();
    succeeds(factory.runs(&["lane", "--name", "t", "--until-empty"]));
    assert_eq!(github.greeting_on_main().as_deref(), Some("HELLO\n"));
    let checks = factory.checks();
    assert!(
        checks.iter().all(|check| check != "xtask check"),
        "{checks:?}"
    );
    assert_eq!(
        checks.last().map(String::as_str),
        Some("--locked xtask check"),
        "the merge check still runs everything"
    );
    let way = &factory.logged("handover.way")[0];
    assert_eq!(
        (&way["unit"], &way["checked_by"]),
        (&json!(1), &json!("chosen_tests"))
    );

    let report = answers(factory.runs(&["--json", "handed-over"]));
    let chosen = &report["sides"][1];
    assert_eq!(chosen["checked_by"], "chosen_tests", "{report:#}");
    assert_eq!(chosen["landed"], 1, "{report:#}");
    assert_eq!(chosen["sent_back_on_a_test_left_out"], 1, "{report:#}");
}

#[test]
fn a_session_that_ran_no_test_and_says_nothing_is_asked_again_and_one_that_says_why_goes_on() {
    let factory = Factory::whose_sessions(&format!(
        r#"if [ -f {EDITED} ]; then
  chooses '{{"targets":[],"why":"only the wording of a guide"}}'
else
  echo HELLO > {EDITED}
fi"#
    ));
    factory.works();
    let prompts = factory.work_prompts();
    assert_eq!(prompts.len(), 2, "asked once more, and then not again");
    assert!(prompts[0].contains("call choose_tests"), "{}", prompts[0]);
    assert!(!prompts[0].contains("was not checked"), "{}", prompts[0]);
    assert!(
        prompts[1].contains("no session said which tests it needs"),
        "{}",
        prompts[1]
    );
    assert_eq!(factory.checks(), ["xtask check-but-tests"]);
    let body = factory.github.pull_request_body();
    assert!(body.contains("only the wording of a guide"), "{body}");
    let said: Vec<Value> = factory
        .logged("handover.chosen")
        .iter()
        .map(|event| event["said_which"].clone())
        .collect();
    assert_eq!(
        said.iter().filter(|which| **which == json!(false)).count(),
        1
    );
}

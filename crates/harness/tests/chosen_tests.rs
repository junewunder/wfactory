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
        Factory::whose_tests_and_sessions(r#"*"--test quiet") exit 0 ;;"#, edit)
    }

    fn whose_tests_and_sessions(tests: &str, edit: &str) -> Factory {
        let github = GitHub::with_a_ready_issue();
        let world = &github.world;
        let target = |name: &str| json!({"kind": ["test"], "name": name, "test": true, "src_path": format!("/w/tests/{name}.rs")});
        let metadata = json!({
            "workspace_root": "/w",
            "packages": [{
                "name": "greets",
                "manifest_path": "/w/Cargo.toml",
                "targets": [target("quiet"), target("loud"), target("new")],
            }, {
                "name": "toy",
                "manifest_path": "/w/examples/toy/Cargo.toml",
                "targets": [target("readme")],
            }],
        });
        std::fs::write(world.at("metadata"), metadata.to_string()).unwrap();
        world.gate_first(&format!(
            r#"if [ "$1" = metadata ]; then exec cat '{metadata}'; fi
echo "cargo $*" >> '{calls}'
case "$*" in
  *quick) exit 0 ;;
  {tests}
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

    fn prompts_of(&self, wanted: &str) -> Vec<String> {
        let prompts = self.github.world.prompts();
        prompts
            .into_iter()
            .filter(|(role, _)| role == wanted)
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
    let quiet = ["xtask quick", "xtask test -p greets --test quiet"];
    assert_eq!(factory.checks(), quiet);
    let body = github.pull_request_body();
    for shown in [
        "`-p greets --test quiet`",
        "in the worker's words: the greeting is quiet",
        "`cargo xtask quick && cargo xtask test -p greets --test quiet` passed on",
    ] {
        assert!(body.contains(shown), "{shown} is missing from:\n{body}");
    }
    assert!(!body.contains("`cargo xtask check` passed"), "{body}");

    factory.merge_check();
    assert_eq!(github.greeting_on_main(), None, "a red change landed");
    factory.works();
    let prompts = factory.prompts_of("work");
    assert!(prompts[1].contains(LEFT_OUT), "{}", prompts[1]);
    let checks = factory.checks();
    assert_eq!(
        checks[checks.len() - 2..],
        ["xtask quick", "xtask test -p greets --test loud"],
        "a repair is checked with what its own session chose"
    );
    let reviews = factory.prompts_of("review");
    let [first, of_the_repair] = &reviews[..] else {
        panic!("one review each of the change and its repair: {reviews:?}");
    };
    assert!(
        first.contains("It chose `-p greets --test quiet`"),
        "{first}"
    );
    assert!(
        of_the_repair.contains("It chose `-p greets --test loud`")
            && !of_the_repair.contains("--test quiet"),
        "the repair's reviewer is told what gated the repair: {of_the_repair}"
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
fn a_repair_whose_review_asks_for_a_test_left_out_lands_once_the_next_session_chooses_it() {
    let factory = Factory::whose_sessions(&format!(
        r#"if grep -q 'choose quiet too' "$WF_PROMPT_FILE"; then
  chooses '{{"targets":["-p greets --test loud","-p greets --test quiet"],"why":"it can break both"}}'
elif grep -q 'What the pull request needs' "$WF_PROMPT_FILE"; then
  echo HELLO > {EDITED}
  chooses '{{"targets":["-p greets --test loud"],"why":"it is the one that failed"}}'
else
  echo hello > {EDITED}
  chooses '{{"targets":["-p greets --test quiet"],"why":"the greeting is quiet"}}'
fi"#
    ));
    factory.works();
    factory.merge_check();
    factory.github.world.next_review_finds("choose quiet too");
    factory.works();
    let checks = factory.checks();
    assert_eq!(
        checks[checks.len() - 2..],
        [
            "xtask test -p greets --test loud",
            "xtask test -p greets --test quiet"
        ],
        "{checks:?}"
    );
    let reviews = factory.prompts_of("review");
    let [_, _, again] = &reviews[..] else {
        panic!("the repair is reviewed again with its new choice: {reviews:?}");
    };
    assert!(
        again.contains("It chose `-p greets --test loud`, `-p greets --test quiet`"),
        "{again}"
    );

    factory.merge_check();
    succeeds(factory.runs(&["lane", "--name", "t", "--until-empty"]));
    assert_eq!(
        factory.github.greeting_on_main().as_deref(),
        Some("HELLO\n")
    );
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
    let prompts = factory.prompts_of("work");
    assert_eq!(prompts.len(), 2, "asked once more, and then not again");
    assert!(prompts[0].contains("call choose_tests"), "{}", prompts[0]);
    assert!(!prompts[0].contains("was not checked"), "{}", prompts[0]);
    assert!(
        prompts[1].contains("did not say which tests it needs"),
        "{}",
        prompts[1]
    );
    assert_eq!(factory.checks(), ["xtask quick"]);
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

#[test]
fn a_later_session_that_changes_the_files_and_stays_silent_is_not_checked_with_an_earlier_choice() {
    let factory = Factory::whose_sessions(&format!(
        r#"if grep -q 'did not say which tests it needs' "$WF_PROMPT_FILE"; then
  chooses '{{"targets":["-p greets --test loud"],"why":"the greeting is loud now"}}'
elif [ -f {EDITED} ]; then
  echo HELLO > {EDITED}
else
  echo hello > {EDITED}
  chooses '{{"targets":[],"why":"only the wording of a guide"}}'
fi"#
    ));
    factory
        .github
        .world
        .next_review_finds("the greeting must be loud");
    factory.works();
    let prompts = factory.prompts_of("work");
    assert_eq!(prompts.len(), 3, "the silent session is followed by one");
    assert!(
        prompts[2].contains("did not say which tests it needs"),
        "{}",
        prompts[2]
    );
    assert_eq!(
        factory.checks(),
        [
            "xtask quick",
            "xtask quick",
            "xtask test -p greets --test loud"
        ],
        "nothing is checked for the session that chose nothing"
    );
    let body = factory.github.pull_request_body();
    assert!(body.contains("the greeting is loud now"), "{body}");
    assert!(!body.contains("only the wording of a guide"), "{body}");
}

#[test]
fn a_new_test_file_chosen_beside_a_test_the_base_fails_too_does_not_make_that_failure_the_units() {
    let factory = Factory::whose_tests_and_sessions(
        &format!(
            r#"*"--test new"*)
    if [ ! -f {EDITED} ]; then echo 'error: no test target named `new`'; exit 1; fi
    case "$*" in *"--test quiet"*) ;; *) exit 0 ;; esac
    echo 'failed test: tests/quiet.rs: whispers'; exit 1 ;;
  *"--test quiet") echo 'failed test: tests/quiet.rs: whispers'; exit 1 ;;"#
        ),
        &format!(
            r#"echo HELLO > {EDITED}
chooses '{{"targets":["-p greets --test new","-p greets --test quiet"],"why":"one is new"}}'"#
        ),
    );
    let mut lane = factory.runs(&["lane", "--name", "t", "--once"]);
    lane.env("WFACTORY_RED_BASE", "compare");
    succeeds(lane);
    assert_eq!(
        factory.prompts_of("work").len(),
        1,
        "the base fails that test too, so nothing is sent back"
    );
    assert_eq!(
        factory.checks(),
        [
            "xtask quick",
            "xtask test -p greets --test new",
            "xtask test -p greets --test quiet",
            "xtask test -p greets --test quiet",
        ],
        "only the failed target runs at the base"
    );
    let body = factory.github.pull_request_body();
    assert!(body.contains("one is new"), "{body}");
}

#[test]
fn a_readme_command_without_its_entry_is_sent_back_by_the_readmes_own_test_that_nobody_chose() {
    const ENTRIES: &str = "examples/toy/tests/readme.rs";
    const SAYS: &str = "README.md has a command this test has no entry for: toy greet";
    let factory = Factory::whose_tests_and_sessions(
        &format!(
            r#"*"--test quiet") exit 0 ;;
  *"--test readme")
    if grep -qs 'toy greet' {ENTRIES}; then exit 0; fi
    echo '{SAYS}'; echo 'failed test: {ENTRIES}: every_command'; exit 1 ;;"#
        ),
        &format!(
            r#"echo HELLO > {EDITED}
if grep -q '{SAYS}' "$WF_PROMPT_FILE"; then
  mkdir -p examples/toy/tests
  echo '// toy greet' > {ENTRIES}
else
  echo 'toy greet' >> README.md
fi
chooses '{{"targets":["-p greets --test quiet"],"why":"the greeting is quiet"}}'"#
        ),
    );
    factory.works();
    let prompts = factory.prompts_of("work");
    assert_eq!(prompts.len(), 2, "sent back once: {prompts:?}");
    assert!(prompts[1].contains(SAYS), "{}", prompts[1]);
    let each_round = [
        "xtask quick",
        "xtask test -p greets --test quiet",
        "xtask test -p toy --test readme",
    ];
    assert_eq!(
        factory.checks(),
        [each_round, each_round].concat(),
        "the tests of packages this tree lacks are left out"
    );
    let body = factory.github.pull_request_body();
    assert!(
        body.contains("a file they judge: `-p toy --test readme`."),
        "{body}"
    );
}

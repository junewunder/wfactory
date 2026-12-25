#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output};

use test_services::command_in_world;
use toy::{ASKS_AGAIN_FOR, ASKS_FOR, Answer, Bench, DID_NOT_PASS, Tests, Verdict};

fn tree() -> tempfile::TempDir {
    let tree = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tree.path().join("src/toy")).unwrap();
    tree
}

fn worker(tree: &Path) -> Command {
    let mut command = command_in_world(env!("CARGO_BIN_EXE_toy-worker"), tree);
    command
        .current_dir(tree)
        .env_remove("WF_PROMPT_FILE")
        .env_remove("WF_SUBMIT");
    command
}

fn failed(command: &mut Command) -> String {
    let Output { status, stderr, .. } = command.output().unwrap();
    assert_eq!(status.code(), Some(1));
    String::from_utf8(stderr).unwrap()
}

#[test]
fn the_first_try_at_every_function_fails_its_own_tests_and_each_later_one_passes() {
    for function in toy::every_function() {
        let name = function.name;
        for (prompt, passes) in [
            (format!("{ASKS_FOR} `{name}`"), false),
            (format!("{ASKS_FOR} `{name}`\n\n{DID_NOT_PASS}: why"), true),
            (format!("{ASKS_AGAIN_FOR} `{name}`"), true),
        ] {
            let tree = tree();
            let answer = toy::stand_in(&prompt, tree.path()).unwrap();
            assert!(matches!(answer, Answer::Done { .. }), "{prompt}");
            let code = std::fs::read_to_string(tree.path().join(toy::function_file(name))).unwrap();
            let verdict = Bench::default().judge(function, &code, Tests::Ordinary);
            assert!(
                match verdict {
                    Verdict::Pass => passes,
                    Verdict::Fail { .. } => !passes,
                    Verdict::CouldNotRun { .. } => false,
                },
                "{prompt}: {verdict:?}"
            );
        }
    }
}

#[test]
fn a_prompt_it_has_no_answer_to_is_handed_in_as_cant_and_changes_no_file() {
    for prompt in [
        String::from("You are reviewing this work"),
        format!("{ASKS_FOR} `unheard_of`"),
    ] {
        let tree = tree();
        let answer = toy::stand_in(&prompt, tree.path()).unwrap();
        assert!(matches!(answer, Answer::Cant { .. }), "{prompt}");
        let written = std::fs::read_dir(tree.path().join("src/toy")).unwrap();
        assert_eq!(written.count(), 0, "{prompt}");
    }
}

#[test]
fn started_outside_a_session_it_says_which_variables_it_needs_and_where_they_come_from() {
    let tree = tree();
    for command in [
        &mut worker(tree.path()),
        worker(tree.path()).env("WF_PROMPT_FILE", "prompt"),
        worker(tree.path()).env("WF_SUBMIT", "true"),
    ] {
        let said = failed(command);
        for needed in ["WF_PROMPT_FILE", "WF_SUBMIT", "a lane sets", "TOY_WORKER"] {
            assert!(said.contains(needed), "{needed}: {said}");
        }
    }
}

#[test]
fn it_submits_through_the_shell_command_and_fails_when_that_does() {
    let tree = tree();
    let prompt = tree.path().join("prompt");
    std::fs::write(&prompt, format!("{ASKS_FOR} `clamp`")).unwrap();
    let submitting = |submit: &str| {
        let mut command = worker(tree.path());
        command
            .env("WF_PROMPT_FILE", &prompt)
            .env("WF_SUBMIT", submit);
        command
    };
    let output = submitting("printf '%s\\n' 'two words'").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let given = String::from_utf8(output.stdout).unwrap();
    let given: Vec<&str> = given.lines().collect();
    assert_eq!(given[..4], ["two words", "--outcome", "done", "--report"]);
    assert_eq!(given.len(), 5, "the report is one argument: {given:?}");
    let said = failed(&mut submitting("false"));
    assert!(said.contains("the command in WF_SUBMIT failed"), "{said}");
}

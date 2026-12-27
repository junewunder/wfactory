#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use serde_json::Value;
use test_services::command_in_world;

const SOURCE: &str = include_str!("../src/main.rs");

fn repository() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let made = Command::new("git")
        .args(["init", "-q", "-b", "main"])
        .current_dir(dir.path())
        .status()
        .unwrap();
    assert!(made.success());
    dir
}

fn toy(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> String {
    let output = command_in_world(env!("CARGO_BIN_EXE_toy"), dir)
        .args(args)
        .current_dir(dir)
        .env_remove("WF_STATE_DIR")
        .env_remove(toy::SCOPES_ENV)
        .env_remove("TOY_WORKER")
        .env_remove("TOY_CODEX_MODEL")
        .envs(env.iter().copied())
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn json(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Value {
    serde_json::from_str(&toy(dir, args, env)).unwrap()
}

fn names(said: &Value, group: &str, name: &str) -> BTreeSet<String> {
    said[group]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| one[name].as_str().unwrap().to_owned())
        .collect()
}

fn calls_in_the_source(method: &str) -> usize {
    SOURCE.matches(&format!(".{method}(")).count()
}

#[test]
fn describe_says_everything_the_toy_declares() {
    let dir = repository();
    let scoped = [(toy::SCOPES_ENV, "1")];
    let said = json(dir.path(), &["describe", "--json"], &scoped);
    let human = toy(dir.path(), &["describe"], &scoped);

    let kinds = names(&said, "kinds", "kind");
    let with_lander = said["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|kind| kind["hands_off_to_lander"] == true)
        .count();
    assert_eq!(with_lander, calls_in_the_source("program_with_lander"));
    assert_eq!(
        kinds.len(),
        calls_in_the_source("program") + with_lander,
        "{kinds:?}"
    );
    let help = toy(dir.path(), &["--help"], &scoped);
    let (_, named) = help
        .lines()
        .next()
        .unwrap()
        .split_once("working units of kind ")
        .unwrap();
    assert_eq!(kinds, named.split(", ").map(str::to_owned).collect());

    let functions = names(&said, "functions", "name");
    assert_eq!(calls_in_the_source("every"), 1);
    assert_eq!(
        functions,
        [toy::FILE_UNWRITTEN, "shared-fixes"]
            .map(String::from)
            .into()
    );

    let checks = names(&said, "checks", "check");
    let written: BTreeSet<String> = toy::every_function()
        .map(|function| format!("{} tests if written", function.name))
        .chain([toy::COMPILES_CHECK.to_owned()])
        .collect();
    assert_eq!(checks, written);

    for method in ["operator_check", "operator_job", "job_target", "tool"] {
        assert_eq!(
            calls_in_the_source(method),
            0,
            "the toy now calls {method}: say here that describe lists what it declares"
        );
    }
    assert_eq!(said["jobs"], serde_json::json!([]));
    let tools = said["tools"]["list"].as_array().unwrap();
    assert!(tools.iter().all(|tool| tool["chosen_by"] == "wf"));

    for name in kinds.iter().chain(&functions).chain(&checks) {
        assert!(human.contains(name.as_str()), "{name} not in {human}");
    }
}

#[test]
fn describe_names_the_toys_environment_without_a_value_even_inside_a_command() {
    let dir = repository();
    let tests = "/opt/made-up/landing-tests";
    let env = [(toy::SCOPES_ENV, "1"), ("TOY_LANDING_TESTS", tests)];
    for args in [&["describe"][..], &["describe", "--json"]] {
        let said = toy(dir.path(), args, &env);
        assert!(!said.contains(tests), "{said}");
        assert!(said.contains("$TOY_LANDING_TESTS clamp"), "{said}");
    }
}

#[test]
fn describe_names_the_variable_a_workers_model_came_from() {
    let dir = repository();
    for model in ["made-up-model", "m-7"] {
        let env = [("TOY_CODEX_MODEL", model)];
        let human = toy(dir.path(), &["describe"], &env);
        assert!(!human.contains(model), "{human}");
        assert!(human.contains("model $TOY_CODEX_MODEL"), "{human}");
        let said = json(dir.path(), &["describe", "--json"], &env);
        assert_eq!(said["workers"][1]["model"], "$TOY_CODEX_MODEL");
        assert!(!said.to_string().contains(model), "{said}");
    }
}

#[test]
fn describe_says_that_the_permission_mode_the_toy_never_sets_is_wfs() {
    let dir = repository();
    let said = json(dir.path(), &["describe", "workers", "--json"], &[]);
    let worker = &said["workers"][0];
    assert_eq!(worker["model"], "haiku");
    assert_eq!(worker["chosen_by"], "factory");
    assert_eq!(worker["permission_mode_chosen_by"], "wf");
}

#[test]
fn describe_works_where_there_is_no_state_and_makes_none() {
    let dir = repository();
    let outside = tempfile::tempdir().unwrap();
    let named = dir.path().join("named-state");
    for (at, args) in [
        (dir.path(), &["describe"][..]),
        (dir.path(), &["describe", "checks", "--json"]),
        (
            dir.path(),
            &["--state-dir", named.to_str().unwrap(), "describe"],
        ),
        (outside.path(), &["describe"]),
    ] {
        assert!(!toy(at, args, &[]).is_empty());
    }
    let left = |dir: &Path| -> Vec<_> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect()
    };
    assert_eq!(left(dir.path()), [".git"]);
    assert!(left(outside.path()).is_empty());
}

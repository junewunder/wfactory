use std::process::{Command, Output};

use anyhow::{Context, ensure};
use serde_json::{Value, json};

const WORKFLOW: &str = include_str!("../../.github/workflows/mac-night.yml");
const VERB: &str = "cargo xtask mac-night";

fn check_workflow(source: &str) -> anyhow::Result<()> {
    let workflow: Value = yaml_serde::from_str(source)?;
    let jobs = &workflow["jobs"];
    let job = &jobs["check"];
    ensure!(
        workflow["permissions"] == json!({"contents":"read"}) && job.get("permissions").is_none(),
        "grant only contents read access at workflow level"
    );
    ensure!(
        job["timeout-minutes"]
            .as_u64()
            .is_some_and(|minutes| (1..=360).contains(&minutes)),
        "set a positive timeout-minutes on the job"
    );
    let steps = job["steps"]
        .as_array()
        .context("give the job its three steps")?;
    ensure!(
        steps.len() == 3,
        "only check out, install Rust and run {VERB}"
    );
    for (step, action) in steps
        .iter()
        .zip(["actions/checkout", "dtolnay/rust-toolchain"])
    {
        let pinned = step["uses"].as_str().and_then(|uses| uses.split_once('@'));
        ensure!(
            matches!(pinned, Some((name, id)) if name == action && id.len() == 40 && id.bytes().all(|b| b.is_ascii_hexdigit())),
            "pin {action} to a full commit ID"
        );
        ensure!(
            step.as_object().is_some_and(|o| o.len() == 2) && step.get("with").is_some(),
            "use only uses and with for {action}"
        );
    }
    ensure!(
        steps[0]["with"] == json!({"fetch-depth":0,"persist-credentials":false}),
        "check out this repository with history and leave no credentials"
    );
    ensure!(
        steps[1]["with"]["components"] == "clippy, rustfmt"
            && steps[1]["with"]["toolchain"].is_string(),
        "install Rust with clippy and rustfmt"
    );
    ensure!(
        steps[2]
            == json!({"run":VERB,"env":{"DEFAULT_BRANCH":"${{ github.event.repository.default_branch }}","REQUESTED_REF":"${{ inputs.target }}"}}),
        "run only {VERB} with the default branch and requested ref in the environment"
    );
    let triggers = &workflow["on"];
    ensure!(
        triggers.as_object().is_some_and(|o| o.len() == 2)
            && triggers["schedule"][0]["cron"] == "23 6 * * *"
            && triggers["workflow_dispatch"]["inputs"]["target"]["type"] == "string",
        "run nightly and on request only"
    );
    ensure!(
        jobs.as_object().is_some_and(|o| o.len() == 1)
            && job["if"] == "github.event.repository.fork == false && github.ref_type == 'branch'"
            && job["runs-on"] == "macos-15"
            && job.as_object().is_some_and(|o| o.len() == 4)
            && workflow.as_object().is_some_and(|o| o.len() == 4)
            && !source.to_lowercase().contains("secrets"),
        "keep a single Apple silicon job on repository branches, with no secrets or overrides"
    );
    Ok(())
}

#[test]
fn the_hosted_mac_only_runs_the_one_verb() -> anyhow::Result<()> {
    check_workflow(WORKFLOW)
}

#[test]
fn each_broken_rule_names_its_fix() {
    let mut workflow: Value = yaml_serde::from_str(WORKFLOW).unwrap();
    for (path, value, fix) in [
        ("/permissions/contents", json!("write"), "read access"),
        (
            "/jobs/check/steps/0/uses",
            json!("actions/checkout@v7"),
            "full commit ID",
        ),
        (
            "/jobs/check/steps/2/run",
            json!(format!("{VERB} && echo extra")),
            "run only",
        ),
    ] {
        let mut broken = workflow.clone();
        *broken.pointer_mut(path).unwrap() = value;
        let error = check_workflow(&broken.to_string()).unwrap_err();
        assert!(error.to_string().contains(fix), "{error}");
    }
    workflow["jobs"]["check"]
        .as_object_mut()
        .unwrap()
        .remove("timeout-minutes");
    let error = check_workflow(&workflow.to_string()).unwrap_err();
    assert!(error.to_string().contains("timeout-minutes"), "{error}");
}

const GOOD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const HEAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const GIT: &str = r#"#!/bin/sh
echo "$*" >> "$HERE/git_calls"
case "$*" in
"rev-parse --verify HEAD") echo "$HEAD" ;;
"log --format=%h %s $GOOD..$HEAD --") echo 'bbbbbbb second change
ccccccc first change' ;;
log*) echo 'ddddddd ancient history' ;;
"show-ref --verify --hash refs/remotes/origin/topic") echo "$HEAD" ;;
"for-each-ref --count=1 --format=%(refname) --contains=$HEAD refs/remotes/origin/") echo refs/remotes/origin/topic ;;
for-each-ref*) exit 0 ;;
"switch --detach $HEAD") exit 0 ;;
*) exit 1 ;;
esac
"#;

struct Night {
    dir: tempfile::TempDir,
    command: Command,
}

impl Night {
    fn new() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let here = dir.path();
        os::write_program(here.join("git"), GIT)?;
        os::write_program(
            here.join("curl"),
            r#"#!/bin/sh
echo "$*" > "$HERE/query"
echo "$RUNS"
"#,
        )?;
        os::write_program(
            here.join("cargo"),
            r#"#!/bin/sh
echo "$*" >> "$HERE/cargo_calls"
echo "$DIAGNOSTICS" >&2
exit "$RESULT"
"#,
        )?;
        let mut command = Command::new(env!("CARGO_BIN_EXE_xtask"));
        command
            .arg("mac-night")
            .env_clear()
            .env("PATH", here)
            .env("CARGO", here.join("cargo"))
            .env("HERE", here)
            .env("GITHUB_STEP_SUMMARY", here.join("summary"))
            .env("GITHUB_EVENT_NAME", "schedule")
            .env("GITHUB_REPOSITORY", "example/project")
            .env("DEFAULT_BRANCH", "trunk")
            .env("GOOD", GOOD)
            .env("HEAD", HEAD)
            .env(
                "RUNS",
                json!({"workflow_runs":[{"head_sha":GOOD}]}).to_string(),
            )
            .env(
                "DIAGNOSTICS",
                include_str!("../src/test_run/two_failed.txt"),
            )
            .env("RESULT", "1");
        Ok(Self { dir, command })
    }

    fn run(&mut self) -> std::io::Result<Output> {
        self.command.output()
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(name)).unwrap_or_default()
    }
}

#[test]
fn a_failed_check_starts_the_summary_with_the_failed_tests_and_only_the_new_commits()
-> anyhow::Result<()> {
    let mut night = Night::new()?;
    let ran = night.run()?;
    assert!(!ran.status.success());
    assert_eq!(night.read("cargo_calls"), "xtask check\n");
    let query = night.read("query");
    for required in [
        "repos/example/project/actions/workflows/mac-night.yml/runs",
        "event=schedule",
        "status=success",
        "per_page=1",
        "--data-urlencode branch=trunk",
    ] {
        assert!(query.contains(required), "{query}");
    }
    let report = night.read("summary");
    let (failure, changes) = report.split_once("## Changes").unwrap();
    assert!(
        failure.contains("second/tests/second.rs: second_made_up"),
        "{report}"
    );
    assert!(
        failure.contains("first/tests/first.rs: tests::first_made_up"),
        "{report}"
    );
    assert!(!failure.contains("passes_alone"), "{report}");
    assert!(changes.contains(&format!("{GOOD}..{HEAD}")), "{report}");
    assert!(
        changes.contains("bbbbbbb second change") && changes.contains("ccccccc first change"),
        "{report}"
    );
    assert!(!changes.contains("ancient history"), "{report}");
    Ok(())
}

#[test]
fn no_record_never_means_all_of_history() -> anyhow::Result<()> {
    for (runs, reason) in [
        (json!({"workflow_runs":[]}), "No successful night"),
        (json!({"workflow_runs":[{"head_sha":""}]}), "Could not read"),
        (json!({"message":"unavailable"}), "Could not read"),
    ] {
        let mut night = Night::new()?;
        night.command.env("RUNS", runs.to_string());
        assert!(!night.run()?.status.success());
        let report = night.read("summary");
        assert!(
            report.contains(reason) && report.contains("first_made_up"),
            "{report}"
        );
        assert!(
            !night.read("git_calls").contains("log"),
            "omit git log without a known start"
        );
        assert!(!report.contains("ancient history"), "{report}");
    }
    Ok(())
}

#[test]
fn an_unchanged_night_passes_immediately_but_the_same_manual_request_runs() -> anyhow::Result<()> {
    let mut night = Night::new()?;
    night.command.env("HEAD", GOOD);
    let ran = night.run()?;
    assert!(ran.status.success(), "{ran:?}");
    assert!(night.read("summary").contains("has not moved"));
    assert_eq!(night.read("cargo_calls"), "");
    assert_eq!(night.read("git_calls"), "rev-parse --verify HEAD\n");
    night
        .command
        .env("GITHUB_EVENT_NAME", "workflow_dispatch")
        .env("RESULT", "0");
    assert!(night.run()?.status.success());
    assert_eq!(night.read("cargo_calls"), "xtask check\n");
    assert!(night.read("summary").contains("passed"));
    Ok(())
}

#[test]
fn a_manual_target_must_belong_to_a_branch_here_before_it_can_run() -> anyhow::Result<()> {
    for (target, allowed) in [
        ("topic", true),
        (HEAD, true),
        (GOOD, false),
        ("refs/pull/1/head", false),
        ("topic~1", false),
    ] {
        let mut night = Night::new()?;
        night
            .command
            .env("GITHUB_EVENT_NAME", "workflow_dispatch")
            .env("REQUESTED_REF", target)
            .env("RESULT", "0");
        let ran = night.run()?;
        assert_eq!(ran.status.success(), allowed, "{target}: {ran:?}");
        assert_eq!(
            night
                .read("git_calls")
                .contains(&format!("switch --detach {HEAD}")),
            allowed,
            "{target}"
        );
        assert_eq!(
            night.read("cargo_calls") == "xtask check\n",
            allowed,
            "{target}"
        );
    }
    Ok(())
}

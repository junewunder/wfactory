use std::path::Path;
use std::process::{Command, Output};

use regex::Regex;
use yaml_serde::Value;

const WORKFLOW: &str = include_str!("../../../.github/workflows/release.yml");
const MATRIX: &str = "include: ${{ fromJSON(needs.tag.outputs.builds) }}";
const LISTS: &str = "cargo xtask release-builds \"$GITHUB_REF_NAME\" --on \"origin/$DEFAULT_BRANCH\" >> \"$GITHUB_OUTPUT\"";
const DEFAULT_BRANCH: &str = "${{ github.event.repository.default_branch }}";
const PACKS: &str = "cargo xtask pack --target \"$TARGET\"";
const STARTS: &str = "docker run";
const HANDS_ON: &str = "actions/upload-artifact@";

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn steps(job: &Value) -> Vec<&Value> {
    job.get("steps")
        .and_then(Value::as_sequence)
        .map(|steps| steps.iter().collect())
        .unwrap_or_default()
}

fn runs_always(step: &Value) -> bool {
    step.get("if").is_none()
}

fn permissions_needed(job: &str) -> Value {
    let level = if job == "draft" { "write" } else { "read" };
    yaml_serde::from_str(&format!("contents: {level}")).unwrap()
}

fn faults_of_a_job(name: &str, job: &Value) -> Vec<String> {
    let by_commit = Regex::new("^[^@]+@[0-9a-f]{40}$").unwrap();
    let mut faults = Vec::new();
    if job.get("permissions") != Some(&permissions_needed(name)) {
        faults.push(format!(
            "job {name} must have the permissions it needs and no other: {:?}",
            permissions_needed(name)
        ));
    }
    if job.get("if").is_some() {
        faults.push(format!(
            "job {name} has an if, which can start it after a failed job: leave it out"
        ));
    }
    for part in std::iter::once(job).chain(steps(job)) {
        if part.get("continue-on-error").is_some() {
            faults.push(format!(
                "job {name} goes on after an error, so a draft could lack a target: take continue-on-error out"
            ));
        }
        let uses = text(part, "uses");
        if part.get("uses").is_some() && !by_commit.is_match(uses) {
            faults.push(format!(
                "job {name} uses {uses}, and a tag or branch can move: name the action by its whole commit"
            ));
        }
    }
    faults
}

fn checks_the_tag_and_lists_the_builds(step: &Value) -> bool {
    let only_these_keys = step.as_mapping().is_some_and(|step| {
        step.keys()
            .all(|key| matches!(key.as_str(), Some("name" | "id" | "env" | "run")))
    });
    let only_the_default_branch: Value =
        yaml_serde::from_str(&format!("DEFAULT_BRANCH: {DEFAULT_BRANCH}")).unwrap();
    only_these_keys
        && text(step, "run").trim() == LISTS
        && step.get("env") == Some(&only_the_default_branch)
}

fn faults_of_the_tag(jobs: &Value) -> Vec<String> {
    let checked = steps(&jobs["tag"])
        .into_iter()
        .find(|step| text(step, "id") == "tag")
        .is_some_and(checks_the_tag_and_lists_the_builds);
    if checked {
        return Vec::new();
    }
    vec![format!(
        "a release may lack a target, or be of another version or of a commit outside the default branch: give job tag a step with id tag that has only a name, the env DEFAULT_BRANCH: {DEFAULT_BRANCH} and run: {LISTS}"
    )]
}

fn faults_of_the_build(jobs: &Value) -> Vec<String> {
    let mut faults = Vec::new();
    let build = &jobs["build"];
    let from_the_list: Value = yaml_serde::from_str(MATRIX).unwrap();
    let is_from_the_list = build["strategy"]["matrix"] == from_the_list
        && text(&jobs["tag"]["outputs"], "builds") == "${{ steps.tag.outputs.builds }}"
        && text(build, "needs") == "tag"
        && text(build, "runs-on") == "${{ matrix.runner }}"
        && text(&build["env"], "TARGET") == "${{ matrix.target }}";
    if !is_from_the_list {
        faults.push(String::from(
            "a target may lack a build: take the matrix, the runner and TARGET of job build from what cargo xtask release-builds lists in job tag",
        ));
    }
    let steps = steps(build);
    let place = |key: &str, words: &str| {
        steps
            .iter()
            .position(|step| runs_always(step) && text(step, key).contains(words))
    };
    let on_an_older_system = steps.iter().position(|step| {
        runs_always(step)
            && text(step, "run").contains(STARTS)
            && step
                .get("env")
                .is_some_and(|env| text(env, "OLDER_SYSTEM").starts_with("debian:10-slim@sha256:"))
    });
    let in_order = [
        place("run", PACKS),
        on_an_older_system,
        place("uses", HANDS_ON),
    ];
    if in_order.contains(&None) || !in_order.is_sorted() {
        faults.push(format!(
            "each target must be packed with {PACKS}, then started with {STARTS} on the older system OLDER_SYSTEM pins, then handed on with {HANDS_ON}, in this order and with no if: found them at {in_order:?}"
        ));
    }
    faults
}

fn faults(workflow: &str) -> Vec<String> {
    let workflow: Value = yaml_serde::from_str(workflow).unwrap();
    let mut faults = Vec::new();
    if workflow.get("permissions") != Some(&yaml_serde::from_str("{}").unwrap()) {
        faults.push(String::from(
            "the workflow must give no permission to every job at once: write permissions: {}",
        ));
    }
    let jobs = &workflow["jobs"];
    for (name, job) in jobs.as_mapping().unwrap() {
        faults.extend(faults_of_a_job(name.as_str().unwrap(), job));
    }
    faults.extend(faults_of_the_tag(jobs));
    faults.extend(faults_of_the_build(jobs));
    if text(&jobs["draft"], "needs") != "build" {
        faults.push(String::from(
            "job draft must need job build, so that no draft appears when a target failed",
        ));
    }
    faults
}

#[test]
fn the_release_workflow_builds_every_target_pins_each_action_and_asks_for_no_more_than_it_needs() {
    let faults = faults(WORKFLOW);
    assert!(
        faults.is_empty(),
        ".github/workflows/release.yml:\n{}",
        faults.join("\n")
    );
}

#[test]
fn a_workflow_that_breaks_a_promise_is_refused_and_told_which() {
    let pinned = Regex::new("upload-artifact@[0-9a-f]{40}").unwrap();
    let by_tag = pinned.replace(WORKFLOW, "upload-artifact@v7");
    assert_told(&by_tag, "uses actions/upload-artifact@v7");
    let only_one = "include: [{ target: x86_64-unknown-linux-musl, runner: ubuntu-24.04 }]";
    let fixed_list = r#"echo 'builds=[{"target":"x86_64-unknown-linux-musl","runner":"ubuntu-24.04"}]' >> "$GITHUB_OUTPUT""#;
    for (from, to, told) in [
        (LISTS, fixed_list, "give job tag a step"),
        (
            "origin/$DEFAULT_BRANCH",
            "origin/$GITHUB_REF_NAME",
            "give job tag a step",
        ),
        (DEFAULT_BRANCH, "side", "give job tag a step"),
        (
            "        id: tag\n",
            "        id: tag\n        if: github.actor != 'someone'\n",
            "give job tag a step",
        ),
        ("        id: tag\n", "", "give job tag a step"),
        (MATRIX, only_one, "may lack a build"),
        (
            MATRIX,
            &format!("{MATRIX}\n        exclude: [{{ runner: ubuntu-24.04-arm }}]"),
            "may lack a build",
        ),
        (PACKS, "true", "must be packed"),
        (STARTS, "echo", "must be packed"),
        ("debian:10-slim@", "ubuntu:24.04@", "must be packed"),
        (
            "      - name: Pack\n",
            "      - name: Pack\n        if: matrix.runner == 'ubuntu-24.04'\n",
            "must be packed",
        ),
        ("permissions: {}", "permissions: write-all", "every job"),
        ("permissions: {}\n", "", "every job"),
        (
            "      contents: read\n",
            "      contents: write\n",
            "job tag must have the permissions",
        ),
        (
            "      contents: write\n",
            "      contents: write\n      packages: write\n",
            "job draft must have the permissions",
        ),
        (
            "    needs: build\n",
            "    needs: tag\n",
            "must need job build",
        ),
        (
            "    needs: build\n",
            "    needs: build\n    if: always()\n",
            "job draft has an if",
        ),
        (
            "    strategy:\n",
            "    continue-on-error: true\n    strategy:\n",
            "job build goes on after an error",
        ),
    ] {
        assert!(
            WORKFLOW.contains(from),
            "{from:?} is no longer in the workflow"
        );
        assert_told(&WORKFLOW.replacen(from, to, 1), told);
    }
}

fn assert_told(broken: &str, told: &str) {
    let faults = faults(broken);
    assert!(
        faults.len() == 1 && faults[0].contains(told),
        "{told}: {faults:?}"
    );
}

const TAGGED: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const GH: &str = r#"#!/bin/sh
case "$*" in
"api --paginate"*) cat "$HERE/releases" ;;
api*commits/refs/tags/v1.2.3*) cat "$HERE/tagged" ;;
api*commits/tags/*) echo "gh: No commit found for SHA: tags/v1.2.3 (HTTP 422)" >&2; exit 1 ;;
"release create"*) printf '%s\n' "$@" > "$HERE/created" ;;
*) exit 9 ;;
esac
"#;

struct Drafting(tempfile::TempDir);

impl Drafting {
    fn with_two_archives() -> Drafting {
        let drafting = Drafting(tempfile::tempdir().unwrap());
        for (target, checksum) in [
            (
                "x",
                "2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881",
            ),
            (
                "a",
                "ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb",
            ),
        ] {
            let archive = format!("wf-1.2.3-{target}.tar.gz");
            drafting.put(&format!("packed/{target}/{archive}"), target);
            drafting.put(
                &format!("packed/{target}/SHA256SUMS"),
                &format!("{checksum}  {archive}\n"),
            );
        }
        drafting.put("releases", "");
        drafting.put("tagged", TAGGED);
        os::write_program(drafting.path().join("bin/gh"), GH).unwrap();
        drafting
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn put(&self, file: &str, text: &str) {
        let file = self.path().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::create_dir_all(self.path().join("bin")).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn created(&self) -> Option<String> {
        std::fs::read_to_string(self.path().join("created")).ok()
    }

    fn run(&self) -> Output {
        let workflow: Value = yaml_serde::from_str(WORKFLOW).unwrap();
        let scripts: Vec<&str> = steps(&workflow["jobs"]["draft"])
            .into_iter()
            .map(|step| text(step, "run"))
            .filter(|run| !run.is_empty())
            .collect();
        assert_eq!(scripts.len(), 2, "{scripts:?}");
        let path = std::env::var("PATH").unwrap();
        let mut last = None;
        for script in scripts {
            let output = Command::new("bash")
                .args(["--noprofile", "--norc", "-eo", "pipefail", "-c", script])
                .current_dir(self.path())
                .env(
                    "PATH",
                    format!("{}:{path}", self.path().join("bin").display()),
                )
                .env("HERE", self.path())
                .env("GITHUB_REF_NAME", "v1.2.3")
                .env("GITHUB_SHA", TAGGED)
                .output()
                .unwrap();
            if !output.status.success() {
                return output;
            }
            last = Some(output);
        }
        last.unwrap()
    }
}

#[test]
fn the_draft_holds_every_archive_and_one_list_of_their_checksums() {
    let drafting = Drafting::with_two_archives();
    let output = drafting.run();
    assert!(output.status.success(), "{output:?}");
    let sums = std::fs::read_to_string(drafting.path().join("release/SHA256SUMS")).unwrap();
    let named: Vec<&str> = sums
        .lines()
        .map(|line| line.split_once("  ").unwrap().1)
        .collect();
    assert_eq!(named, ["wf-1.2.3-a.tar.gz", "wf-1.2.3-x.tar.gz"]);
    let created = drafting.created().unwrap();
    let asked: Vec<&str> = created.lines().collect();
    assert_eq!(asked[..4], ["release", "create", "v1.2.3", "--draft"]);
    assert_eq!(
        asked[asked.len() - 3..],
        [
            "release/SHA256SUMS",
            "release/wf-1.2.3-a.tar.gz",
            "release/wf-1.2.3-x.tar.gz"
        ]
    );
}

#[test]
fn a_tag_with_a_release_a_moved_tag_and_a_damaged_archive_each_leave_no_draft() {
    for (file, text, told) in [
        (
            "releases",
            "https://example.com/v1.2.3\n",
            "https://example.com/v1.2.3",
        ),
        ("tagged", "another-commit", "now names another-commit"),
        ("packed/a/wf-1.2.3-a.tar.gz", "damaged", "FAILED"),
    ] {
        let drafting = Drafting::with_two_archives();
        drafting.put(file, text);
        let output = drafting.run();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(
            !output.status.success() && said.contains(told),
            "{file}: {output:?}"
        );
        assert_eq!(drafting.created(), None, "{file}");
    }
}

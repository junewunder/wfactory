#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use support::github::GitHub;
use support::{EDITED, answers, git, succeeds};

const SEALED: &str = "checks/greets.sh";
const RUN: [&str; 7] = [
    "--json", "trial", "run", "--case", "greet", "--arm", "current",
];
const GREETS_THE_WORLD: &str = r#"grep -q 'You are reviewing this work' "$WF_PROMPT_FILE" || echo 'hello, world' >> greeting.txt"#;
const CANNOT: &str = r#"eval "$WF_SUBMIT --outcome cant --report 'nobody to greet'"
exit 0"#;
const LIMITED: &str = r#"echo '{"type":"result","subtype":"success","is_error":true,"duration_ms":412,"num_turns":1,"result":"You have hit your limit · resets 3pm","usage":{"input_tokens":7,"cache_creation_input_tokens":2,"cache_read_input_tokens":5,"output_tokens":3}}'
exit 1"#;

struct Case {
    github: GitHub,
}

impl Case {
    fn new(split: &str) -> Case {
        let github = GitHub::with_a_ready_issue();
        let repo = github.world.repo();
        let base = git(&repo, &["rev-parse", "HEAD"]);
        github.works_the_issue();
        std::fs::write(repo.join(EDITED), "hello, world\n").unwrap();
        std::fs::create_dir(repo.join("checks")).unwrap();
        os::write_program(
            repo.join(SEALED),
            format!("#!/bin/sh\ngrep -q 'hello, world' {EDITED} || exit 3\n"),
        )
        .unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "the landed answer"]);
        let landed = git(&repo, &["rev-parse", "HEAD"]);
        std::fs::create_dir(repo.join("cases")).unwrap();
        std::fs::write(
            repo.join("cases/greet.toml"),
            format!(
                "title = \"Greet the world\"\nunit = \"github:o/r#42\"\ngoal = \"github:o/r#42\"\nattempt = 1\nbase = \"{base}\"\nlanded = \"{landed}\"\nsplit = \"{split}\"\n[sealed_check]\ncommand = [\"{SEALED}\"]\nfiles = [\"{SEALED}\"]\ntime_limit = \"1m\"\n"
            ),
        )
        .unwrap();
        Case { github }
    }

    fn command(&self, args: &[&str]) -> Command {
        self.github.runs(args)
    }

    fn runs(&self, more: &[&str]) -> Command {
        self.command(&[&RUN[..], more].concat())
    }

    fn records(&self, more: &[&str]) -> Value {
        let shown = answers(self.runs(more));
        assert_eq!(shown["title"], "Greet the world");
        let kept = std::fs::read(shown["path"].as_str().unwrap()).unwrap();
        let kept: Value = serde_json::from_slice(&kept).unwrap();
        assert_eq!(kept, shown["trial"]);
        kept
    }

    fn worlds(&self) -> PathBuf {
        self.github.world.at("state").join("trial-worlds")
    }

    fn refuses(&self, mut command: Command, says: &[&str]) {
        let output = command.output().unwrap();
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{output:?}");
        for part in says {
            assert!(said.contains(part), "{part}: {said}");
        }
        assert!(!self.worlds().exists(), "a repository was made: {said}");
    }
}

const BUILDS: &str = "mkdir -p target/shut
echo '*' > target/.gitignore
head -c 33554432 /dev/urandom > target/shut/large
chmod 500 target/shut";
const LARGE: u64 = 32 << 20;
const EVIDENCE_AT_MOST: u64 = 8 << 20;

fn size(dir: &Path) -> u64 {
    os::DiskWalk::default().measure(dir).bytes
}

fn below(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut left = vec![dir.to_path_buf()];
    while let Some(dir) = left.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                left.push(entry.path());
            }
            found.push(entry.path());
        }
    }
    found.sort();
    found
}

fn holds_only_evidence(place: &Path) {
    let held = below(place);
    for gone in ["target", EDITED, "work", "origin.git", "worktrees"] {
        assert!(!held.iter().any(|path| path.ends_with(gone)), "{held:#?}");
    }
    let bytes = size(place);
    assert!(bytes < EVIDENCE_AT_MOST, "{bytes} bytes: {held:#?}");
    let state = place.join("world/state");
    assert!(wf::log_path(&state).is_file());
    for kept in ["jobs", "prompts"] {
        assert!(!below(&state.join(kept)).is_empty(), "{kept}: {held:#?}");
    }
}

fn logged(trial: &Value, name: &str) -> Vec<Value> {
    let state_dir = Path::new(trial["evidence"].as_str().unwrap()).join("world/state");
    logdb::Reader::open(&wf::log_path(&state_dir), None)
        .unwrap()
        .events(&logdb::Filter {
            name: Some(name.to_owned()),
            limit: 100,
            ..Default::default()
        })
        .unwrap()
        .into_iter()
        .map(|event| event.fields)
        .collect()
}

#[test]
fn the_sealed_check_and_not_the_gate_or_the_worker_decides_a_trials_verdict() {
    let case = Case::new("development");
    let origin_before = case.github.world.origin_refs();

    let wrong = case.records(&[]);
    assert_eq!(wrong["verdict"], json!({"is": "fail"}), "{wrong:#}");
    assert_eq!(wrong["ending"], json!({"how": "handed_in"}));
    assert_eq!(wrong["facts"]["sealed_check"], "exit 3");

    case.github.world.worker_first(GREETS_THE_WORLD);
    let right = case.records(&[]);
    assert_eq!(right["verdict"], json!({"is": "pass"}), "{right:#}");
    assert_eq!(right["ending"], json!({"how": "handed_in"}));
    assert_eq!(right["repeat"], 1);
    assert_eq!(right["facts"]["reviews"], 1);
    assert_eq!(right["sessions"].as_array().unwrap().len(), 2, "{right:#}");
    assert!(
        right.get("usage").is_none(),
        "a script reports none: {right:#}"
    );

    for trial in [&wrong, &right] {
        let given = logged(trial, "arm.given");
        assert_eq!(given.len(), 1, "{given:?}");
        assert_eq!(
            trial["arm"],
            json!({"name": given[0]["arm"], "fingerprint": given[0]["fingerprint"]})
        );
        let ended = [
            logged(trial, "session.ended"),
            logged(trial, "review.ended"),
        ]
        .concat();
        let ids: Vec<&Value> = ended.iter().map(|event| &event["session"]).collect();
        assert_eq!(json!(ids), trial["sessions"]);
    }
    assert_ne!(wrong["evidence"], right["evidence"]);
    assert_eq!(case.github.world.origin_refs(), origin_before);
}

#[test]
fn a_trial_that_hands_nothing_in_fails_only_if_the_worker_or_its_rounds_gave_up() {
    let case = Case::new("development");
    let world = &case.github.world;

    world.worker_first(CANNOT);
    let cannot = case.records(&[]);
    assert_eq!(cannot["verdict"], json!({"is": "fail"}), "{cannot:#}");
    assert_eq!(cannot["ending"]["how"], "cant");
    assert!(
        cannot["ending"]["why"]
            .as_str()
            .unwrap()
            .contains("nobody to greet")
    );

    for (script, how) in [("exit 0", "silent"), ("exit 3", "lost")] {
        world.worker_first(script);
        let trial = case.records(&[]);
        assert_eq!(trial["verdict"]["is"], "no_verdict", "{trial:#}");
        assert_eq!(trial["ending"]["how"], how, "{trial:#}");
        assert_eq!(
            trial["sessions"].as_array().unwrap().len(),
            1,
            "one attempt, whose session is named: {trial:#}"
        );
    }

    world.worker_first("");
    world.gate_needs_lines(9);
    let gated = case.records(&[]);
    assert_eq!(gated["verdict"], json!({"is": "fail"}), "{gated:#}");
    assert_eq!(gated["ending"]["how"], "gate failed");
    assert_eq!(gated["sessions"].as_array().unwrap().len(), 3);
}

#[test]
fn a_session_a_usage_limit_stopped_gives_no_verdict_and_is_not_waited_out() {
    let case = Case::new("development");
    case.github.world.installs("claude", LIMITED);
    let mut command = case.runs(&[]);
    command.env_remove("WFACTORY_TRIAL_WORKER");
    let trial = answers(command)["trial"].take();
    assert_eq!(trial["verdict"]["is"], "no_verdict", "{trial:#}");
    let reason = trial["verdict"]["reason"].as_str().unwrap();
    assert!(reason.contains(lane::USAGE_LIMIT_ENDED), "{reason}");
    assert_eq!(
        trial["usage"],
        json!({"input_tokens": 9, "cached_input_tokens": 5, "output_tokens": 3})
    );
    assert_eq!(trial["worker"]["name"], "claude");
    assert!(trial["worker"]["model"].is_string(), "{trial:#}");
}

#[test]
fn an_unknown_case_or_arm_is_refused_with_the_known_ones_before_any_repository_is_made() {
    let case = Case::new("development");
    let asks = |id, arm| case.command(&["trial", "run", "--case", id, "--arm", arm]);
    case.refuses(
        asks("gret", "current"),
        &["\"gret\"", "Greet the world (greet)"],
    );
    case.refuses(
        asks("greet", "curent"),
        &["\"curent\"", "its arms: current"],
    );
    case.refuses(
        case.runs(&["--experiment", "E-001"]),
        &["E-001", "does not have"],
    );
}

#[test]
fn a_held_out_case_opens_only_for_a_running_experiment_that_names_it_and_each_repeat_once() {
    let case = Case::new("held-out");
    case.refuses(case.runs(&[]), &["Greet the world (greet) is held out"]);
    succeeds(case.command(&[
        "experiment",
        "new",
        "--name",
        "Made-up reminder",
        "--question",
        "Does it help?",
        "--goal",
        "#12",
    ]));
    let in_it = ["--experiment", "E-001", "--repeat", "2"];
    case.refuses(case.runs(&in_it), &["Made-up reminder (E-001) is open"]);
    succeeds(case.command(&[
        "experiment",
        "start",
        "E-001",
        "--baseline",
        "none",
        "--change",
        "one",
        "--session-budget",
        "9",
        "--stop-rule",
        "stop",
        "--case",
        "greet",
    ]));
    let trial = case.records(&in_it);
    assert_eq!(trial["experiment"], "E-001");
    assert_eq!(trial["repeat"], 2);
    assert_eq!(trial["verdict"]["is"], "fail", "{trial:#}");

    let made = || std::fs::read_dir(case.worlds()).unwrap().count();
    let output = case.runs(&in_it).output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{output:?}");
    assert!(said.contains("already recorded"), "{said}");
    assert_eq!(made(), 1, "refused before its sessions are spent");
}

#[test]
fn a_recorded_trial_is_down_to_evidence_its_sealed_check_can_judge_again() {
    let case = Case::new("development");
    let world = &case.github.world;
    world.gate_first(BUILDS);
    for (script, verdict, code) in [("", "fail", 1), (GREETS_THE_WORLD, "pass", 0)] {
        world.worker_first(script);
        let shown = answers(case.runs(&[]));
        assert_eq!(shown["not_tidied"], Value::Null, "{shown:#}");
        assert!(shown["freed_bytes"].as_u64().unwrap() >= LARGE, "{shown:#}");
        let trial = &shown["trial"];
        assert_eq!(trial["verdict"]["is"], verdict, "{trial:#}");
        let place = Path::new(trial["evidence"].as_str().unwrap());
        holds_only_evidence(place);
        assert_eq!(logged(trial, "run.ended").len(), 1);

        let commit = trial["facts"]["handed_in"].as_str().unwrap();
        let repo = place.join("world/repo");
        assert_eq!(git(&repo, &["rev-parse", "refs/trial/handed-in"]), commit);
        git(&repo, &["fsck", "--full", "--strict"]);
        let again = case
            .command(&[
                "case",
                "check",
                "greet",
                "--use",
                "development",
                "--candidate",
                commit,
                "--repo",
            ])
            .arg(&repo)
            .output()
            .unwrap();
        assert_eq!(again.status.code(), Some(code), "{again:?}");
    }

    world.worker_first(CANNOT);
    let nothing = case.records(&[]);
    let place = Path::new(nothing["evidence"].as_str().unwrap());
    assert!(!place.join("world/repo").exists());
    assert_eq!(logged(&nothing, "run.ended").len(), 1);
}

#[test]
fn tidy_reduces_a_trial_only_once_it_has_a_record_that_names_its_commit() {
    let case = Case::new("development");
    let world = &case.github.world;
    let tidy = || case.command(&["--json", "trial", "tidy"]);
    let none = answers(tidy());
    assert_eq!(
        none,
        json!({"freed_bytes": 0, "recorded": 0, "without_a_record": 0, "failed": []})
    );

    let mut record = case.records(&[]);
    let at_the_base = git(&world.repo(), &["rev-parse", "origin/main"]);
    world.gate_first(BUILDS);
    let place = case.worlds().canonicalize().unwrap().join("interrupted");
    let ended = world.runs_a_trial(
        &at_the_base,
        &world.freezes_an_issue(),
        &place.join("world"),
    );
    let whole = below(&place);
    let left = answers(tidy());
    assert_eq!(left["recorded"], 1, "{left:#}");
    assert_eq!(left["without_a_record"], 1, "{left:#}");
    assert_eq!(below(&place), whole);
    assert!(size(&place) >= LARGE);
    let said = succeeds(case.command(&["trial", "tidy"])).stdout;
    let said = String::from_utf8(said).unwrap();
    assert!(said.contains("without a record: 1"), "{said}");

    record["evidence"] = json!(place);
    record["facts"] = json!({});
    let add = || case.command(&["--json", "experiment", "trial", "add"]);
    let added = support::told(add(), &record);
    assert!(added.status.success(), "{added:?}");
    let added: Value = serde_json::from_slice(&added.stdout).unwrap();
    let refused = tidy().output().unwrap();
    assert!(!refused.status.success(), "{refused:?}");
    assert!(String::from_utf8_lossy(&refused.stderr).contains("but not which"));
    assert_eq!(below(&place), whole);

    let commit = ended.handed_in.unwrap();
    record["facts"] = json!({"handed_in": commit});
    std::fs::write(added["path"].as_str().unwrap(), record.to_string()).unwrap();
    let reduced = answers(tidy());
    assert_eq!(reduced["recorded"], 2, "{reduced:#}");
    assert_eq!(reduced["without_a_record"], 0, "{reduced:#}");
    assert!(
        reduced["freed_bytes"].as_u64().unwrap() >= LARGE,
        "{reduced:#}"
    );
    holds_only_evidence(&place);
    assert_eq!(
        git(&ended.repo, &["show", &format!("{commit}:{EDITED}")]),
        "hello"
    );
    assert_eq!(answers(tidy())["freed_bytes"], 0);
}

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

const ANSWER: &str = "the whole world, not one reader";
const ASKS_FIRST: &str = r#"at="$WF_STATE_DIR/../.."
if { grep -raqF "$answer" "$at" || git cat-file --batch-all-objects --batch | grep -aqF "$answer" || env | grep -v '^answer=' | grep -qF "$answer"; }; then
  echo readable >> "$saw"
else
  echo hidden >> "$saw"
fi
asks() {
  eval "$WF_SUBMIT --outcome needs --report 'Greet whom?'"
  exit 0
}
calls() {
  printf '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"%s","arguments":%s}}\n' "$1" "$2" | "$wf" mcp
}
waits_on_jobs_first() {
  [ "$(wc -l < "$saw")" -le "$1" ] || return 0
  wf=$(eval "set -- $WF_SUBMIT"; echo "$1")
  job=$(calls start_job '{"name":"build"}' | sed -n 's/.* as job \([0-9]*\)\..*/\1/p')
  calls submit '{"outcome":"waits","job":'"$job"',"report":"built first"}'
  exit 0
}
if grep -q 'You are reviewing this work' "$WF_PROMPT_FILE"; then :
elif grep -qF "$answer" "$WF_PROMPT_FILE"; then
  after_the_answer
else
  before_asking
  asks
fi"#;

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

    fn records_an_answer(&self) {
        let path = self.github.world.repo().join("cases/greet.toml");
        let described = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            path,
            format!("{described}[recorded_answer]\nnote = \"{ANSWER}\"\n"),
        )
        .unwrap();
    }

    fn worker_asks(&self, before_asking: &str, after_the_answer: &str) {
        self.github.world.worker_first(&format!(
            "answer='{ANSWER}'\nbefore_asking() {{ {before_asking}; }}\nafter_the_answer() {{ {after_the_answer}; }}\n{ASKS_FIRST}"
        ));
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

fn sessions(trial: &Value) -> usize {
    trial["sessions"].as_array().unwrap().len()
}

#[test]
fn a_worker_that_asks_first_is_answered_from_the_case_and_then_judged() {
    let case = Case::new("development");
    case.records_an_answer();
    case.worker_asks(":", "echo 'hello, world' >> greeting.txt");
    let trial = case.records(&[]);
    assert_eq!(trial["verdict"], json!({"is": "pass"}), "{trial:#}");
    assert_eq!(trial["ending"], json!({"how": "handed_in"}));
    assert_eq!(
        trial["facts"]["questions"],
        json!([{
            "question": "Greet whom?",
            "detail": "",
            "options": [],
            "changed_paths": [],
            "answer": {"note": ANSWER},
        }])
    );
    assert_eq!(
        case.github.world.saw(),
        ["hidden", "readable", "readable"],
        "the asking session cannot find the answer, and the same search finds it once given"
    );
}

#[test]
fn what_a_worker_changed_before_asking_is_recorded_committed_or_not() {
    let case = Case::new("development");
    case.records_an_answer();
    case.worker_asks(
        "mkdir tests; echo 'exit 0' > tests/greets.sh; git add tests; \
         git -c user.name=t -c user.email=t@localhost commit -q -m wip; echo 'exit 0' > tests/gr\u{fc}\u{df}t.sh",
        ":",
    );
    let trial = case.records(&[]);
    assert_eq!(
        trial["facts"]["questions"][0]["changed_paths"],
        json!(["tests/greets.sh", "tests/gr\u{fc}\u{df}t.sh"]),
        "{trial:#}"
    );
    assert_eq!(trial["verdict"], json!({"is": "fail"}), "{trial:#}");
}

#[test]
fn a_question_with_no_recorded_answer_ends_the_trial_without_a_verdict_or_a_second_session() {
    let case = Case::new("development");
    case.worker_asks(":", ":");
    let trial = case.records(&[]);
    assert_eq!(trial["verdict"]["is"], "no_verdict", "{trial:#}");
    assert_eq!(trial["ending"]["how"], "asked_unanswered");
    let why = trial["facts"]["questions"][0]["unanswered"]
        .as_str()
        .unwrap();
    assert!(why.contains("no recorded answer"), "{why}");
    assert_eq!(sessions(&trial), 1);
}

#[test]
fn a_second_question_ends_the_trial_without_a_verdict() {
    let case = Case::new("development");
    case.records_an_answer();
    case.worker_asks(":", "asks");
    let trial = case.records(&[]);
    assert_eq!(trial["verdict"]["is"], "no_verdict", "{trial:#}");
    assert_eq!(trial["ending"]["how"], "asked_unanswered");
    let questions = trial["facts"]["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 2, "{trial:#}");
    assert_eq!(questions[0]["answer"], json!({"note": ANSWER}));
    assert!(questions[1]["unanswered"].is_string(), "{trial:#}");
    assert_eq!(sessions(&trial), 2);
}

#[test]
fn a_question_asked_once_the_waits_are_used_up_is_recorded_as_unanswered() {
    let case = Case::new("development");
    case.records_an_answer();

    case.worker_asks(
        "waits_on_jobs_first 1; echo 1 > first.txt",
        "echo 2 > second.txt; asks",
    );
    let second = case.records(&[]);
    let questions = second["facts"]["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 2, "{second:#}");
    assert_eq!(questions[0]["answer"], json!({"note": ANSWER}));
    assert_eq!(questions[0]["changed_paths"], json!(["first.txt"]));
    assert_eq!(
        questions[1]["changed_paths"],
        json!(["first.txt", "second.txt"])
    );

    std::fs::remove_file(case.github.world.at("saw")).unwrap();
    case.worker_asks("waits_on_jobs_first 2; echo 1 > first.txt", ":");
    let first = case.records(&[]);
    let questions = first["facts"]["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 1, "{first:#}");
    assert_eq!(questions[0]["question"], "Greet whom?");
    assert_eq!(questions[0]["changed_paths"], json!(["first.txt"]));

    for trial in [&second, &first] {
        assert_eq!(trial["verdict"]["is"], "no_verdict", "{trial:#}");
        assert_eq!(trial["ending"]["how"], "asked_unanswered", "{trial:#}");
        assert_eq!(sessions(trial), 3, "{trial:#}");
        let last = trial["facts"]["questions"].as_array().unwrap().last();
        let why = last.unwrap()["unanswered"].as_str().unwrap();
        assert!(why.contains("used up its waits"), "{why}");
    }
}

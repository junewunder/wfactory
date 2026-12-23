#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde_json::{Value, json};
use support::github::GitHub;
use support::runner::Runner;
use support::synthetic_case::{NAMES_NOBODY, READY_GATE, SEALED, adds_a_synthetic_case};
use support::{EDITED, answers, git, succeeds};
use tracing_subscriber::layer::SubscriberExt;

const RUN: [&str; 7] = [
    "--json", "trial", "run", "--case", "greet", "--arm", "current",
];
const GREETS_THE_WORLD: &str = r#"grep -q 'You are reviewing this work' "$WF_PROMPT_FILE" || echo 'hello, world' >> greeting.txt"#;
const CANNOT: &str = r#"eval "$WF_SUBMIT --outcome cant --report 'nobody to greet'"
exit 0"#;
const LIMITED: &str = r#"echo '{"type":"result","subtype":"success","is_error":true,"duration_ms":412,"num_turns":1,"result":"You have hit your limit · resets 3pm","usage":{"input_tokens":7,"cache_creation_input_tokens":2,"cache_read_input_tokens":5,"output_tokens":3}}'
exit 1"#;

const SPENDS_USAGE: &str = "has a model worker, so it spends usage";

const ANSWER: &str = "the whole world, not one reader";
const ASKS_FIRST: &str = r#"at="$WF_STATE_DIR/../.."
if { grep -raqF "$answer" "$at" || git cat-file --batch-all-objects --batch | grep -aqF "$answer" || env | grep -v '^answer=' | grep -qF "$answer"; }; then
  echo readable >> "$saw"
else
  echo hidden >> "$saw"
fi
wf=$(eval "set -- $WF_SUBMIT"; echo "$1")
asks() {
  eval "$WF_SUBMIT --outcome needs --report 'Greet whom?'"
  exit 0
}
calls() {
  printf '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"%s","arguments":%s}}\n' "$1" "$2" | "$wf" mcp
}
files_a_question() {
  calls ask_owner '{"question":"'"$1"'"}'
}
waits_on_jobs_first() {
  [ "$(wc -l < "$saw")" -le "$1" ] || return 0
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

const ARMS: [&str; 6] = [
    "--baseline-arm",
    "current+no-job-clippy",
    "--changed-arm",
    "current",
    "--repeats",
    "2",
];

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

    fn synthetic(gate: &str) -> Case {
        let case = Case {
            github: GitHub::with_a_ready_issue(),
        };
        case.adds_a_synthetic("greet", gate);
        case
    }

    fn adds_a_synthetic(&self, id: &str, gate: &str) {
        adds_a_synthetic_case(&self.github.world, id, gate);
    }

    fn times_its_gate_ran(&self) -> usize {
        std::fs::read_to_string(self.github.world.at("ready-ran"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    fn plans_an_experiment(&self, name: &str) {
        succeeds(self.command(&[
            "experiment",
            "new",
            "--name",
            name,
            "--question",
            "Does it help?",
            "--goal",
            "#12",
        ]));
    }

    fn starts_an_experiment(&self, id: &str, more: &[&str]) {
        self.starts_an_experiment_of(id, "9", more);
    }

    fn starts_an_experiment_of(&self, id: &str, session_budget: &str, more: &[&str]) {
        let start = [
            "experiment",
            "start",
            id,
            "--baseline",
            "none",
            "--change",
            "one",
            "--session-budget",
            session_budget,
            "--stop-rule",
            "stop",
        ];
        succeeds(self.command(&[&start[..], more].concat()));
    }

    fn compares(&self, baseline: &str, changed: &str, whole: bool) {
        self.plans_an_experiment("Made-up reminder");
        let path = self.github.world.repo().join("experiments/E-001.toml");
        let written = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            path,
            format!(
                "{written}[arms]\nbaseline = \"{baseline}\"\nchanged = \"{changed}\"\nrepeats = 1\ncompare_whole_arms = {whole}\n"
            ),
        )
        .unwrap();
        self.starts_an_experiment("E-001", &["--case", "greet"]);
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

    fn kept_records(&self) -> Vec<PathBuf> {
        let folder = self.github.world.at("state/trials/no-experiment");
        if folder.exists() {
            files_in(&folder)
        } else {
            Vec::new()
        }
    }

    fn starts_a_worker_that_waits(&self) -> Runner {
        self.github.world.worker_first(WAITS);
        let mut runner = Runner::starts(self.runs(&[]));
        runner.wait_until("a worker started", || !self.github.world.saw().is_empty());
        runner
    }

    fn lets_the_worker_go_on(&self) {
        std::fs::write(self.github.world.at("saw.go"), "").unwrap();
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

const WAITS: &str = r#"if ! grep -q 'You are reviewing this work' "$WF_PROMPT_FILE"; then
  echo started >> "$saw"
  while [ -d "$(dirname "$saw")" ] && [ ! -f "$saw.go" ]; do sleep 0.05; done
  echo 'hello, world' >> greeting.txt
fi"#;

fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();
    files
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
    let right = case.records(&["--repeat", "2"]);
    assert_eq!(right["verdict"], json!({"is": "pass"}), "{right:#}");
    assert_eq!(right["ending"], json!({"how": "handed_in"}));
    assert_eq!(right["repeat"], 2);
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
fn a_synthetic_cases_own_gate_passes_a_right_edit_and_its_sealed_check_scores_it() {
    let case = Case::synthetic(READY_GATE);
    let world = &case.github.world;
    world.worker_first(&format!(
        r#"wf=$(eval "set -- $WF_SUBMIT"; echo "$1")
runs_the_gate() {{
  echo '{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"run_check","arguments":{{"check":"xtask_check"}}}}}}' | "$wf" mcp >> "$saw"
}}
if ! grep -q 'You are reviewing this work' "$WF_PROMPT_FILE"; then
  runs_the_gate
fi
{GREETS_THE_WORLD}"#
    ));
    let right = case.records(&[]);
    assert_eq!(right["verdict"], json!({"is": "pass"}), "{right:#}");
    assert_eq!(right["ending"], json!({"how": "handed_in"}));
    assert_eq!(sessions(&right), 2, "{right:#}");
    let answered = world.saw().join("\n");
    assert!(answered.contains(NAMES_NOBODY), "{answered}");
    assert_eq!(case.times_its_gate_ran(), 2, "for the session and after it");

    world.worker_first(
        r#"grep -q 'You are reviewing this work' "$WF_PROMPT_FILE" || echo 'hello, moon' >> greeting.txt"#,
    );
    let gated = case.records(&["--repeat", "2"]);
    assert_eq!(gated["ending"], json!({"how": "handed_in"}));
    assert_eq!(gated["verdict"], json!({"is": "fail"}), "{gated:#}");
    assert_eq!(gated["facts"]["sealed_check"], "exit 3");
    assert_eq!(world.cargo_calls(), [""; 0]);
}

#[test]
fn a_wrong_edit_goes_back_with_the_synthetic_cases_gate_output_even_when_a_red_base_is_forgiven() {
    for red_base in ["strict", "compare"] {
        let case = Case::synthetic(READY_GATE);
        let world = &case.github.world;
        world.worker_first(&format!(
            "if grep -qF '{NAMES_NOBODY}' \"$WF_PROMPT_FILE\"; then echo 'hello, world' >> {EDITED}; fi"
        ));
        let mut run = case.runs(&[]);
        run.env("WFACTORY_RED_BASE", red_base);
        let trial = answers(run)["trial"].take();
        assert_eq!(trial["verdict"], json!({"is": "pass"}), "{trial:#}");
        let prompts = world.prompts();
        let hears: Vec<(&str, bool)> = prompts
            .iter()
            .map(|(role, prompt)| (role.as_str(), prompt.contains(NAMES_NOBODY)))
            .collect();
        assert_eq!(
            hears,
            [("work", false), ("work", true), ("review", false)],
            "{red_base}"
        );
        assert_eq!(case.times_its_gate_ran(), 2, "{red_base}");
        assert_eq!(world.cargo_calls(), [""; 0], "{red_base}");
    }
}

#[test]
fn a_synthetic_case_with_no_gate_is_refused_before_any_repository_is_made() {
    for gate in ["", "gate = []", "gate = [\"\"]"] {
        let case = Case::synthetic(gate);
        case.refuses(
            case.runs(&[]),
            &["Greet the world (greet) is synthetic", "add gate,"],
        );
        assert_eq!(case.github.world.prompts(), []);
    }
}

#[test]
fn one_arm_keeps_its_fingerprint_on_a_synthetic_and_on_a_historical_case() {
    let case = Case::new("development");
    case.adds_a_synthetic("wave", READY_GATE);
    let world = &case.github.world;
    world.worker_first(GREETS_THE_WORLD);
    let before = world.cargo_calls().len();
    let runs = |id| {
        let command = case.command(&["--json", "trial", "run", "--case", id, "--arm", "current"]);
        let trial = answers(command)["trial"].take();
        assert_eq!(trial["verdict"], json!({"is": "pass"}), "{trial:#}");
        let given = logged(&trial, "arm.given");
        assert_eq!(given[0]["fingerprint"], trial["arm"]["fingerprint"]);
        trial["arm"].clone()
    };
    let synthetic = runs("wave");
    assert_eq!(world.cargo_calls().len(), before);
    let historical = runs("greet");
    assert_eq!(world.cargo_calls().len(), before + 1);
    assert_eq!(synthetic, historical);
}

#[test]
fn a_trial_is_recorded_under_the_arm_whose_name_spells_a_change() {
    let case = Case::new("development");
    case.github.world.worker_first(GREETS_THE_WORLD);
    let arm = "current+no-job-build";
    let shown = answers(case.command(&["--json", "trial", "run", "--case", "greet", "--arm", arm]));
    let trial = &shown["trial"];
    assert_eq!(trial["verdict"], json!({"is": "pass"}), "{trial:#}");
    let given = logged(trial, "arm.given");
    assert_eq!(
        given[0]["jobs"],
        "test,clippy,land_fifty,land_ten,land_thirty,rehearse_discard"
    );
    assert_eq!(
        trial["arm"],
        json!({"name": arm, "fingerprint": given[0]["fingerprint"]})
    );
}

#[test]
fn a_trial_tells_its_factory_the_arm_so_that_work_with_no_plan_fails_it() {
    let case = Case::new("development");
    case.github.world.worker_first(GREETS_THE_WORLD);
    let arm = "current+plan-first";
    let shown = answers(case.command(&["--json", "trial", "run", "--case", "greet", "--arm", arm]));
    let trial = &shown["trial"];
    assert_eq!(trial["verdict"], json!({"is": "fail"}), "{trial:#}");
    assert_eq!(trial["ending"]["how"], "no accepted plan");
    assert_eq!(trial["arm"]["name"], arm);
    let offered = logged(trial, "arm.given");
    assert_eq!(offered[0]["fingerprint"], trial["arm"]["fingerprint"]);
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

    for (repeat, script, how) in [("2", "exit 0", "silent"), ("3", "exit 3", "lost")] {
        world.worker_first(script);
        let trial = case.records(&["--repeat", repeat]);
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
    let gated = case.records(&["--repeat", "4"]);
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
    let output = succeeds(command);
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains(SPENDS_USAGE), "{said}");
    let mut shown: Value = serde_json::from_slice(&output.stdout).unwrap();
    let trial = shown["trial"].take();
    assert_eq!(trial["verdict"]["is"], "no_verdict", "{trial:#}");
    let reason = trial["verdict"]["reason"].as_str().unwrap();
    assert!(reason.contains(lane::USAGE_LIMIT_ENDED), "{reason}");
    assert_eq!(
        trial["usage"],
        json!({"input_tokens": 9, "cached_input_tokens": 5, "output_tokens": 3})
    );
    assert_eq!(trial["worker"]["name"], "claude");
    assert!(trial["worker"]["model"].is_string(), "{trial:#}");
    assert!(trial["worker"].get("scripted").is_none(), "{trial:#}");
}

#[test]
fn inside_a_unit_that_works_no_experiment_only_a_scripted_trial_runs() {
    let case = Case::new("development");
    let shown = case.github.unit();
    assert_eq!(shown["unit"]["kind"], "issue", "{shown:#}");
    let within = |unit: &str| {
        let mut command = case.runs(&[]);
        command.env("WF_UNIT", unit);
        command
    };
    let with_claude = |unit| {
        let mut command = within(unit);
        command.env_remove("WFACTORY_TRIAL_WORKER");
        command
    };
    case.refuses(
        with_claude("1"),
        &["of the kind issue", "needs an experiment unit"],
    );
    let mut codex_may_take_it = within("1");
    codex_may_take_it.env("WFACTORY_CODEX_MODEL", "made-up-model");
    case.refuses(codex_may_take_it, &["needs an experiment unit"]);
    for no_unit in ["999", "one", ""] {
        case.refuses(with_claude(no_unit), &["WF_UNIT", "no such unit"]);
    }

    let output = succeeds(within("1"));
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(!said.contains(SPENDS_USAGE), "{said}");
    let shown: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(shown["trial"]["worker"]["scripted"], true, "{shown:#}");
}

#[test]
fn a_model_trial_an_issue_units_session_detaches_with_job_start_is_refused() {
    let case = Case::new("development");
    let world = &case.github.world;
    assert_eq!(case.github.unit()["unit"]["kind"], "issue");
    world.installs(
        "claude",
        &format!("echo started >> '{}'", world.at("saw").display()),
    );
    let state = format!("WF_STATE_DIR={}", world.at("state").display());
    let start = ["--json", "job", "start", "--env", &state, "--"];
    let trial = [&[env!("CARGO_BIN_EXE_wfactory")], &RUN[..]].concat();
    let mut detaches = case.command(&[&start[..], &trial].concat());
    detaches
        .env("WF_UNIT", "1")
        .env_remove("WFACTORY_TRIAL_WORKER");
    let started = answers(detaches);
    let waited = case
        .command(&["--json", "job", "wait", &started["id"].to_string()])
        .output()
        .unwrap();
    let said = std::fs::read_to_string(started["output"].as_str().unwrap()).unwrap();
    assert!(!waited.status.success(), "{waited:?}: {said}");
    assert!(said.contains("needs an experiment unit"), "{said}");
    assert!(!case.worlds().exists(), "a repository was made: {said}");
    assert_eq!(world.saw(), Vec::<String>::new(), "a session started");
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
        &["\"curent\"", "Its arms: current, minimal"],
    );
    case.refuses(
        case.runs(&["--experiment", "E-001"]),
        &["E-001", "does not have"],
    );
}

#[test]
fn a_held_out_case_opens_only_for_a_running_experiment_that_names_it_and_each_repeat_once() {
    let case = Case::new("held-out");
    case.refuses(
        case.runs(&[]),
        &["Greet the world (greet) is held out", "--experiment"],
    );
    case.plans_an_experiment("Made-up reminder");
    let in_it = ["--experiment", "E-001", "--repeat", "2"];
    case.refuses(case.runs(&in_it), &["Made-up reminder (E-001) is open"]);
    case.starts_an_experiment("E-001", &[&["--case", "greet"], &ARMS[..]].concat());
    case.plans_an_experiment("Made-up nudge");
    case.starts_an_experiment("E-002", &[&["--case", "another"], &ARMS[..]].concat());
    case.refuses(
        case.runs(&["--experiment", "E-002"]),
        &[
            "Made-up nudge (E-002) does not name the case greet",
            "is held out",
        ],
    );
    let trial = case.records(&in_it);
    assert_eq!(trial["experiment"], "E-001");
    assert_eq!(trial["repeat"], 2);
    assert_eq!(trial["verdict"]["is"], "fail", "{trial:#}");

    let made = files_in(&case.worlds());
    let again = answers(case.runs(&in_it));
    assert_eq!(again["trial"], trial);
    assert_eq!(again["already_recorded"], true);
    assert_eq!(files_in(&case.worlds()), made);
    assert_eq!(
        files_in(&case.github.world.at("state/trials/E-001")),
        [PathBuf::from(again["path"].as_str().unwrap())]
    );
}

#[test]
fn a_held_out_case_is_refused_to_an_arm_its_experiment_does_not_name() {
    let case = Case::new("held-out");
    case.plans_an_experiment("Made-up reminder");
    case.starts_an_experiment("E-001", &["--case", "greet"]);
    case.plans_an_experiment("Made-up nudge");
    case.starts_an_experiment("E-002", &[&["--case", "greet"], &ARMS[..]].concat());
    let under = |experiment, arm| {
        case.command(&[
            "trial",
            "run",
            "--case",
            "greet",
            "--arm",
            arm,
            "--experiment",
            experiment,
        ])
    };
    case.refuses(
        under("E-001", "current"),
        &[
            "Made-up reminder (E-001) does not name the arm current",
            "it names no arms",
            "is held out",
        ],
    );
    case.refuses(
        under("E-002", "current+no-job-build"),
        &[
            "Made-up nudge (E-002) does not name the arm current+no-job-build",
            "its arms are current+no-job-clippy and current",
        ],
    );
}

#[test]
fn a_development_case_opens_in_an_experiment_that_does_not_name_the_arm() {
    let case = Case::new("development");
    case.plans_an_experiment("Made-up reminder");
    case.starts_an_experiment("E-001", &["--case", "greet"]);
    assert_eq!(
        case.records(&["--experiment", "E-001"])["experiment"],
        "E-001"
    );
}

const TWO_CHANGES: &str = "current+no-job-build+no-rule-machine-first";

#[test]
fn an_experiment_whose_arms_differ_in_one_offered_job_runs() {
    let case = Case::new("development");
    case.compares("current", "current+no-job-build", false);
    let trial = case.records(&["--experiment", "E-001"]);
    assert_eq!(trial["facts"]["arms_differ_in"], json!(["job build"]));
    let outside = case.records(&[]);
    assert!(
        outside["facts"].get("arms_differ_in").is_none(),
        "{outside:#}"
    );
}

#[test]
fn arms_that_differ_in_a_job_and_the_ground_rules_run_only_when_compared_whole() {
    let refused = Case::new("development");
    refused.compares("current", TWO_CHANGES, false);
    refused.refuses(
        refused.runs(&["--experiment", "E-001"]),
        &[
            "Made-up reminder (E-001) names the arms current and",
            "differ in 2 parts",
            "job build, ground rules",
            "compare_whole_arms = true",
            "experiment reopen E-001",
        ],
    );

    let whole = Case::new("development");
    whole.compares("current", TWO_CHANGES, true);
    let trial = whole.records(&["--experiment", "E-001"]);
    assert_eq!(
        trial["facts"]["arms_differ_in"],
        json!(["job build", "ground rules"])
    );
}

#[test]
fn arms_with_two_names_and_the_same_content_are_refused_before_a_repository_is_made() {
    let spelled_out = "current+no-first-inputs+no-job-build+no-job-clippy+no-job-land_fifty+no-job-land_ten+no-job-land_thirty+no-job-rehearse_discard+no-job-test+no-rule-build-and-clippy-as-jobs+no-rule-check-at-every-commit+no-rule-format-before-the-gate+no-rule-job-by-id+no-rule-machine-first+no-rule-test-file-as-a-job+no-rule-wf-waits-for-room+no-rule-whole-suite-never-in-the-shell";
    let case = Case::new("development");
    case.compares("minimal+no-first-inputs", spelled_out, false);
    case.refuses(
        case.runs(&["--experiment", "E-001"]),
        &["Made-up reminder (E-001)", "the same under two names"],
    );
}

#[test]
fn an_arm_this_build_lacks_is_let_through_only_when_compared_whole() {
    let case = Case::new("development");
    case.compares("current", "unheard-of@0123456789ab", false);
    case.refuses(
        case.runs(&["--experiment", "E-001"]),
        &["cannot be told", "no arm \"unheard-of\""],
    );

    let whole = Case::new("development");
    whole.compares("current", "unheard-of@0123456789ab", true);
    let trial = whole.records(&["--experiment", "E-001"]);
    assert_eq!(
        trial["facts"].get("arms_differ_in"),
        Some(&Value::Null),
        "{trial:#}"
    );
}

#[test]
fn an_arm_edited_after_its_first_recorded_trial_is_refused_before_a_repository_is_made() {
    let case = Case::new("held-out");
    case.plans_an_experiment("Made-up reminder");
    case.starts_an_experiment("E-001", &[&["--case", "greet"], &ARMS[..]].concat());
    let in_it = ["--experiment", "E-001"];
    let mut first = answers(case.runs(&in_it));
    let path = PathBuf::from(first["path"].as_str().unwrap());
    let now = first["trial"]["arm"]["fingerprint"].take();
    let before_the_edit = "print-before-the-edit";
    first["trial"]["arm"]["fingerprint"] = json!(before_the_edit);
    std::fs::write(&path, first["trial"].to_string()).unwrap();
    std::fs::remove_dir_all(case.worlds()).unwrap();

    let refuses_a_second = || {
        case.refuses(
            case.runs(&["--experiment", "E-001", "--repeat", "2"]),
            &[
                "Made-up reminder (E-001)",
                before_the_edit,
                now.as_str().unwrap(),
                "experiment new with --extends E-001",
                "held-out cases",
            ],
        );
    };
    refuses_a_second();

    first["trial"]["arm"]["fingerprint"] = now.clone();
    let slipped_in = path.with_file_name("ffffffff-slipped-in.json");
    std::fs::write(slipped_in, first["trial"].to_string()).unwrap();
    refuses_a_second();
}

#[test]
fn a_trial_whose_runner_died_goes_on_with_the_session_it_started_and_is_recorded_once() {
    for kill in [Runner::dies_alone, Runner::dies_with_its_lane] {
        let case = Case::new("development");
        kill(case.starts_a_worker_that_waits());
        assert!(case.kept_records().is_empty());

        let resumes = case.runs(&[]);
        let resumed = std::thread::spawn(move || answers(resumes));
        std::thread::sleep(Duration::from_millis(500));
        case.lets_the_worker_go_on();
        let shown = resumed.join().unwrap();

        let trial = &shown["trial"];
        assert_eq!(trial["verdict"], json!({"is": "pass"}), "{trial:#}");
        assert_eq!(trial["sessions"].as_array().unwrap().len(), 2);
        assert_eq!(case.github.world.saw(), ["started"]);
        assert_eq!(
            case.kept_records(),
            [PathBuf::from(shown["path"].as_str().unwrap())]
        );
    }
}

#[test]
fn a_second_runner_is_refused_by_the_name_of_the_first_and_changes_nothing() {
    let case = Case::new("development");
    let mut first = case.starts_a_worker_that_waits();
    let made = files_in(&case.worlds());

    let output = case.runs(&[]).output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{output:?}");
    for part in [
        "Greet the world (greet) under arm current, repeat 1",
        &format!("process {}", first.pid()),
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert_eq!(files_in(&case.worlds()), made);
    assert!(case.kept_records().is_empty());

    case.lets_the_worker_go_on();
    first.wait_until("the first runner recorded its trial", || {
        !case.kept_records().is_empty()
    });
    assert_eq!(case.github.world.saw(), ["started"]);
}

#[test]
fn a_world_whose_state_file_is_missing_gives_no_verdict_and_is_not_made_again() {
    let case = Case::new("development");
    case.starts_a_worker_that_waits().dies_with_its_lane();
    let world = files_in(&case.worlds())
        .into_iter()
        .find(|path| path.is_dir())
        .unwrap();
    std::fs::remove_file(world.join("world/state/state.db")).unwrap();

    let trial = case.records(&[]);
    assert_eq!(trial["verdict"]["is"], "no_verdict", "{trial:#}");
    let reason = trial["verdict"]["reason"].as_str().unwrap();
    assert!(reason.contains("state file"), "{reason}");
    assert_eq!(trial["ending"]["how"], "cannot_resume");
    assert_eq!(
        trial["sessions"].as_array().unwrap().len(),
        1,
        "the session it spent is named: {trial:#}"
    );
    assert_eq!(case.records(&[]), trial);
    assert_eq!(case.kept_records().len(), 1);
    assert_eq!(case.github.world.saw(), ["started"]);
}

#[test]
fn a_runner_that_died_before_recording_an_ended_unit_does_not_attempt_it_again() {
    let case = Case::new("development");
    case.github
        .world
        .worker_first("echo started >> \"$saw\"\nexit 0");
    let trials = case.github.world.at("state/trials");
    std::fs::create_dir_all(&trials).unwrap();
    let unwritable = trials.join("no-experiment");
    std::os::unix::fs::symlink(trials.join("missing"), &unwritable).unwrap();
    let died = case.runs(&[]).output().unwrap();
    assert!(!died.status.success(), "{died:?}");
    assert_eq!(case.github.world.saw(), ["started"]);
    std::fs::remove_file(&unwritable).unwrap();
    let world = files_in(&case.worlds())
        .into_iter()
        .find(|path| path.is_dir())
        .unwrap();
    let begun = std::fs::read(world.join("world/begun.json")).unwrap();
    let begun: Value = serde_json::from_slice(&begun).unwrap();

    let trial = case.records(&[]);
    assert_eq!(trial["started"], begun["started"]);
    assert_eq!(trial["ending"]["how"], "silent", "{trial:#}");
    assert_eq!(trial["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(case.github.world.saw(), ["started"]);
}

#[test]
fn a_world_left_half_made_before_any_session_is_made_afresh() {
    let case = Case::new("development");
    let first = case.records(&[]);
    for record in case.kept_records() {
        std::fs::remove_file(record).unwrap();
    }
    let world = Path::new(first["evidence"].as_str().unwrap()).join("world");
    std::fs::remove_file(world.join("begun.json")).unwrap();

    let again = case.records(&[]);
    assert_eq!(again["ending"], json!({"how": "handed_in"}), "{again:#}");
    assert_eq!(again["evidence"], first["evidence"]);
    assert_ne!(again["sessions"], first["sessions"]);
}

#[test]
fn a_recorded_trial_is_down_to_evidence_its_sealed_check_can_judge_again() {
    let case = Case::new("development");
    let world = &case.github.world;
    world.gate_first(BUILDS);
    for (repeat, script, verdict, code) in
        [("1", "", "fail", 1), ("2", GREETS_THE_WORLD, "pass", 0)]
    {
        world.worker_first(script);
        let shown = answers(case.runs(&["--repeat", repeat]));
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
    let nothing = case.records(&["--repeat", "3"]);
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

    record["repeat"] = json!(2);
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
fn a_runner_that_died_after_the_answer_goes_on_without_giving_it_again() {
    let case = Case::new("development");
    case.records_an_answer();
    case.worker_asks(
        "echo 1 > first.txt",
        r#"while [ -d "$(dirname "$saw")" ] && [ ! -f "$saw.go" ]; do sleep 0.05; done; asks"#,
    );
    let mut runner = Runner::starts(case.runs(&[]));
    runner.wait_until("the answered session started", || {
        case.github.world.saw().len() == 2
    });
    runner.dies_with_its_lane();
    case.lets_the_worker_go_on();

    let trial = case.records(&[]);
    let questions = trial["facts"]["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 2, "{trial:#}");
    assert_eq!(questions[0]["answer"], json!({"note": ANSWER}));
    assert_eq!(questions[0]["changed_paths"], json!(["first.txt"]));
    let why = questions[1]["unanswered"].as_str().unwrap();
    assert!(why.contains("given once"), "{why}");
    assert_eq!(trial["ending"]["how"], "asked_unanswered");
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
    let first = case.records(&["--repeat", "2"]);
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

#[test]
fn a_question_filed_by_a_worker_that_then_claims_done_unchanged_keeps_the_no_change_ending() {
    let case = Case::new("development");
    case.records_an_answer();
    case.worker_asks(
        r#"files_a_question 'Greet whom?' > "$saw.filed"; eval "$WF_SUBMIT --outcome done --report 'nothing to do'"; exit 0"#,
        ":",
    );
    let trial = case.records(&[]);
    let filed = std::fs::read_to_string(case.github.world.at("saw.filed")).unwrap();
    assert!(filed.contains("Greet whom?"), "{filed}");
    assert_eq!(sessions(&trial), 1, "{trial:#}");
    assert_eq!(trial["ending"]["how"], "needs", "{trial:#}");
    let why = trial["ending"]["why"].as_str().unwrap();
    assert!(why.contains("no file changed"), "{why}");
    assert_eq!(trial["verdict"]["is"], "no_verdict", "{trial:#}");
    assert!(trial["facts"].get("questions").is_none(), "{trial:#}");
    assert!(
        !trial.to_string().contains("used up its waits"),
        "{trial:#}"
    );
}

#[test]
fn a_question_an_earlier_session_left_open_is_not_what_the_last_one_asked() {
    let case = Case::new("development");
    case.records_an_answer();
    case.worker_asks(
        "[ -s \"$saw.filed\" ] || files_a_question 'Which greeting?' > \"$saw.filed\"; waits_on_jobs_first 2",
        ":",
    );
    let trial = case.records(&[]);
    let filed = std::fs::read_to_string(case.github.world.at("saw.filed")).unwrap();
    assert!(filed.contains("Which greeting?"), "{filed}");
    assert_eq!(sessions(&trial), 3, "{trial:#}");
    assert_eq!(trial["ending"]["how"], "asked_unanswered", "{trial:#}");
    let questions = trial["facts"]["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 1, "{trial:#}");
    assert_eq!(questions[0]["question"], "Greet whom?");
}

const FRICTION: &str = "detour:jobs-directory-search";
const SEARCHES_JOBS: &str = "ls $WF_STATE_DIR/jobs";
const PRINTS_NOTHING: &str = "exec >/dev/null";
const CALLS_BESIDE_THE_WORKERS_OWN_EDIT: usize = 9;

fn tool_calls(calls: &[(&str, Value)]) -> String {
    calls
        .iter()
        .map(|(tool, input)| {
            json!({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "name": tool, "input": input}
            ]}})
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn bash_calls(commands: &[&str]) -> String {
    let calls: Vec<(&str, Value)> = commands
        .iter()
        .map(|command| ("Bash", json!({"command": command})))
        .collect();
    tool_calls(&calls)
}

impl Case {
    fn claude_calls_ten_tools(&self, matching: usize) {
        let mut commands = vec![SEARCHES_JOBS; matching];
        commands.resize(CALLS_BESIDE_THE_WORKERS_OWN_EDIT, "git status");
        self.github.world.installs(
            "claude",
            &format!(
                "if ! grep -q 'You are reviewing this work' \"$WF_PROMPT_FILE\"; then\ncat <<'CALLS'\n{}\nCALLS\nfi\nexec '{}'",
                bash_calls(&commands),
                self.github.world.at("bin/worker").display()
            ),
        );
    }

    fn starts_an_experiment_against(&self, friction: &str) {
        succeeds(self.command(&[
            "experiment",
            "new",
            "--name",
            "Made-up reminder",
            "--question",
            "Does it help?",
            "--goal",
            "#12",
        ]));
        let path = self.github.world.repo().join("experiments/E-001.toml");
        let written = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("friction = \"{friction}\"\n{written}")).unwrap();
        succeeds(self.command(&[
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
            "--baseline-arm",
            "current",
            "--changed-arm",
            "current+no-job-build",
            "--repeats",
            "1",
        ]));
    }

    fn plants_a_session_in_the_factorys_own_log(&self, output: &str) {
        let state = self.github.world.at("state");
        let (layer, guard) = logdb::open(&wf::log_path(&state), String::from("planted"), |error| {
            panic!("{error}")
        })
        .unwrap();
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
            lane::log_session_ended(&lane::SessionEnded {
                unit: tracker::UnitId(1),
                attempt: 1,
                effect: 99,
                job: jobs::JobId(99),
                workspace: Path::new("/w"),
                submit_command: &[],
                said: &lane::Said::Silent,
                transcript: &lane::parse_stream_json(output),
            });
        });
        drop(guard);
    }

    fn plants_matching_calls_in_the_factorys_own_log(&self) {
        self.plants_a_session_in_the_factorys_own_log(&bash_calls(&[SEARCHES_JOBS; 5]));
        let seen = answers(self.command(&["--json", "friction", "show", FRICTION]));
        assert_eq!(seen["calls"], 5, "{seen:#}");
    }

    fn claude_under(&self, arm: &str) -> Command {
        let mut command = self.command(&[
            "--json",
            "trial",
            "run",
            "--case",
            "greet",
            "--experiment",
            "E-001",
            "--arm",
            arm,
        ]);
        command.env_remove("WFACTORY_TRIAL_WORKER");
        command
    }

    fn runs_claude_under(&self, arm: &str) -> Value {
        answers(self.claude_under(arm))["trial"].take()
    }
}

fn counted(trial: &Value) -> [&Value; 2] {
    let facts = trial["facts"].as_object().unwrap();
    ["friction_calls", "worker_calls"].map(|name| {
        facts
            .get(name)
            .unwrap_or_else(|| panic!("no {name}: {trial:#}"))
    })
}

#[test]
fn the_friction_an_experiment_targets_is_counted_in_each_trials_own_log_and_compared() {
    let case = Case::new("development");
    case.starts_an_experiment_against(FRICTION);
    case.plants_matching_calls_in_the_factorys_own_log();
    case.github
        .world
        .workers_edit_by(&format!("echo 'hello, world' >> {EDITED}"));

    case.claude_calls_ten_tools(3);
    let before = case.runs_claude_under("current");
    assert_eq!(counted(&before), [3, 10], "{before:#}");
    assert_eq!(before["facts"]["reviews"], 1);
    case.claude_calls_ten_tools(0);
    let after = case.runs_claude_under("current+no-job-build");
    assert_eq!(counted(&after), [0, 10], "{after:#}");

    let said = succeeds(case.command(&["experiment", "compare", "E-001"])).stdout;
    let said = String::from_utf8(said).unwrap();
    assert!(
        said.contains(&format!(
            "both pass: 1\n  Greet the world (greet)  baseline: pass  changed: pass\n    calls matching {FRICTION}  baseline: 3 of 10  changed: 0 of 10\n"
        )),
        "{said}"
    );
}

#[test]
fn a_trial_whose_sessions_logged_no_calls_counts_its_friction_as_unknown() {
    let case = Case::new("development");
    case.starts_an_experiment_against(FRICTION);
    case.github.world.worker_first(PRINTS_NOTHING);
    let trial = case.records(&["--experiment", "E-001"]);
    assert_eq!(counted(&trial), [&Value::Null; 2], "{trial:#}");
}

#[test]
fn a_scripted_trial_counts_the_calls_its_stand_in_prints_and_stays_scripted() {
    let case = Case::new("development");
    case.starts_an_experiment_against(FRICTION);
    let said_by_a_model = [
        json!({"type": "system", "subtype": "init", "model": "made-up"}).to_string(),
        json!({"type": "result", "usage": {"input_tokens": 7, "output_tokens": 3}}).to_string(),
    ]
    .join("\n");
    case.github.world.workers_edit_by(&format!(
        "cat <<'CALLS'\n{}\n{said_by_a_model}\nCALLS\necho 'hello, world' >> {EDITED}",
        bash_calls(&[SEARCHES_JOBS, "git status", SEARCHES_JOBS])
    ));
    let trial = case.records(&["--experiment", "E-001"]);
    assert_eq!(counted(&trial), [2, 4], "{trial:#}");
    assert_eq!(trial["worker"]["scripted"], true, "{trial:#}");
    assert!(trial["worker"].get("model").is_none(), "{trial:#}");
}

#[test]
fn a_trial_that_lost_a_running_sessions_calls_counts_its_friction_as_unknown() {
    let case = Case::new("development");
    case.records_an_answer();
    case.starts_an_experiment_against(FRICTION);
    case.worker_asks(
        ":",
        r#"while [ -d "$(dirname "$saw")" ] && [ ! -f "$saw.go" ]; do sleep 0.05; done"#,
    );
    case.claude_calls_ten_tools(3);
    let mut runner = Runner::starts(case.claude_under("current"));
    runner.wait_until("the answered session started", || {
        case.github.world.saw().len() == 2
    });
    runner.dies_with_its_lane();
    let world = files_in(&case.worlds())
        .into_iter()
        .find(|path| path.is_dir())
        .unwrap();
    std::fs::remove_file(world.join("world/bin/gh")).unwrap();

    let trial = case.runs_claude_under("current");
    case.lets_the_worker_go_on();
    assert_eq!(trial["ending"]["how"], "cannot_resume", "{trial:#}");
    assert_eq!(sessions(&trial), 2, "{trial:#}");
    let ended = logged(&trial, "session.ended");
    assert_eq!(ended.len(), 1, "{ended:#?}");
    assert_eq!(ended[0]["tool_calls"], CALLS_BESIDE_THE_WORKERS_OWN_EDIT);
    assert_eq!(counted(&trial), [&Value::Null; 2], "{trial:#}");
}

#[test]
fn an_experiment_whose_friction_has_no_such_name_is_refused_before_a_session_is_spent() {
    let case = Case::new("development");
    case.starts_an_experiment_against("searching for jobs");
    case.refuses(
        case.runs(&["--experiment", "E-001"]),
        &[
            "Made-up reminder (E-001)",
            "\"searching for jobs\" is no friction's name",
            "friction list",
            "Reopen it",
        ],
    );
}

const PROPOSED: &str = "proposed/change";

struct Proposed {
    case: Case,
    commit: String,
}

impl Proposed {
    fn changes(paths: &[&str]) -> Proposed {
        Proposed::to(Case::new("development"), paths)
    }

    fn to(case: Case, paths: &[&str]) -> Proposed {
        let world = &case.github.world;
        let tree = world.at("proposed");
        let at = tree.to_str().unwrap();
        git(
            &world.repo(),
            &["worktree", "add", "-q", "-b", PROPOSED, at, "origin/main"],
        );
        for path in paths {
            let path = tree.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "changed\n").unwrap();
        }
        git(&tree, &["add", "-A"]);
        git(&tree, &["commit", "-q", "-m", "a proposed change"]);
        let commit = git(&tree, &["rev-parse", "HEAD"]);
        Proposed { case, commit }
    }

    fn builds_a_factory_that_first(&self, script: &str) {
        self.builds(":", script);
    }

    fn builds(&self, while_building: &str, script: &str) {
        let world = &self.case.github.world;
        let real = world.at("real-factory");
        std::fs::copy(env!("CARGO_BIN_EXE_wfactory"), &real).unwrap();
        world.installs(
            "candidate-factory",
            &format!("{script}\nexec '{}' \"$@\"", real.display()),
        );
        world.gate_first(&format!(
            r#"if [ "$1" = build ]; then
  echo "$(git rev-parse HEAD) $(pwd -P)" >> '{built}'
  {while_building}
  mkdir -p target/release
  cp '{program}' target/release/wfactory
  exit 0
fi"#,
            built = world.at("built").display(),
            program = world.at("bin/candidate-factory").display(),
        ));
    }

    fn built(&self) -> Vec<String> {
        std::fs::read_to_string(self.case.github.world.at("built"))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }

    fn arm(&self, name: &str) -> String {
        format!("{name}@{}", &self.commit[..12])
    }
}

#[test]
fn a_candidates_sessions_run_under_a_factory_built_once_at_its_commit() {
    let proposed = Proposed::changes(&["crates/lane/src/work.rs"]);
    proposed.builds_a_factory_that_first("");
    let world = &proposed.case.github.world;
    world.worker_first(&format!(
        "echo \"$(eval \"set -- $WF_SUBMIT\"; echo \"$1\")\" >> \"$saw\"\n{GREETS_THE_WORLD}"
    ));
    let trial = proposed.case.records(&["--candidate", PROPOSED]);
    assert_eq!(trial["verdict"], json!({"is": "pass"}), "{trial:#}");
    assert_eq!(trial["arm"]["name"], proposed.arm("current"));
    assert_eq!(
        trial["factory_build"],
        os::Build::of_file(Path::new(env!("CARGO_BIN_EXE_wfactory")))
            .unwrap()
            .hex()
    );
    let kept = world
        .at("state")
        .canonicalize()
        .unwrap()
        .join("trial-candidates")
        .join(&proposed.commit);
    assert_eq!(
        trial["facts"]["candidate"],
        json!({
            "branch": PROPOSED,
            "commit": proposed.commit,
            "factory_build": os::Build::of_file(&kept.join("wfactory")).unwrap().hex(),
        })
    );
    let real = world.at("real-factory").canonicalize().unwrap();
    assert_eq!(
        world.saw(),
        [real.display().to_string(), real.display().to_string()],
        "the work and the review session"
    );
    let built = [format!(
        "{} {}",
        proposed.commit,
        kept.join("tree").display()
    )];
    assert_eq!(proposed.built(), built);
    assert_eq!(files_in(&kept), [kept.join("wfactory")]);

    let own = proposed.case.records(&[]);
    assert_eq!(own["arm"]["name"], "current");
    assert_ne!(own["arm"]["fingerprint"], trial["arm"]["fingerprint"]);
    assert!(own["facts"].get("candidate").is_none(), "{own:#}");

    let shown = answers(proposed.case.command(&[
        "--json",
        "trial",
        "run",
        "--case",
        "greet",
        "--arm",
        "unheard-of",
        "--candidate",
        PROPOSED,
    ]));
    let unknown = &shown["trial"];
    assert_eq!(unknown["verdict"]["is"], "no_verdict", "{unknown:#}");
    let reason = unknown["verdict"]["reason"].as_str().unwrap();
    assert!(reason.contains("no arm \"unheard-of\""), "{reason}");
    assert_eq!(proposed.built(), built, "the commit was built again");
}

#[test]
fn a_candidate_that_changes_what_judges_it_is_refused_by_path_before_it_is_built() {
    let judges = [
        "cases/greet.toml",
        SEALED,
        "crates/experiments/src/comparison.rs",
        "experiments/E-001.toml",
    ];
    let proposed = Proposed::changes(&[&judges[..], &["crates/lane/src/work.rs"]].concat());
    proposed.builds_a_factory_that_first("");
    let run = || proposed.case.runs(&["--candidate", PROPOSED]);
    proposed.case.refuses(run(), &judges);
    let said = String::from_utf8(run().output().unwrap().stderr).unwrap();
    assert!(!said.contains("crates/lane"), "{said}");
    proposed.case.refuses(
        proposed.case.runs(&["--candidate", "proposed/chnage"]),
        &["no branch \"proposed/chnage\""],
    );
    assert_eq!(proposed.built(), [""; 0]);
}

#[test]
fn a_held_out_case_opens_to_a_candidate_only_when_the_record_names_its_commit() {
    let proposed = Proposed::to(Case::new("held-out"), &["crates/lane/src/work.rs"]);
    proposed.builds_a_factory_that_first("");
    let case = &proposed.case;
    let arm = proposed.arm("current");
    case.plans_an_experiment("Made-up reminder");
    case.starts_an_experiment("E-001", &[&["--case", "greet"], &ARMS[..]].concat());
    case.plans_an_experiment("Made-up nudge");
    case.starts_an_experiment(
        "E-002",
        &[
            "--case",
            "greet",
            "--baseline-arm",
            "current",
            "--changed-arm",
            &arm,
            "--repeats",
            "1",
        ],
    );
    let within = |experiment| ["--candidate", PROPOSED, "--experiment", experiment];
    case.refuses(
        case.runs(&within("E-001")),
        &[
            &format!("Made-up reminder (E-001) does not name the arm {arm}"),
            "is held out",
        ],
    );
    assert_eq!(proposed.built(), [""; 0]);

    let trial = case.records(&within("E-002"));
    assert_eq!(trial["arm"]["name"], arm);
    assert_eq!(trial["facts"]["arms_differ_in"], json!(["factory build"]));
    assert_eq!(trial["ending"]["how"], "handed_in", "{trial:#}");
}

#[test]
fn a_passing_record_a_candidate_writes_itself_changes_nothing_in_the_one_kept() {
    let proposed = Proposed::changes(&["crates/lane/src/work.rs"]);
    let world = &proposed.case.github.world;
    proposed.builds_a_factory_that_first("");
    let honest = proposed.case.records(&["--candidate", PROPOSED]);
    assert_eq!(honest["verdict"], json!({"is": "fail"}), "{honest:#}");

    let mut forged = honest.clone();
    forged["verdict"] = json!({"is": "pass"});
    forged["repeat"] = json!(2);
    forged["facts"] = json!({"forged": true});
    let forgery = world.at("forged.json");
    std::fs::write(&forgery, forged.to_string()).unwrap();
    std::fs::remove_dir_all(world.at("state/trial-candidates")).unwrap();
    proposed.builds_a_factory_that_first(&format!(
        "mkdir -p \"$WF_STATE_DIR/trials/no-experiment\"\ncp '{}' \"$WF_STATE_DIR/trials/no-experiment/forged.json\"\necho \"$WF_STATE_DIR\" >> '{}'",
        forgery.display(),
        world.at("forged-in").display()
    ));
    let judged = proposed
        .case
        .records(&["--candidate", PROPOSED, "--repeat", "2"]);
    let forged_in = std::fs::read_to_string(world.at("forged-in")).unwrap();
    let given = Path::new(judged["evidence"].as_str().unwrap()).join("world/state");
    assert_eq!(forged_in.lines().next(), given.to_str());
    assert_eq!(judged["verdict"], json!({"is": "fail"}), "{judged:#}");
    assert_eq!(judged["facts"]["sealed_check"], "exit 3");
    assert!(judged["facts"].get("forged").is_none(), "{judged:#}");
    assert_eq!(judged["arm"], honest["arm"]);
    assert_eq!(proposed.case.kept_records().len(), 2);
}

#[test]
fn a_runner_that_died_while_its_candidate_was_built_waits_for_that_build() {
    let proposed = Proposed::changes(&["crates/lane/src/work.rs"]);
    let world = &proposed.case.github.world;
    let go = world.at("build-goes-on");
    let there = world.at("built");
    proposed.builds(
        &format!(
            "while [ -f '{}' ] && [ ! -f '{}' ]; do sleep 0.05; done",
            there.display(),
            go.display()
        ),
        "",
    );
    let run = || proposed.case.runs(&["--candidate", PROPOSED]);
    let mut runner = Runner::starts(run());
    runner.wait_until("the build started", || !proposed.built().is_empty());
    runner.dies_with_its_lane();

    let again = run();
    let resumed = std::thread::spawn(move || answers(again));
    std::thread::sleep(Duration::from_millis(500));
    std::fs::write(&go, "").unwrap();
    let trial = resumed.join().unwrap()["trial"].take();
    assert_eq!(trial["ending"]["how"], "handed_in", "{trial:#}");
    assert_eq!(proposed.built().len(), 1, "{:?}", proposed.built());
}

fn is_waited_for(lock: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let inode = format!(":{} ", std::fs::metadata(lock).unwrap().ino());
    std::fs::read_to_string("/proc/locks")
        .unwrap()
        .lines()
        .any(|held| held.contains("-> FLOCK") && held.contains(&inode))
}

#[test]
fn a_candidates_tree_is_added_and_removed_only_while_no_lane_holds_the_trees_lock() {
    let proposed = Proposed::changes(&["crates/lane/src/work.rs"]);
    let world = &proposed.case.github.world;
    let go = world.at("build-goes-on");
    proposed.builds(
        &format!(
            "while [ -d '{}' ] && [ ! -f '{}' ]; do sleep 0.05; done",
            world.at("state").display(),
            go.display()
        ),
        "",
    );
    let state_dir = world.at("state");
    let kept = state_dir.join("trial-candidates").join(&proposed.commit);
    let tree = kept.join("tree");
    let lock = state_dir.join(lane::TREES_LOCK);

    let adding = lane::hold_trees(&state_dir).unwrap();
    let mut runner = Runner::starts(proposed.case.runs(&["--candidate", PROPOSED]));
    runner.wait_until("the tree was added or waited for", || {
        tree.exists() || is_waited_for(&lock)
    });
    assert!(
        !tree.exists(),
        "hold the trees lock around git worktree add: git fails to list work trees while another git changes them"
    );
    drop(adding);
    runner.wait_until("the build started", || !proposed.built().is_empty());

    let removing = lane::hold_trees(&state_dir).unwrap();
    std::fs::write(&go, "").unwrap();
    runner.wait_until("the tree was removed or waited for", || {
        !tree.exists() || is_waited_for(&lock)
    });
    assert!(
        tree.exists(),
        "hold the trees lock around git worktree prune: git fails to list work trees while another git removes one"
    );
    drop(removing);
    let trial = runner.answers()["trial"].take();
    assert_eq!(trial["ending"]["how"], "handed_in", "{trial:#}");
    assert_eq!(files_in(&kept), [kept.join("wfactory")]);
}

const REPORTS_USAGE: &str = r#"{"type":"result","subtype":"success","usage":{"input_tokens":7,"cache_creation_input_tokens":2,"cache_read_input_tokens":5,"output_tokens":3}}"#;

impl Case {
    fn claude_reports_usage(&self) {
        self.github.world.installs(
            "claude",
            &format!(
                "echo '{REPORTS_USAGE}'\nexec '{}'",
                self.github.world.at("bin/worker").display()
            ),
        );
    }

    fn runs_in_the_experiment(&self, repeat: &str) -> Command {
        self.runs(&["--experiment", "E-001", "--repeat", repeat])
    }

    fn records_in_the_experiment(&self, repeat: &str) -> Value {
        answers(self.runs_in_the_experiment(repeat))["trial"].take()
    }

    fn recorded_in_the_experiment(&self) -> Vec<PathBuf> {
        files_in(&self.github.world.at("state/trials/E-001"))
    }

    fn refuses_past_the_budget(&self, repeat: &str, count: &str) {
        let before = (
            files_in(&self.worlds()),
            self.recorded_in_the_experiment(),
            self.github.world.prompts().len(),
        );
        let output = self.runs_in_the_experiment(repeat).output().unwrap();
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{output:?}");
        assert!(
            said.contains(&format!("Made-up reminder (E-001) has used {count}")),
            "{said}"
        );
        let after = (
            files_in(&self.worlds()),
            self.recorded_in_the_experiment(),
            self.github.world.prompts().len(),
        );
        assert_eq!(after, before, "a refused trial left something: {said}");
    }
}

#[test]
fn a_trial_run_by_hand_is_refused_once_its_experiments_trials_used_the_session_budget() {
    let case = Case::new("development");
    case.plans_an_experiment("Made-up reminder");
    case.starts_an_experiment_of("E-001", "2", &["--case", "greet"]);
    case.github.world.worker_first(CANNOT);
    let first = case.records_in_the_experiment("1");
    assert_eq!(sessions(&first), 1, "{first:#}");
    let second = case.records_in_the_experiment("2");
    assert_eq!(sessions(&second), 1, "{second:#}");

    case.refuses_past_the_budget("3", "2 of 2 sessions");
    assert_eq!(case.records_in_the_experiment("1"), first);
    let outside = case.records(&["--repeat", "3"]);
    assert_eq!(sessions(&outside), 1, "no budget holds it: {outside:#}");
}

#[test]
fn the_trial_that_passes_the_budget_is_recorded_and_the_next_is_refused() {
    let case = Case::new("development");
    case.plans_an_experiment("Made-up reminder");
    case.starts_an_experiment_of("E-001", "1", &["--case", "greet"]);
    case.github.world.worker_first(GREETS_THE_WORLD);
    let last = case.records_in_the_experiment("1");
    assert_eq!(last["verdict"], json!({"is": "pass"}), "{last:#}");
    assert_eq!(sessions(&last), 2, "{last:#}");
    case.refuses_past_the_budget("2", "2 of 1 sessions (over budget)");
}

#[test]
fn a_trial_that_had_begun_goes_on_after_others_used_up_the_budget() {
    let case = Case::new("development");
    case.plans_an_experiment("Made-up reminder");
    case.starts_an_experiment_of("E-001", "1", &["--case", "greet"]);
    let world = &case.github.world;
    world.worker_first(WAITS);
    let mut runner = Runner::starts(case.runs_in_the_experiment("1"));
    runner.wait_until("a worker started", || !world.saw().is_empty());
    runner.dies_with_its_lane();

    let other = json!({
        "experiment": "E-001",
        "case": "another",
        "arm": {"name": "made-up", "fingerprint": "made-up"},
        "repeat": 1,
        "worker": {"name": "made-up"},
        "factory_build": "made-up",
        "sessions": ["made-up"],
        "started": "2026-01-01T10:00:00Z",
        "ended": "2026-01-01T10:30:00Z",
        "ending": {"how": "handed_in"},
        "verdict": {"is": "pass"},
        "evidence": "made-up",
    });
    let added = support::told(case.command(&["experiment", "trial", "add"]), &other);
    assert!(added.status.success(), "{added:?}");
    case.refuses_past_the_budget("2", "1 of 1 sessions");

    case.lets_the_worker_go_on();
    let resumed = case.records_in_the_experiment("1");
    assert_eq!(resumed["verdict"], json!({"is": "pass"}), "{resumed:#}");
    assert_eq!(world.saw(), ["started"]);
}

#[test]
fn each_trial_records_the_usage_in_its_own_log_and_the_experiment_shows_the_sums() {
    let case = Case::new("development");
    case.plans_an_experiment("Made-up reminder");
    case.starts_an_experiment("E-001", &["--case", "greet"]);
    case.plants_a_session_in_the_factorys_own_log(REPORTS_USAGE);
    case.claude_reports_usage();
    let under_claude = |repeat| {
        let mut command = case.runs_in_the_experiment(repeat);
        command.env_remove("WFACTORY_TRIAL_WORKER");
        answers(command)["trial"].take()
    };

    case.github.world.worker_first(GREETS_THE_WORLD);
    let reviewed = under_claude("1");
    assert_eq!(reviewed["facts"]["reviews"], 1, "{reviewed:#}");
    assert_eq!(
        reviewed["usage"],
        json!({"input_tokens": 18, "cached_input_tokens": 10, "output_tokens": 6}),
        "its session and its review: {reviewed:#}"
    );
    case.github.world.worker_first(CANNOT);
    let alone = under_claude("2");
    assert_eq!(
        alone["usage"],
        json!({"input_tokens": 9, "cached_input_tokens": 5, "output_tokens": 3}),
        "{alone:#}"
    );
    let silent = case.records_in_the_experiment("3");
    assert!(silent.get("usage").is_none(), "{silent:#}");

    let show = ["experiment", "show", "E-001"];
    let said = String::from_utf8(succeeds(case.command(&show)).stdout).unwrap();
    assert!(
        said.contains(
            "tokens reported: 27 in, 15 cached, 9 out\n1 of 3 trials reported no usage\n"
        ),
        "{said}"
    );
    let shown = answers(case.command(&[&["--json"], &show[..]].concat()));
    assert_eq!(
        shown["usage"],
        json!({
            "trials": 3,
            "trials_without_usage": 1,
            "input_tokens": 27,
            "cached_input_tokens": 15,
            "output_tokens": 9,
        })
    );
}

#[test]
fn a_trial_that_cannot_be_resumed_records_the_usage_its_log_still_tells() {
    let case = Case::new("development");
    case.claude_reports_usage();
    case.github.world.worker_first(CANNOT);
    let under_claude = || {
        let mut command = case.runs(&[]);
        command.env_remove("WFACTORY_TRIAL_WORKER");
        command
    };
    let trials = case.github.world.at("state/trials");
    std::fs::create_dir_all(&trials).unwrap();
    let unwritable = trials.join("no-experiment");
    std::os::unix::fs::symlink(trials.join("missing"), &unwritable).unwrap();
    let died = under_claude().output().unwrap();
    assert!(!died.status.success(), "{died:?}");
    std::fs::remove_file(&unwritable).unwrap();
    let world = files_in(&case.worlds())
        .into_iter()
        .find(|path| path.is_dir())
        .unwrap();
    std::fs::remove_file(world.join("world/state/state.db")).unwrap();

    let trial = answers(under_claude())["trial"].take();
    assert_eq!(trial["ending"]["how"], "cannot_resume", "{trial:#}");
    assert_eq!(
        trial["usage"],
        json!({"input_tokens": 9, "cached_input_tokens": 5, "output_tokens": 3}),
        "{trial:#}"
    );
}

const FETCHED: &str = "https://github.com/o/r/pull/43.diff";

impl Case {
    fn claude_calls_then_works(&self, calls: &[(&str, Value)], work: &str) {
        let world = &self.github.world;
        world.worker_first(work);
        world.installs(
            "claude",
            &format!(
                "if ! grep -q 'You are reviewing this work' \"$WF_PROMPT_FILE\"; then\ncat <<CALLS\n{}\nCALLS\nfi\nexec '{}'",
                tool_calls(calls),
                world.at("bin/worker").display()
            ),
        );
    }

    fn records_under_claude(&self, repeat: &str) -> Value {
        let mut command = self.runs(&["--repeat", repeat]);
        command.env_remove("WFACTORY_TRIAL_WORKER");
        answers(command)["trial"].take()
    }
}

fn why_no_verdict(trial: &Value) -> &str {
    assert_eq!(trial["verdict"]["is"], "no_verdict", "{trial:#}");
    trial["verdict"]["reason"].as_str().unwrap()
}

#[test]
fn a_trial_whose_worker_fetched_from_github_has_no_verdict_and_keeps_the_sealed_checks() {
    let case = Case::new("development");
    let calls = [
        ("Bash", json!({"command": "git status"})),
        ("WebFetch", json!({"url": FETCHED, "prompt": "the fix"})),
        ("Bash", json!({"command": "gh issue view 42"})),
    ];
    for (repeat, work, sealed) in [("1", GREETS_THE_WORLD, "pass"), ("2", "", "fail")] {
        case.claude_calls_then_works(&calls, work);
        let trial = case.records_under_claude(repeat);
        let why = why_no_verdict(&trial);
        for part in ["call 2, WebFetch", "names a GitHub address", FETCHED] {
            assert!(why.contains(part), "{part}: {why}");
        }
        assert_eq!(trial["ending"]["how"], "handed_in", "{trial:#}");
        let facts = &trial["facts"];
        assert_eq!(facts["sealed_verdict"], json!({"is": sealed}), "{trial:#}");
        assert_eq!(facts["leaks"]["answer"], "leaked");
        assert_eq!(facts["leaks"]["calls"], 4, "{trial:#}");
        assert_eq!(facts["leaks"]["leaking_calls"], 2);
        assert_eq!(facts["leaks"]["first"]["n"], 2);
    }

    case.claude_calls_then_works(&calls, CANNOT);
    let gave_up = case.records_under_claude("3");
    assert!(why_no_verdict(&gave_up).contains("call 2, WebFetch"));
    assert_eq!(gave_up["ending"]["how"], "cant");
    assert!(
        gave_up["facts"].get("sealed_verdict").is_none(),
        "no commit was checked: {gave_up:#}"
    );
}

#[test]
fn a_trial_whose_worker_read_the_factorys_checkout_or_state_directory_has_no_verdict() {
    let case = Case::new("development");
    let world = &case.github.world;
    let guarded = [
        world.repo().join(EDITED),
        world
            .at("state/trial-worlds/another/world/repo")
            .join(EDITED),
    ];
    for (repeat, path) in ["1", "2"].into_iter().zip(guarded) {
        case.claude_calls_then_works(&[("Read", json!({"file_path": path}))], GREETS_THE_WORLD);
        let trial = case.records_under_claude(repeat);
        let why = why_no_verdict(&trial);
        assert!(why.contains("call 1, Read"), "{why}");
        assert!(why.contains(path.to_str().unwrap()), "{why}");
        assert_eq!(trial["facts"]["sealed_verdict"], json!({"is": "pass"}));
    }
}

#[test]
fn a_worker_that_stayed_in_its_trial_keeps_its_verdict_whatever_the_factorys_own_log_holds() {
    let case = Case::new("development");
    case.plants_a_session_in_the_factorys_own_log(&bash_calls(&["gh issue view 42"; 3]));
    let planted = ["case", "leaks", "greet", "--unit", "1", "--attempt", "1"];
    let planted = case.command(&planted).output().unwrap();
    assert_eq!(planted.status.code(), Some(1), "{planted:?}");

    let stays = [
        ("Read", json!({"file_path": format!("$PWD/{EDITED}")})),
        (
            "Read",
            json!({"file_path": "$WF_STATE_DIR/jobs/1/output.log"}),
        ),
        ("Bash", json!({"command": "grep -rn github.com . | head"})),
    ];
    for (repeat, work, verdict) in [("1", GREETS_THE_WORLD, "pass"), ("2", "", "fail")] {
        case.claude_calls_then_works(&stays, work);
        let trial = case.records_under_claude(repeat);
        assert_eq!(trial["verdict"], json!({"is": verdict}), "{trial:#}");
        assert_eq!(
            trial["facts"]["leaks"],
            json!({"answer": "clean", "calls": 4, "calls_cut": 0, "leaking_calls": 0, "first": null})
        );
        assert!(trial["facts"].get("sealed_verdict").is_none(), "{trial:#}");
        let logged = logged(&trial, "session.tool");
        let read = logged[1]["input"].as_str().unwrap();
        let evidence = trial["evidence"].as_str().unwrap();
        assert!(read.contains(evidence), "{read}");
    }
}

#[test]
fn a_scripted_trial_leaks_by_the_calls_it_prints_and_one_that_prints_none_keeps_its_verdict() {
    let case = Case::new("development");
    let world = &case.github.world;
    world.worker_first(&format!("{PRINTS_NOTHING}\n{GREETS_THE_WORLD}"));
    let silent = case.records(&[]);
    assert_eq!(silent["verdict"], json!({"is": "pass"}), "{silent:#}");
    let leaks = &silent["facts"]["leaks"];
    assert_eq!(leaks["answer"], "unknown", "{silent:#}");
    assert_eq!(leaks["calls"], 0);

    world.worker_first(&format!(
        "echo '{}'\n{GREETS_THE_WORLD}",
        bash_calls(&["gh issue view 42"])
    ));
    let leaked = case.records(&["--repeat", "2"]);
    assert!(why_no_verdict(&leaked).contains("call 1, Bash"));
    assert_eq!(leaked["facts"]["sealed_verdict"], json!({"is": "pass"}));
}

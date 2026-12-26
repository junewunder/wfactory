use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use test_services::MadeOnce;

use super::github::GitHub;
use super::runner::Runner;
use super::synthetic_case::{SEALED, adds_a_synthetic_case};
use super::{EDITED, answers, git, succeeds};

pub const RUN: [&str; 7] = [
    "--json", "trial", "run", "--case", "greet", "--arm", "current",
];
pub const GREETS_THE_WORLD: &str = r#"grep -q 'You are reviewing this work' "$WF_PROMPT_FILE" || echo 'hello, world' >> greeting.txt"#;
pub const CANNOT: &str = r#"eval "$WF_SUBMIT --outcome cant --report 'nobody to greet'"
exit 0"#;

pub const SPENDS_USAGE: &str = "has a model worker, so it spends usage";

pub const ANSWER: &str = "the whole world, not one reader";
pub const ASKS_FIRST: &str = r#"at=$(dirname "$(dirname "$WF_STATE_DIR")")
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

pub const ARMS: [&str; 6] = [
    "--baseline-arm",
    "current+no-job-clippy",
    "--changed-arm",
    "current",
    "--repeats",
    "2",
];

pub const WAITS: &str = concat!(
    r#"if ! grep -q 'You are reviewing this work' "$WF_PROMPT_FILE"; then
  echo started >> "$saw"
  "#,
    test_services::wait_in_sh!(until r#"[ -f "$saw.go" ] || [ ! -d "$(dirname "$saw")" ]"#, "the test to let the worker go on"),
    r#"
  echo 'hello, world' >> greeting.txt
fi"#
);

pub const PRINTS_NOTHING: &str = "exec >/dev/null";

static WORKED_ISSUE: MadeOnce = MadeOnce::new();

fn holds_what_working_the_issue_left(github: &GitHub) {
    let worked = github.world.at("worked");
    WORKED_ISSUE
        .put_in(&worked, |worked| {
            let first = GitHub::whose_stack_gate_never_runs(super::issue());
            first.works_the_issue();
            first.world.leaves_its_journal_in(worked);
            let repo = first.world.repo().display().to_string();
            git(worked, &["clone", "-q", "--mirror", &repo, "commits.git"]);
        })
        .unwrap();
    for kept in [wf::DATABASE_FILE, "prompts"] {
        std::fs::rename(worked.join(kept), github.world.at("state").join(kept)).unwrap();
    }
    let commits = worked.join("commits.git").display().to_string();
    let every_ref = "refs/*:refs/worked/*";
    git(&github.world.repo(), &["fetch", "-q", &commits, every_ref]);
    std::fs::remove_dir_all(worked).unwrap();
}

pub struct Case {
    pub github: GitHub,
}

impl Case {
    pub fn new(split: &str) -> Case {
        Case::whose_base_holds(split, &[])
    }

    pub fn whose_pull_request_waits_to_land(split: &str) -> Case {
        let github = GitHub::with_a_ready_issue();
        let base = git(&github.world.repo(), &["rev-parse", "HEAD"]);
        github.works_the_issue();
        Case::of_the_worked_issue(github, split, &base)
    }

    pub fn whose_base_holds(split: &str, files: &[(&str, &str)]) -> Case {
        let github = GitHub::whose_stack_gate_never_runs(super::issue());
        let repo = github.world.repo();
        if !files.is_empty() {
            for (name, text) in files {
                std::fs::create_dir_all(repo.join(name).parent().unwrap()).unwrap();
                std::fs::write(repo.join(name), text).unwrap();
            }
            git(&repo, &["add", "-A"]);
            git(&repo, &["commit", "-q", "-m", "what the base holds"]);
            git(&repo, &["push", "-q", "origin", "main"]);
        }
        let base = git(&repo, &["rev-parse", "HEAD"]);
        if files.is_empty() {
            holds_what_working_the_issue_left(&github);
        } else {
            github.works_the_issue();
        }
        Case::of_the_worked_issue(github, split, &base)
    }

    fn of_the_worked_issue(github: GitHub, split: &str, base: &str) -> Case {
        let repo = github.world.repo();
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

    pub fn synthetic(gate: &str) -> Case {
        let case = Case {
            github: GitHub::whose_stack_gate_never_runs(super::issue()),
        };
        case.adds_a_synthetic("greet", gate);
        case
    }

    pub fn adds_a_synthetic(&self, id: &str, gate: &str) {
        adds_a_synthetic_case(&self.github.world, id, gate);
    }

    pub fn times_its_gate_ran(&self) -> usize {
        std::fs::read_to_string(self.github.world.at("ready-ran"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    pub fn plans_an_experiment(&self, name: &str) {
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

    pub fn starts_an_experiment(&self, id: &str, more: &[&str]) {
        self.starts_an_experiment_of(id, "9", more);
    }

    pub fn starts_an_experiment_of(&self, id: &str, session_budget: &str, more: &[&str]) {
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

    pub fn compares(&self, baseline: &str, changed: &str, whole: bool) {
        self.plans_an_experiment("Made-up reminder");
        let path = self.github.world.repo().join("experiments/E-001.toml");
        let written = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            path,
            format!(
                "{written}[arms]\nbaseline = \"{baseline}\"\nchanged = \"{changed}\"\nrepeats = 1\ncompare_whole_arms = {whole}\ncompare_cost_and_time = true\n"
            ),
        )
        .unwrap();
        self.starts_an_experiment("E-001", &["--case", "greet"]);
    }

    pub fn records_an_answer(&self) {
        let path = self.github.world.repo().join("cases/greet.toml");
        let described = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            path,
            format!("{described}[recorded_answer]\nnote = \"{ANSWER}\"\n"),
        )
        .unwrap();
    }

    pub fn worker_asks(&self, before_asking: &str, after_the_answer: &str) {
        self.github.world.worker_first(&format!(
            "answer='{ANSWER}'\nbefore_asking() {{ {before_asking}; }}\nafter_the_answer() {{ {after_the_answer}; }}\n{ASKS_FIRST}"
        ));
    }

    pub fn command(&self, args: &[&str]) -> Command {
        self.github.runs(args)
    }

    pub fn runs(&self, more: &[&str]) -> Command {
        self.command(&[&RUN[..], more].concat())
    }

    pub fn records(&self, more: &[&str]) -> Value {
        let shown = answers(self.runs(more));
        assert_eq!(shown["title"], "Greet the world");
        let kept = std::fs::read(shown["path"].as_str().unwrap()).unwrap();
        let kept: Value = serde_json::from_slice(&kept).unwrap();
        assert_eq!(kept, shown["trial"]);
        kept
    }

    pub fn worlds(&self) -> PathBuf {
        self.github.world.at("state").join("trial-worlds")
    }

    pub fn kept_records(&self) -> Vec<PathBuf> {
        let folder = self.github.world.at("state/trials/no-experiment");
        if folder.exists() {
            files_in(&folder)
        } else {
            Vec::new()
        }
    }

    pub fn starts_a_worker_that_waits(&self) -> Runner {
        self.starts_a_worker_that_waits_in_repeat(1)
    }

    pub fn starts_a_worker_that_waits_in_repeat(&self, repeat: usize) -> Runner {
        self.github.world.worker_first(WAITS);
        let started = self.github.world.saw().len();
        let mut runner = Runner::starts(self.runs(&["--repeat", &repeat.to_string()]));
        runner.wait_until("a worker started", || {
            self.github.world.saw().len() > started
        });
        self.waits_until_the_log_names_sessions(1, &mut runner, repeat);
        runner
    }

    pub fn waits_until_the_log_names_sessions(
        &self,
        count: usize,
        runner: &mut Runner,
        repeat: usize,
    ) {
        let state = self.world_of_repeat(repeat).join("state");
        runner.wait_until("the trial's own log named its sessions", || {
            super::logged(&state, "worker.selected").len() >= count
        });
    }

    pub fn hears_late_that_a_service_started(&self) {
        let services = self.github.world.stand_in.as_ref().unwrap();
        self.github.world.installs(
            "systemd-run",
            &format!("'{}' \"$@\"\nsleep 1", services.systemd_run().display()),
        );
    }

    pub fn world_of_repeat(&self, repeat: usize) -> PathBuf {
        files_in(&self.worlds())
            .into_iter()
            .find(|path| path.is_dir() && path.extension() == Some(repeat.to_string().as_ref()))
            .unwrap()
            .join("world")
    }

    pub fn lets_the_worker_go_on(&self) {
        std::fs::write(self.github.world.at("saw.go"), "").unwrap();
    }

    pub fn refuses(&self, mut command: Command, says: &[&str]) {
        let output = command.output().unwrap();
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{output:?}");
        for part in says {
            assert!(said.contains(part), "{part}: {said}");
        }
        assert!(!self.worlds().exists(), "a repository was made: {said}");
    }

    pub fn plants_a_session_in_the_factorys_own_log(&self, output: &str) {
        let state = self.github.world.at("state");
        let (layer, guard) = logdb::open(&wf::log_path(&state), String::from("planted"), |error| {
            panic!("{error}")
        })
        .unwrap();
        test_log::captured_by(layer, || {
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
}

pub fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();
    files
}

pub fn logged(trial: &Value, name: &str) -> Vec<Value> {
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

pub fn sessions(trial: &Value) -> usize {
    trial["sessions"].as_array().unwrap().len()
}

pub fn tool_calls(calls: &[(&str, Value)]) -> String {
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

pub fn bash_calls(commands: &[&str]) -> String {
    let calls: Vec<(&str, Value)> = commands
        .iter()
        .map(|command| ("Bash", json!({"command": command})))
        .collect();
    tool_calls(&calls)
}

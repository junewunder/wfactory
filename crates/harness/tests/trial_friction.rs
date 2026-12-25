#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::process::Command;

use serde_json::{Value, json};
use support::runner::Runner;
use support::trial_case::{Case, PRINTS_NOTHING, bash_calls, files_in, logged, sessions};
use support::{EDITED, answers, succeeds};

const FRICTION: &str = "detour:jobs-directory-search";
const SEARCHES_JOBS: &str = "ls $WF_STATE_DIR/jobs";
const CALLS_BESIDE_THE_WORKERS_OWN_EDIT: usize = 9;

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
        test_services::wait_in_sh!(until r#"[ -f "$saw.go" ] || [ ! -d "$(dirname "$saw")" ]"#, "the test to let the worker go on"),
    );
    case.claude_calls_ten_tools(3);
    let mut runner = Runner::starts(case.claude_under("current"));
    runner.wait_until("the answered session started", || {
        case.github.world.saw().len() == 2
    });
    case.waits_until_the_log_names_sessions(2, &mut runner, 1);
    runner.dies_with_its_lane();
    let world = files_in(&case.worlds())
        .into_iter()
        .find(|path| path.is_dir())
        .unwrap();
    std::fs::remove_file(world.join("world/bin/ssh")).unwrap();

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

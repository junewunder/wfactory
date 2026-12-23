#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;

use serde_json::{Value, json};
use support::github::GitHub;
use support::synthetic_case::{READY_GATE, adds_a_synthetic_case};
use support::{EDITED, answers, git, succeeds};
use tracing_subscriber::layer::SubscriberExt;

const LOOKUP: &str = "just find-greeting";
const LOOKUPS_IN_EACH_SESSION: usize = 3;
const FIXTURE_SESSIONS: [(i64, i64); 4] = [(1, 901), (1, 902), (2, 903), (2, 904)];
const WITHOUT_THE_JOB: &str = "current+no-job-build";
const WITH_THE_JOB: &str = "current";
const SESSIONS_IN_A_TRIAL: usize = 2;
const LEARNED: &str =
    "Offering the build job left the lookup as frequent: each case repeated it under both arms.";

fn lookups() -> String {
    let lookup = json!({"type": "assistant", "message": {"content": [
        {"type": "tool_use", "name": "Bash", "input": {"command": LOOKUP}}
    ]}});
    vec![lookup.to_string(); LOOKUPS_IN_EACH_SESSION].join("\n")
}

struct Rehearsal {
    github: GitHub,
    cases: Vec<String>,
    friction: String,
}

impl Rehearsal {
    fn on(cases: usize) -> Rehearsal {
        let github = GitHub::with_a_ready_issue();
        logs_sessions_that_repeat_the_lookup(&github.world.at("state"));
        let cases: Vec<String> = (1..=cases).map(|n| format!("greet-{n}")).collect();
        for case in &cases {
            adds_a_synthetic_case(&github.world, case, READY_GATE);
        }
        github.world.workers_edit_by(&format!(
            "cat <<'CALLS'\n{}\nCALLS\necho 'hello, world' >> {EDITED}",
            lookups()
        ));
        let listed = answers(github.runs(&["--json", "friction", "list"]));
        let most_widespread = &listed["friction"][0];
        assert_eq!(most_widespread["title"], LOOKUP, "{listed:#}");
        let friction = most_widespread["name"].as_str().unwrap().to_owned();
        Rehearsal {
            github,
            cases,
            friction,
        }
    }

    fn json(&self, args: &[&str]) -> Value {
        answers(self.github.runs(&[&["--json"], args].concat()))
    }

    fn opens_the_experiment_from_the_friction(&self) {
        let opened = self.json(&[
            "experiment",
            "new",
            "--name",
            "Offer the build as a job",
            "--goal",
            "#12",
            "--from-friction",
            &self.friction,
        ]);
        let baseline = opened["baseline"].as_str().unwrap();
        let counted = format!("{} in 4 of 4 judged sessions across 2 units", self.friction);
        assert!(baseline.starts_with(&counted), "{opened:#}");
    }

    fn starts_it_with_two_arms_that_differ_in_one_job(&self) {
        let budget = (2 * self.cases.len() * SESSIONS_IN_A_TRIAL).to_string();
        let mut start = vec![
            "experiment",
            "start",
            "E-001",
            "--change",
            "the build is offered as a job",
            "--session-budget",
            &budget,
            "--stop-rule",
            "Stop once every case has run once under each arm.",
            "--baseline-arm",
            WITHOUT_THE_JOB,
            "--changed-arm",
            WITH_THE_JOB,
            "--repeats",
            "1",
        ];
        for case in &self.cases {
            start.extend(["--case", case]);
        }
        assert_eq!(self.json(&start)["status"], "running");
    }

    fn lands_what_the_commands_wrote(&self) {
        let repo = self.github.world.repo();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "an experiment to run"]);
        git(&repo, &["push", "-q", "origin", "main"]);
    }

    fn has_the_factory_run_it(&self) {
        self.github.shows_an_experiment_issue(&["wf-experiment"]);
        let admitted = self.github.admits_experiments();
        assert!(admitted.status.success(), "{admitted:?}");
        let lane = ["lane", "--name", "e", "--kind", "experiments"];
        succeeds(self.github.runs(&[&lane[..], &["--until-empty"]].concat()));
        let units = self.json(&["tracker", "list"]);
        let worked = units
            .as_array()
            .unwrap()
            .iter()
            .find(|unit| unit["kind"] == "experiment")
            .unwrap_or_else(|| panic!("no unit works the experiment: {units:#}"));
        let shown = self.json(&["tracker", "show", &worked["id"].to_string()]);
        assert_eq!(shown["unit"]["state"], "done", "{shown:#}");
    }

    fn runs_the_paired_trials(&self) {
        self.opens_the_experiment_from_the_friction();
        self.starts_it_with_two_arms_that_differ_in_one_job();
        self.lands_what_the_commands_wrote();
        self.has_the_factory_run_it();
        self.found_the_lookup_as_often_under_both_arms();
    }

    fn found_the_lookup_as_often_under_both_arms(&self) {
        let compared = self.json(&["experiment", "compare", "E-001"]);
        let cases = compared["cases"].as_array().unwrap();
        assert_eq!(cases.len(), self.cases.len(), "{compared:#}");
        let the_lookups_and_one_edit = json!([{
            "friction_calls": LOOKUPS_IN_EACH_SESSION,
            "worker_calls": LOOKUPS_IN_EACH_SESSION + 1,
        }]);
        for case in cases {
            assert_eq!(case["answer"], "both_pass", "{compared:#}");
            for arm in ["baseline", "changed"] {
                assert_eq!(
                    case["friction"][arm], the_lookups_and_one_edit,
                    "an unknown count would recommend a discard as well: {case:#}"
                );
            }
        }
    }

    fn drafts_a_finding(&self) -> Value {
        let finding = self.json(&["experiment", "finding", "E-001"]);
        let path = finding["path"].as_str().unwrap();
        assert_eq!(
            finding["draft"].as_str().unwrap(),
            std::fs::read_to_string(path).unwrap()
        );
        finding
    }
}

fn logs_sessions_that_repeat_the_lookup(state: &Path) {
    for title in ["Greet the reader", "Greet the writer"] {
        wf::add_unit(state, title, "", "issue").unwrap();
    }
    let (layer, guard) = logdb::open(&wf::log_path(state), String::from("fixture"), |error| {
        panic!("{error}")
    })
    .unwrap();
    tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
        for (unit, job) in FIXTURE_SESSIONS {
            lane::log_session_ended(&lane::SessionEnded {
                unit: tracker::UnitId(unit),
                attempt: 1,
                effect: job,
                job: jobs::JobId(job),
                workspace: Path::new("/w"),
                submit_command: &[],
                said: &lane::Said::Silent,
                transcript: &lane::parse_stream_json(&lookups()),
            });
        }
    });
    drop(guard);
}

#[test]
fn one_case_goes_from_the_friction_to_a_finding_with_too_few_cases_to_say() {
    let rehearsal = Rehearsal::on(1);
    rehearsal.runs_the_paired_trials();
    let compared = rehearsal.github.runs(&["experiment", "compare", "E-001"]);
    let compared = String::from_utf8(succeeds(compared).stdout).unwrap();
    assert!(
        compared.contains("too few cases to say: 1 clean, and it takes at least 5"),
        "{compared}"
    );
    let finding = rehearsal.drafts_a_finding();
    assert_eq!(finding["recommendation"], "revise", "{finding:#}");
}

#[test]
#[ignore = "runs twelve trials: start the job rehearse_discard"]
fn a_change_that_leaves_the_friction_as_it_was_is_discarded_and_closed_as_refuted() {
    let rehearsal = Rehearsal::on(6);
    rehearsal.runs_the_paired_trials();
    let finding = rehearsal.drafts_a_finding();
    assert_eq!(finding["recommendation"], "discard", "{finding:#}");
    rehearsal.json(&[
        "experiment",
        "close",
        "E-001",
        "--outcome",
        "refuted",
        "--learned",
        LEARNED,
        "--uncertain",
        "A script stood in for the model.",
        "--next",
        "Offer the lookup itself as a job.",
    ]);
    let closed = rehearsal.json(&["experiment", "show", "E-001"]);
    assert_eq!(closed["status"], "closed", "{closed:#}");
    assert_eq!(closed["outcome"], "refuted", "{closed:#}");
    assert_eq!(closed["learned"], json!([LEARNED]), "{closed:#}");
    assert_eq!(closed["friction"], rehearsal.friction.as_str());
}

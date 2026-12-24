#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;
use std::process::Command;

use experiments::FEWEST_JUDGED_SESSIONS;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use support::github::GitHub;
use support::synthetic_case::{READY_GATE, adds_a_synthetic_case};
use support::{EDITED, answers, git, logged, succeeds};
use tracing_subscriber::layer::SubscriberExt;

const LOOKUP: &str = "just find-greeting";
const LOOKUPS_IN_EACH_SESSION: usize = 3;
const UNITS_IN_THE_FIXTURE: [&str; 2] = ["Greet the reader", "Greet the writer"];
const FIRST_FIXTURE_JOB: i64 = 900;
const WITHOUT_THE_JOB: &str = "current+no-job-build";
const WITH_THE_JOB: &str = "current";
const SESSIONS_IN_A_TRIAL: usize = 2;
const LEFT_AS_IT_WAS: &str =
    "Offering the build job left the lookup as frequent: each case repeated it under both arms.";
const ENDED: &str =
    "Offering the build job ended the lookup: no case repeated it under the changed arm.";
const LISTS_ITS_TOOLS: &str = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
const NAMES_THE_BUILD_JOB: &str = r#""build""#;
const OFFERED_JOBS: &str = "offered-jobs.txt";
const LOOK_BACK: [&str; 3] = ["schedule", "run", "look-back-at-adoptions"];
const A_FEW_SESSIONS: usize = 3;
const ANOTHER_LOOKUP: &str = "just find-reader";
const EXPERIMENTS_LANE: [&str; 6] = [
    "lane",
    "--name",
    "e",
    "--kind",
    "experiments",
    "--until-empty",
];

#[allow(
    clippy::disallowed_methods,
    reason = "a session belongs to the arm logged before it started, and the log reads its own clock"
)]
fn now_millis() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

fn calls(command: &str) -> String {
    let call = json!({"type": "assistant", "message": {"content": [
        {"type": "tool_use", "name": "Bash", "input": {"command": command}}
    ]}});
    vec![call.to_string(); LOOKUPS_IN_EACH_SESSION].join("\n")
}

#[derive(Clone, Copy)]
enum StandIn {
    RepeatsTheLookup,
    StopsWhenTheJobIsOffered,
}

impl StandIn {
    fn script(self) -> String {
        let unless_offered = match self {
            StandIn::RepeatsTheLookup => String::from("true"),
            StandIn::StopsWhenTheJobIsOffered => {
                format!(
                    "offered=$(echo '{LISTS_ITS_TOOLS}' | '{}' mcp)\n! echo \"$offered\" | grep -qF '{NAMES_THE_BUILD_JOB}'",
                    env!("CARGO_BIN_EXE_wfactory")
                )
            }
        };
        format!(
            "if {unless_offered}; then\ncat <<'CALLS'\n{}\nCALLS\nfi\necho 'hello, world' >> {EDITED}",
            calls(LOOKUP)
        )
    }
}

struct Rehearsal {
    github: GitHub,
    cases: Vec<String>,
    friction: String,
}

impl Rehearsal {
    fn on(cases: usize, stand_in: StandIn) -> Rehearsal {
        let github = GitHub::with_a_ready_issue();
        let without_the_job = fingerprint(&github, WITHOUT_THE_JOB);
        for title in UNITS_IN_THE_FIXTURE {
            let sessions = FEWEST_JUDGED_SESSIONS / UNITS_IN_THE_FIXTURE.len();
            let state = github.world.at("state");
            logs_sessions_of_a_unit(&state, title, &without_the_job, &vec![LOOKUP; sessions]);
        }
        let cases: Vec<String> = (1..=cases).map(|n| format!("greet-{n}")).collect();
        for case in &cases {
            adds_a_synthetic_case(&github.world, case, READY_GATE);
        }
        github.world.workers_edit_by(&stand_in.script());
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
        let counted = format!(
            "{} in {FEWEST_JUDGED_SESSIONS} of {FEWEST_JUDGED_SESSIONS} judged sessions across {} units",
            self.friction,
            UNITS_IN_THE_FIXTURE.len()
        );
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
        succeeds(self.github.runs(&EXPERIMENTS_LANE));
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
    }

    fn found_the_lookup_in_each_case(&self, baseline: usize, changed: usize) {
        let compared = self.json(&["experiment", "compare", "E-001"]);
        let cases = compared["cases"].as_array().unwrap();
        assert_eq!(cases.len(), self.cases.len(), "{compared:#}");
        let lookups_and_one_edit =
            |lookups| json!([{ "friction_calls": lookups, "worker_calls": lookups + 1 }]);
        for case in cases {
            assert_eq!(case["answer"], "both_pass", "{compared:#}");
            for (arm, lookups) in [("baseline", baseline), ("changed", changed)] {
                assert_eq!(
                    case["friction"][arm],
                    lookups_and_one_edit(lookups),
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

    fn closes_as(&self, outcome: &str, learned: &str, next: &str) {
        self.json(&[
            "experiment",
            "close",
            "E-001",
            "--outcome",
            outcome,
            "--learned",
            learned,
            "--uncertain",
            "A script stood in for the model.",
            "--next",
            next,
        ]);
        let closed = self.json(&["experiment", "show", "E-001"]);
        assert_eq!(closed["status"], "closed", "{closed:#}");
        assert_eq!(closed["outcome"], outcome, "{closed:#}");
        assert_eq!(closed["learned"], json!([learned]), "{closed:#}");
        assert_eq!(closed["friction"], self.friction.as_str());
    }

    fn offers_the_job_by_default_from_now_on(&self) {
        std::fs::write(self.github.world.repo().join(OFFERED_JOBS), "build\n").unwrap();
    }

    fn adopts(&self) -> Command {
        self.github.runs(&[
            "--json",
            "experiment",
            "adopt",
            "--title",
            "Offer the build as a job",
            "--scope",
            &format!("{OFFERED_JOBS}=build"),
            "--replaces",
            "Nothing: the build was not offered.",
            "--evidence",
            "E-001",
            "--reopen-when",
            "The lookup comes back.",
            "--arm-before",
            &fingerprint(&self.github, WITHOUT_THE_JOB),
            "--arm-after",
            &fingerprint(&self.github, WITH_THE_JOB),
        ])
    }

    fn adopts_only_once_it_is_closed_as_supported(&self) {
        self.offers_the_job_by_default_from_now_on();
        let refused = self.adopts().output().unwrap();
        assert!(!refused.status.success(), "{refused:?}");
        let why = String::from_utf8(refused.stderr).unwrap();
        assert!(
            why.contains("adopt once this one has such an outcome"),
            "{why}"
        );
        assert_eq!(self.json(&["experiment", "adoptions"]), json!([]));

        self.closes_as("supported", ENDED, "Look back once sessions have run.");
        let adopted = answers(self.adopts());
        assert_eq!(adopted["id"], "A-001", "{adopted:#}");
        assert_eq!(
            adopted["default_arm"],
            json!({
                "fingerprint_before": fingerprint(&self.github, WITHOUT_THE_JOB),
                "fingerprint_after": fingerprint(&self.github, WITH_THE_JOB),
            })
        );
    }

    fn logs_sessions_after_the_adoption(&self, title: &str, commands: &[&str]) {
        let with_the_job = fingerprint(&self.github, WITH_THE_JOB);
        let state = self.github.world.at("state");
        logs_sessions_of_a_unit(&state, title, &with_the_job, commands);
    }

    fn looks_back(&self) -> Value {
        succeeds(self.github.runs(&LOOK_BACK));
        let adoptions = self.json(&["experiment", "adoptions"]);
        let [look] = &adoptions[0]["look_backs"].as_array().unwrap()[..] else {
            panic!("not one look back at the one friction: {adoptions:#}");
        };
        assert_eq!(look["friction"], self.friction.as_str(), "{look:#}");
        look.clone()
    }

    fn follows_up_with_three_answers(&self) {
        let not_yet = self.looks_back();
        assert_eq!(not_yet["answer"], "not_active_yet", "{not_yet:#}");

        let mut commands = vec!["git status"; A_FEW_SESSIONS];
        commands[0] = LOOKUP;
        self.logs_sessions_after_the_adoption("Greet the editor", &commands);
        let too_few = self.looks_back();
        assert_eq!(too_few["answer"], "too_few_sessions", "{too_few:#}");
        assert_eq!(too_few["after"]["judged"], A_FEW_SESSIONS, "{too_few:#}");
        assert_eq!(too_few["recorded_at"], Value::Null, "{too_few:#}");

        let the_rest = vec!["git status"; FEWEST_JUDGED_SESSIONS - A_FEW_SESSIONS];
        self.logs_sessions_after_the_adoption("Greet the printer", &the_rest);
        let compared = self.looks_back();
        assert_eq!(compared["answer"], "compared", "{compared:#}");
        for (side, matching) in [("before", FEWEST_JUDGED_SESSIONS), ("after", 1)] {
            assert_eq!(compared[side]["judged"], FEWEST_JUDGED_SESSIONS);
            assert_eq!(compared[side]["matching"], matching, "{compared:#}");
        }
        let rate = |side: &str| compared[side]["rate"].as_f64().unwrap();
        assert!(rate("after") < rate("before"), "{compared:#}");
        assert!(compared["recorded_at"].is_string(), "{compared:#}");
    }
}

fn fingerprint(github: &GitHub, arm: &str) -> String {
    let shown = answers(github.runs(&["--json", "arm", "show", arm]));
    shown["fingerprint"].as_str().unwrap().to_owned()
}

fn logs_sessions_of_a_unit(state: &Path, title: &str, fingerprint: &str, commands: &[&str]) {
    let unit = wf::add_unit(state, title, "", "issue").unwrap();
    let journal = Connection::open(state.join(wf::DATABASE_FILE)).unwrap();
    let (layer, guard) = logdb::open(&wf::log_path(state), String::from("fixture"), |error| {
        panic!("{error}")
    })
    .unwrap();
    tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
        tracing::info!(name: "arm.given", unit, attempt = 1, fingerprint, "arm.given");
        for (seq, command) in (1_i64..).zip(commands) {
            let now = now_millis();
            journal
                .execute(
                    "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, 1, ?2, 'session', '{}', ?3)",
                    params![unit, seq, now],
                )
                .unwrap();
            let effect = journal.last_insert_rowid();
            let job = FIRST_FIXTURE_JOB + effect;
            lane::log_session_ended(&lane::SessionEnded {
                unit: tracker::UnitId(unit),
                attempt: 1,
                effect,
                job: jobs::JobId(job),
                workspace: Path::new("/w"),
                submit_command: &[],
                said: &lane::Said::Silent,
                transcript: &lane::parse_stream_json(&calls(command)),
            });
            journal
                .execute(
                    "UPDATE effect SET result = ?1, ended_at = ?2 WHERE id = ?3",
                    params![json!({ "job": job }).to_string(), now, effect],
                )
                .unwrap();
        }
    });
    drop(guard);
}

#[test]
fn one_case_goes_from_the_friction_to_a_finding_with_too_few_cases_to_say() {
    let rehearsal = Rehearsal::on(1, StandIn::StopsWhenTheJobIsOffered);
    rehearsal.runs_the_paired_trials();
    rehearsal.found_the_lookup_in_each_case(LOOKUPS_IN_EACH_SESSION, 0);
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
fn an_adoption_is_followed_up_as_not_active_then_too_few_sessions_then_a_fall() {
    let rehearsal = Rehearsal::on(0, StandIn::StopsWhenTheJobIsOffered);
    rehearsal.opens_the_experiment_from_the_friction();
    rehearsal.adopts_only_once_it_is_closed_as_supported();
    rehearsal.follows_up_with_three_answers();
}

fn is_due_again(state: &Path, function: &str) {
    let day = jiff::SignedDuration::from_hours(24).as_millis();
    let made_due = Connection::open(state.join(wf::DATABASE_FILE))
        .unwrap()
        .execute(
            "UPDATE schedule SET started_at = started_at - ?1, ended_at = ended_at - ?1 WHERE name = ?2",
            params![i64::try_from(day).unwrap(), function],
        )
        .unwrap();
    assert_eq!(made_due, 1, "the lane never ran {function}");
}

#[test]
fn the_first_due_run_proposes_one_experiment_and_a_second_on_the_same_day_none() {
    let github = GitHub::with_a_ready_issue();
    let state = github.world.at("state");
    for title in ["Greet the reader", "Greet the writer", "Greet the editor"] {
        let commands = [LOOKUP, LOOKUP, ANOTHER_LOOKUP, ANOTHER_LOOKUP];
        logs_sessions_of_a_unit(&state, title, "an arm", &commands);
    }
    succeeds(github.runs(&EXPERIMENTS_LANE));
    let filed = github.issues_filed_by_command();
    let [first] = &filed[..] else {
        panic!("{filed:#?}");
    };
    assert_eq!(
        first["labels"],
        json!([{"name": "proposed"}]),
        "Only the owner admits work, so a proposal gets no wf-ready or wf-experiment"
    );

    is_due_again(&state, "propose-experiments");
    succeeds(github.runs(&EXPERIMENTS_LANE));
    let weighed = logged(&state, "friction.weighed_for_experiment");
    assert_eq!(weighed.len(), 2, "{weighed:#?}");
    match &github.issues_filed_by_command()[..] {
        [_] => assert!(
            weighed.iter().any(|run| run["said"]
                .as_str()
                .unwrap()
                .contains("the cap of 1 proposed a day")),
            "{weighed:#?}"
        ),
        [first, second] => {
            let day = |issue: &Value| issue["createdAt"].as_str().unwrap()[..10].to_owned();
            assert_ne!(day(first), day(second), "one a day, and midnight passed");
        }
        filed => panic!("{filed:#?}"),
    }
}

#[test]
#[ignore = "runs twelve trials: start the job rehearse_discard"]
fn a_change_that_leaves_the_friction_as_it_was_is_discarded_and_closed_as_refuted() {
    let rehearsal = Rehearsal::on(6, StandIn::RepeatsTheLookup);
    rehearsal.runs_the_paired_trials();
    rehearsal.found_the_lookup_in_each_case(LOOKUPS_IN_EACH_SESSION, LOOKUPS_IN_EACH_SESSION);
    let finding = rehearsal.drafts_a_finding();
    assert_eq!(finding["recommendation"], "discard", "{finding:#}");
    rehearsal.closes_as(
        "refuted",
        LEFT_AS_IT_WAS,
        "Offer the lookup itself as a job.",
    );
}

#[test]
#[ignore = "runs twelve trials: start the job rehearse_discard"]
fn a_change_that_ends_the_friction_is_kept_adopted_and_followed_up() {
    let rehearsal = Rehearsal::on(6, StandIn::StopsWhenTheJobIsOffered);
    rehearsal.runs_the_paired_trials();
    rehearsal.found_the_lookup_in_each_case(LOOKUPS_IN_EACH_SESSION, 0);
    let finding = rehearsal.drafts_a_finding();
    assert_eq!(finding["recommendation"], "keep", "{finding:#}");
    let draft = finding["draft"].as_str().unwrap();
    let counts = format!(
        "Calls matching {}: {} under the baseline arm and 0 under the changed arm, over the 6 cases",
        rehearsal.friction,
        6 * LOOKUPS_IN_EACH_SESSION
    );
    assert!(draft.contains(&counts), "{draft}");
    rehearsal.adopts_only_once_it_is_closed_as_supported();
    rehearsal.follows_up_with_three_answers();
}

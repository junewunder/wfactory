#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use experiments::{Arm, Ending, Records, Slot, Trial, Trials, Usage, Verdict, Worker};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use support::github::GitHub;
use support::runner::{Runner, Waited, looks_until};
use support::synthetic_case::{READY_GATE, adds_a_synthetic_case};
use support::{answers, git, issue, logged, succeeds};
use wf::Timestamp;

const CASES: [&str; 2] = ["greet", "salute"];
const LANE: [&str; 6] = [
    "lane",
    "--name",
    "e",
    "--kind",
    "experiments",
    "--until-empty",
];
const GREETS_THE_WORLD: &str = "echo 'hello, world' >> greeting.txt";
const GREETS_THE_MOON: &str = "echo 'hello, moon' >> greeting.txt";
const GIVES_UP_AT_ONCE: &str = concat!(
    r#"echo started >> "$saw"
if [ -f "$saw.waits" ] && [ "$(wc -l < "$saw")" -eq 2 ]; then
  "#,
    test_services::wait_in_sh!(until r#"[ -f "$saw.go" ] || [ ! -d "$(dirname "$saw")" ]"#, "the test to let the worker go on"),
    r#"
fi
eval "$WF_SUBMIT --outcome cant --report 'nobody to greet'"
exit 0"#
);

#[expect(
    clippy::disallowed_methods,
    reason = "the binary counts seven days back from its own clock"
)]
fn now() -> Timestamp {
    Timestamp::now()
}

struct Checkout {
    github: GitHub,
}

impl Checkout {
    fn with_an_experiment(session_budget: &str, limit: &str) -> Checkout {
        Checkout::with_an_experiment_repeated(1, session_budget, limit)
    }

    fn with_an_experiment_repeated(repeats: u32, session_budget: &str, limit: &str) -> Checkout {
        let checkout = Checkout::with_an_open_experiment(repeats, limit);
        checkout.starts_it(session_budget);
        checkout
    }

    fn starts_it(&self, session_budget: &str) {
        let start = [
            "experiment",
            "start",
            "E-001",
            "--baseline",
            "none",
            "--change",
            "one",
            "--session-budget",
            session_budget,
            "--stop-rule",
            "stop",
        ];
        succeeds(self.github.runs(&start));
        self.lands_its_files();
    }

    fn with_an_open_experiment(repeats: u32, limit: &str) -> Checkout {
        Checkout::with_an_open_experiment_on(&CASES, repeats, limit)
    }

    fn with_an_open_experiment_on(cases: &[&str], repeats: u32, limit: &str) -> Checkout {
        let github = GitHub::whose_stack_gate_never_runs(issue());
        for case in cases {
            adds_a_synthetic_case(&github.world, case, READY_GATE);
        }
        succeeds(github.runs(&[
            "experiment",
            "new",
            "--name",
            "Made-up reminder",
            "--question",
            "Does it help?",
            "--goal",
            "#12",
        ]));
        let path = github.world.repo().join("experiments/E-001.toml");
        let written = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            path,
            format!(
                "{written}cases = {cases:?}\n[arms]\nbaseline = \"minimal\"\nchanged = \"current\"\nrepeats = {repeats}\ncompare_whole_arms = true\n{limit}\n"
            ),
        )
        .unwrap();
        Checkout { github }
    }

    fn lands_its_files(&self) {
        let repo = self.github.world.repo();
        git(&repo, &["add", "-A"]);
        git(
            &repo,
            &["commit", "-q", "-m", "an experiment and its cases"],
        );
        git(&repo, &["push", "-q", "origin", "main"]);
    }

    fn workers_give_up_at_once(&self) {
        self.github.world.worker_first(GIVES_UP_AT_ONCE);
    }

    fn queues_it(&self) {
        succeeds(self.github.runs(&[
            "tracker",
            "add",
            "Try the reminder",
            "--kind",
            "experiment",
            "--payload",
            r#"{"experiment": "E-001"}"#,
        ]));
    }

    fn is_asked_for_by_an_issue(&self) {
        self.github.shows_an_experiment_issue(&["wf-experiment"]);
        let ran = self.github.admits_experiments();
        assert!(ran.status.success(), "{ran:?}");
    }

    fn lane(&self) -> Command {
        self.just_ran_every_scheduled_function();
        self.github.runs(&LANE)
    }

    fn just_ran_every_scheduled_function(&self) {
        static LISTED: OnceLock<Vec<String>> = OnceLock::new();
        let names = LISTED.get_or_init(|| {
            let listed = answers(self.github.runs(&["--json", "schedule", "list"]));
            let functions = listed.as_array().unwrap().iter();
            functions
                .map(|function| function["function"].as_str().unwrap().to_owned())
                .collect()
        });
        let state = self.github.world.at("state");
        let database = Connection::open(state.join(wf::DATABASE_FILE)).unwrap();
        let just_now = now().as_millisecond();
        for name in names {
            database
                .execute(
                    "INSERT OR IGNORE INTO schedule (name, run, holder, started_at, ended_run, ended_at) VALUES (?1, 1, 'the-test', ?2, 1, ?2)",
                    params![name, just_now],
                )
                .unwrap();
        }
    }

    fn works_it(&self) -> Worked {
        self.queues_it();
        succeeds(self.lane());
        self.worked()
    }

    fn worked(&self) -> Worked {
        let shown = self.github.unit();
        Worked {
            state: shown["unit"]["state"].as_str().unwrap().to_owned(),
            attempt: shown["unit"]["attempt"].as_u64().unwrap(),
            note: shown["transitions"].as_array().unwrap().last().unwrap()["note"]
                .as_str()
                .unwrap()
                .to_owned(),
            trials: self.trials(),
        }
    }

    fn trials(&self) -> Vec<Value> {
        let shown = answers(
            self.github
                .runs(&["--json", "experiment", "trials", "E-001"]),
        );
        shown["trials"].as_array().unwrap().clone()
    }

    fn has_recorded_with_a_model_worker(&self, experiment: Option<&str>, slots: &[Slot]) {
        self.has_recorded(experiment, slots, |_| Verdict::Fail);
    }

    fn has_recorded(
        &self,
        experiment: Option<&str>,
        slots: &[Slot],
        verdict: impl Fn(&str) -> Verdict,
    ) {
        let world = &self.github.world;
        let kept = Trials::of_state_dir(&world.at("state"));
        let records = Records::of_checkout(&world.repo());
        let just_now = now();
        for slot in slots.iter().cloned() {
            let trial = Trial {
                verdict: verdict(&slot.case),
                experiment: experiment.map(|id| id.parse().unwrap()),
                case: slot.case,
                case_fingerprint: None,
                arm: slot.arm,
                repeat: slot.repeat,
                worker: Worker {
                    name: String::from("made-up"),
                    model: None,
                    settings: Default::default(),
                    scripted: false,
                },
                factory_build: String::from("made-up"),
                sessions: Vec::new(),
                started: just_now,
                ended: just_now,
                waited_for_room_ms: None,
                ending: Ending {
                    how: String::from("cant"),
                    why: None,
                },
                usage: Usage::UNREPORTED,
                evidence: String::from("/made-up"),
                facts: Default::default(),
            };
            kept.append(&trial, &records).unwrap();
        }
    }

    fn planned_slots(&self) -> Vec<Slot> {
        let listed = answers(self.github.runs(&["--json", "arm", "list"]));
        let fingerprint = |name: &str| {
            let arm = listed.as_array().unwrap().iter();
            let mut named = arm.filter(|arm| arm["name"] == name);
            named.next().unwrap()["fingerprint"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        self.planned()
            .into_iter()
            .map(|[case, arm, repeat]| {
                let name = arm.as_str().unwrap().to_owned();
                Slot {
                    case: case.as_str().unwrap().to_owned(),
                    arm: Arm {
                        fingerprint: fingerprint(&name),
                        name,
                    },
                    repeat: serde_json::from_value(repeat).unwrap(),
                }
            })
            .collect()
    }

    fn planned(&self) -> Vec<[Value; 3]> {
        let shown = answers(self.github.runs(&["--json", "experiment", "plan", "E-001"]));
        let planned = shown["trials"].as_array().unwrap().iter();
        planned
            .map(|trial| ["case", "arm", "repeat"].map(|key| trial[key].clone()))
            .collect()
    }

    fn sessions_started(&self) -> usize {
        self.github.world.saw().len()
    }

    fn starts_a_lane_that_reaches_the_second_trial(&self) -> Runner {
        self.workers_give_up_at_once();
        std::fs::write(self.github.world.at("saw.waits"), "").unwrap();
        self.queues_it();
        let mut runner = Runner::starts(self.lane());
        runner.wait_until("a second trial started", || self.sessions_started() == 2);
        assert_eq!(self.trials().len(), 1);
        runner
    }

    fn lets_the_second_trial_go_on(&self) {
        std::fs::write(self.github.world.at("saw.go"), "").unwrap();
    }
}

#[derive(Debug)]
struct Worked {
    state: String,
    attempt: u64,
    note: String,
    trials: Vec<Value>,
}

impl Worked {
    fn slots(&self) -> Vec<[Value; 3]> {
        self.trials
            .iter()
            .map(|trial| {
                [
                    trial["case"].clone(),
                    trial["arm"]["name"].clone(),
                    trial["repeat"].clone(),
                ]
            })
            .collect()
    }

    fn arms(&self) -> Vec<&str> {
        self.trials
            .iter()
            .map(|trial| trial["arm"]["name"].as_str().unwrap())
            .collect()
    }

    fn ends_finished_saying(&self, parts: &[&str]) {
        assert_eq!(self.state, "done", "{self:#?}");
        for part in parts {
            assert!(self.note.contains(part), "{part}: {self:#?}");
        }
    }
}

#[test]
fn an_experiment_of_two_cases_ends_finished_with_a_record_of_each_planned_trial() {
    let checkout = Checkout::with_an_experiment("9", "compare_cost_and_time = true");
    checkout.github.world.workers_edit_by(GREETS_THE_WORLD);
    let before = checkout.github.world.origin_refs();
    let worked = checkout.works_it();
    worked.ends_finished_saying(&[
        "finished: Made-up reminder (E-001) has 4 of its 4 planned trials recorded",
        "every trial in its plan has run",
    ]);
    assert_eq!(worked.slots(), checkout.planned());
    for trial in &worked.trials {
        assert_eq!(trial["verdict"], json!({"is": "pass"}), "{trial:#}");
    }
    assert_eq!(checkout.github.world.origin_refs(), before);
    let asked = checkout.github.world.gh_calls();
    assert!(
        !asked.iter().any(|call| call.starts_with("pr ")),
        "{asked:#?}"
    );
}

#[test]
fn the_37th_trial_with_a_model_worker_runs_with_41_in_seven_days_and_the_log_gives_both_counts() {
    let checkout = Checkout::with_an_experiment_repeated(10, "1", "");
    let planned = checkout.planned_slots();
    assert_eq!(planned.len(), 40);
    checkout.has_recorded_with_a_model_worker(Some("E-001"), &planned[..36]);
    checkout.has_recorded_with_a_model_worker(None, &planned[..5]);
    checkout.workers_give_up_at_once();
    let world = &checkout.github.world;
    let worker = world.at("bin/worker");
    world.installs("claude", &format!("exec '{}'", worker.display()));
    checkout.queues_it();
    let mut lane = checkout.lane();
    lane.env_remove("WFACTORY_TRIAL_WORKER");
    succeeds(lane);
    let worked = checkout.worked();
    worked.ends_finished_saying(&[
        "37 of its 40 planned trials recorded",
        "its session budget has none left, with 1 of 1 session",
    ]);
    assert_eq!(worked.slots(), checkout.planned()[..37]);
    assert_eq!(checkout.sessions_started(), 1);
    let counted = logged(&world.at("state"), "trial.model_trials_counted");
    let [counted] = &counted[..] else {
        panic!("{counted:#?}");
    };
    assert_eq!(counted["in_one_experiment"], 36, "{counted:#}");
    assert_eq!(counted["in_seven_days"], 41, "{counted:#}");
}

#[test]
fn it_stops_once_its_session_budget_has_none_left() {
    let checkout = Checkout::with_an_experiment("2", "");
    checkout.workers_give_up_at_once();
    let worked = checkout.works_it();
    worked.ends_finished_saying(&[
        "2 of its 4 planned trials recorded",
        "its session budget has none left, with 2 of 2 sessions used",
    ]);
    assert_eq!(worked.slots(), checkout.planned()[..2]);
    assert_eq!(checkout.sessions_started(), 2);
}

#[test]
fn it_stops_once_as_many_cases_flipped_to_fail_as_its_limit() {
    let checkout = Checkout::with_an_experiment(
        "9",
        "compare_cost_and_time = true\nmax_cases_flipped_to_fail = 1",
    );
    let baseline = &checkout.planned_slots()[..CASES.len()];
    checkout.has_recorded(Some("E-001"), baseline, |_| Verdict::Pass);
    checkout.github.world.workers_edit_by(GREETS_THE_MOON);
    let worked = checkout.works_it();
    worked.ends_finished_saying(&[
        "3 of its 4 planned trials recorded",
        "1 case flipped to fail and its limit is 1",
    ]);
    assert_eq!(worked.slots(), checkout.planned()[..3]);
}

#[test]
fn a_baseline_that_passes_every_case_ends_it_before_the_second_arm_as_too_easy_to_tell() {
    let checkout = Checkout::with_an_experiment("9", "");
    checkout.github.world.workers_edit_by(GREETS_THE_WORLD);
    let worked = checkout.works_it();
    worked.ends_finished_saying(&[
        "2 of its 4 planned trials recorded",
        "too easy to tell: of the 2 planned, the baseline arm passed 2 every time",
        "difference: 0, and it takes at least 5",
    ]);
    assert_eq!(worked.arms(), ["minimal"; 2]);

    let plan = ["experiment", "plan", "E-001"];
    let said = String::from_utf8(succeeds(checkout.github.runs(&plan)).stdout).unwrap();
    assert!(said.contains("too easy to tell"), "{said}");
    assert_eq!(
        said.matches("not to run: too few cases").count(),
        2,
        "{said}"
    );
    let finding = answers(
        checkout
            .github
            .runs(&["--json", "experiment", "finding", "E-001"]),
    );
    assert_eq!(finding["too_easy"]["left"], 0, "{finding:#}");
    assert!(finding.get("recommendation").is_none(), "{finding:#}");

    let by_hand = checkout
        .github
        .runs(&[
            "trial",
            "run",
            "--experiment",
            "E-001",
            "--case",
            "greet",
            "--arm",
            "current",
        ])
        .output()
        .unwrap();
    let refused = String::from_utf8_lossy(&by_hand.stderr);
    assert!(!by_hand.status.success(), "{by_hand:?}");
    assert!(refused.contains("too easy to tell"), "{refused}");
    assert_eq!(checkout.trials().len(), 2);
}

#[test]
fn the_second_arm_runs_only_on_the_cases_that_left_the_baseline_room() {
    let hard = ["one", "two", "three", "four", "five"];
    let cases = [&["easy"][..], &hard].concat();
    let checkout = Checkout::with_an_open_experiment_on(&cases, 1, "");
    checkout.starts_it("99");
    let baseline = &checkout.planned_slots()[..cases.len()];
    checkout.has_recorded(Some("E-001"), baseline, |case| match case {
        "easy" => Verdict::Pass,
        _ => Verdict::Fail,
    });
    checkout.workers_give_up_at_once();
    let worked = checkout.works_it();
    worked.ends_finished_saying(&[
        "11 of its 12 planned trials recorded",
        "but those under the changed arm on 1 case the baseline arm passed every time",
    ]);
    assert_eq!(
        worked.arms(),
        [["minimal"; 6].as_slice(), &["current"; 5]].concat()
    );
    let mut second: Vec<&str> = worked.trials[6..]
        .iter()
        .map(|trial| trial["case"].as_str().unwrap())
        .collect();
    second.sort_unstable();
    let mut expected = hard;
    expected.sort_unstable();
    assert_eq!(second, expected);
}

#[test]
fn a_lane_killed_after_a_trial_and_started_again_runs_no_trial_twice() {
    let checkout = Checkout::with_an_experiment("9", "");
    checkout
        .starts_a_lane_that_reaches_the_second_trial()
        .dies_with_its_lane();
    checkout.lets_the_second_trial_go_on();
    succeeds(checkout.lane());
    let worked = checkout.worked();
    worked.ends_finished_saying(&["4 of its 4 planned trials recorded"]);
    assert_eq!(worked.attempt, 1);
    assert_eq!(worked.slots(), checkout.planned());
    assert_eq!(checkout.sessions_started(), 4);
}

#[test]
fn a_later_attempt_goes_on_from_the_trials_recorded_and_the_one_left_unfinished() {
    let checkout = Checkout::with_an_experiment("9", "");
    let lane = checkout.starts_a_lane_that_reaches_the_second_trial();
    let jobs = answers(checkout.github.runs(&["--json", "job", "list"]));
    let trial = jobs
        .as_array()
        .unwrap()
        .iter()
        .find(|job| job["state"] == "running" && job["spec"].to_string().contains(r#""trial""#))
        .unwrap_or_else(|| panic!("no trial runs: {jobs:#}"));
    succeeds(
        checkout
            .github
            .runs(&["job", "stop", &trial["id"].to_string()]),
    );
    checkout.lets_the_second_trial_go_on();
    lane.ends();
    let worked = checkout.worked();
    worked.ends_finished_saying(&["4 of its 4 planned trials recorded"]);
    assert_eq!(worked.attempt, 2);
    assert_eq!(worked.slots(), checkout.planned());
    assert_eq!(checkout.sessions_started(), 4);
}

#[test]
fn an_experiment_not_running_on_the_default_branch_starts_no_session() {
    let checkout = Checkout::with_an_open_experiment(1, "");
    checkout.lands_its_files();
    checkout.workers_give_up_at_once();
    let worked = checkout.works_it();
    assert_eq!(worked.state, "stuck");
    for part in [
        "Made-up reminder (E-001) is open on the default branch",
        "experiment start E-001",
    ] {
        assert!(worked.note.contains(part), "{part}: {worked:#?}");
    }
    assert!(worked.trials.is_empty());
    assert_eq!(checkout.sessions_started(), 0);
}

#[test]
fn a_lane_started_with_no_kind_named_never_takes_an_experiment() {
    let checkout = Checkout::with_an_experiment("9", "");
    checkout.queues_it();
    checkout.github.works_the_issue();
    checkout.github.works_the_issue();
    let units = answers(checkout.github.runs(&["--json", "tracker", "list"]));
    let kinds: Vec<(&str, bool)> = units
        .as_array()
        .unwrap()
        .iter()
        .map(|unit| {
            (
                unit["kind"].as_str().unwrap(),
                unit["state"] == "queued" && unit["attempt"] == 0,
            )
        })
        .collect();
    assert!(
        kinds.contains(&("experiment", true)) && kinds.contains(&("issue", false)),
        "{units:#}"
    );
    assert!(checkout.trials().is_empty());
}

#[test]
fn the_issue_that_asked_hears_once_how_the_experiment_ended_though_its_lane_died_telling_it() {
    let checkout = Checkout::with_an_experiment("1", "");
    checkout.workers_give_up_at_once();
    checkout.is_asked_for_by_an_issue();
    std::fs::write(checkout.github.world.at("gh/comment_waits"), "").unwrap();
    let mut runner = Runner::starts(checkout.lane());
    runner.wait_until("the comment was posted", || {
        !checkout.github.comments_on_the_issue().is_empty()
    });
    runner.dies_with_its_lane();
    std::fs::write(checkout.github.world.at("gh/comment_goes"), "").unwrap();
    succeeds(checkout.lane());
    let worked = checkout.worked();
    worked.ends_finished_saying(&["1 of its 4 planned trials recorded"]);
    assert_eq!(worked.attempt, 1);
    let comments = checkout.github.comments_on_the_issue();
    let [comment] = &comments[..] else {
        panic!("{comments:#?}");
    };
    for part in [
        "Made-up reminder (E-001) has 1 of its 4 planned trials recorded",
        "it stopped because its session budget has none left",
        "It used 1 of 1 sessions, and 0 cases flipped to fail.",
    ] {
        assert!(comment.contains(part), "{part}: {comment}");
    }
    assert_eq!(checkout.sessions_started(), 1);
    let ran = checkout.github.admits_experiments();
    assert!(ran.status.success(), "{ran:?}");
    assert_eq!(
        checkout.github.units().len(),
        1,
        "an issue left open after its experiment ran asks for it no second time"
    );
}

#[test]
fn approval_withdrawn_since_the_function_last_ran_starts_no_session() {
    let checkout = Checkout::with_an_experiment("9", "");
    checkout.workers_give_up_at_once();
    checkout.is_asked_for_by_an_issue();
    checkout.github.shows_an_experiment_issue(&[]);
    succeeds(checkout.lane());
    let worked = checkout.worked();
    assert_eq!(worked.state, "parked", "{worked:#?}");
    assert!(
        worked.note.contains("it lost the label wf-experiment"),
        "{worked:#?}"
    );
    assert_eq!(checkout.sessions_started(), 0);
    assert!(checkout.github.comments_on_the_issue().is_empty());
}

#[test]
fn a_wait_on_a_started_factory_outlasts_a_minute_and_ends_with_the_commands_own_limit() {
    let waits = |needed: Duration| {
        let paused = std::cell::Cell::new(Duration::ZERO);
        let waited = looks_until(
            || paused.get() >= needed,
            || None,
            |pause| paused.set(paused.get() + pause),
        );
        (waited, paused.get())
    };
    let past_a_minute = Duration::from_secs(200);
    assert_eq!(waits(past_a_minute), (Waited::Held, past_a_minute));
    assert_eq!(
        waits(Duration::MAX),
        (Waited::TooLong, support::COMMAND_TIME_LIMIT)
    );
}

#[test]
#[should_panic(
    expected = "never a trial started: the process waited on ended first, exit status: 3\nno room"
)]
fn a_factory_that_ends_early_fails_the_wait_with_its_exit_status_and_what_it_said() {
    let dir = tempfile::tempdir().unwrap();
    let mut ends_early = test_services::command_in_world("sh", dir.path());
    ends_early
        .args(["-c", "echo 'no room' >&2; exit 3"])
        .current_dir(dir.path());
    Runner::starts(ends_early).wait_until("a trial started", || false);
}

#[test]
fn what_a_factory_did_just_before_it_ended_still_counts() {
    let ended = Command::new("true").status().unwrap();
    assert_eq!(
        looks_until(|| true, || Some(ended), |_| panic!("waited for nothing")),
        Waited::Held
    );
}

#[test]
fn the_experiments_comment_renews_the_factory_sign_in_in_the_job() {
    let checkout = Checkout::with_an_experiment("1", "");
    checkout.workers_give_up_at_once();
    checkout.is_asked_for_by_an_issue();
    checkout.github.asks_for_a_fresh_factory_token();
    succeeds(checkout.lane());
    assert_eq!(checkout.github.comments_on_the_issue().len(), 1);
    checkout.github.sent_as_factory("issue comment");
}

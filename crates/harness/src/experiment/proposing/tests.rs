use experiments::{Goal, New, Targeted};
use tracing_subscriber::layer::SubscriberExt;
use wf::clap::FromArgMatches;
use wf::{Value, json};

use super::*;
use crate::intake::defect::{Defect, Observed, Reproduce};
use crate::intake::voice::{Named, marked_as};
use crate::propose::PROPOSED;
use crate::propose::tests::fake::Fake;

const PRIVATE_FILE: &str = "/home/made-up/checks.log";
const MOST_WIDESPREAD: &str = "just check ><path>";
const NEXT: &str = "git status";
const IN_TOO_FEW_UNITS: &str = "cargo doc";
const DAYS: [&str; 3] = [
    "2026-01-05T01:00:00Z",
    "2026-01-06T01:00:00Z",
    "2026-01-07T01:00:00Z",
];

struct Fixture {
    fake: Fake,
}

fn repeated(units: &[i64], command: &str) -> Vec<(i64, String)> {
    units.iter().map(|unit| (*unit, command.into())).collect()
}

fn most_widespread(units: &[i64]) -> Vec<(i64, String)> {
    repeated(units, &format!("just check > {PRIVATE_FILE}"))
}

impl Fixture {
    fn logged(sessions: &[(i64, String)]) -> Fixture {
        let fake = Fake::new();
        for title in ["One", "Two", "Three"] {
            wf::add_unit(fake.path(), title, "", "issue").unwrap();
        }
        let (layer, guard) = logdb::open(&wf::log_path(fake.path()), "fixture".into(), |error| {
            panic!("{error}")
        })
        .unwrap();
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
            for (job, (unit, command)) in (1..).zip(sessions) {
                let transcript = json!({"type": "assistant", "message": {"content": [
                    {"type": "tool_use", "name": "Bash", "input": {"command": command}}
                ]}});
                lane::log_session_ended(&lane::SessionEnded {
                    unit: tracker::UnitId(*unit),
                    attempt: 1,
                    effect: job,
                    job: jobs::JobId(job),
                    workspace: Path::new("/w"),
                    submit_command: &[],
                    said: &lane::Said::Silent,
                    transcript: &lane::parse_stream_json(&transcript.to_string()),
                });
            }
        });
        drop(guard);
        Fixture { fake }
    }

    fn with_two_above_the_floor() -> Fixture {
        let sessions = [
            repeated(&[1, 1, 1, 1, 2, 2, 2, 2], "cargo doc"),
            repeated(&[1, 2, 2, 3, 3], NEXT),
            most_widespread(&[1, 1, 2, 2, 3, 3]),
        ];
        Fixture::logged(&sessions.concat())
    }

    fn calls(&self) -> Calls {
        StateLog::open(self.fake.path())
            .unwrap()
            .each_session_once()
            .unwrap()
    }

    fn friction(&self, title: &str) -> Friction {
        let listed = mining::friction(&self.calls()).friction;
        let found = listed.iter().find(|it| it.title == title);
        found
            .unwrap_or_else(|| panic!("{title} is not in {listed:#?}"))
            .clone()
    }

    fn runs(&self, now: &str) -> String {
        Proposing {
            proposals: PROPOSALS,
            gh: &self.fake.gh(now),
            root: self.fake.path(),
            repository: |_| Ok("o/r".into()),
            state_dir: self.fake.path(),
            now: now.parse().unwrap(),
        }
        .for_the_most_widespread_friction()
        .unwrap()
    }

    fn is_targeted(&self, friction: &str) {
        Records::of_checkout(self.fake.path())
            .create(&New {
                name: format!("less of {friction}"),
                question: "Does it help?".into(),
                goal: "#12".parse::<Goal>().unwrap(),
                parent: None,
                targets: Some(Targeted {
                    friction: friction.into(),
                    baseline: "some sessions".into(),
                }),
            })
            .unwrap();
    }

    fn has_a_defect_reported(&self, now: &str) {
        let command = String::from("greet --reader Ada");
        let defect = Defect {
            observed: Observed {
                command: command.clone(),
                output: "greet: no names".into(),
            },
            reproduce: Reproduce {
                setup: None,
                command,
            },
            expected: "The reader is greeted by name.".into(),
            suspected_cause: None,
        }
        .check()
        .unwrap();
        let rendered = defect.render();
        let named = defect.fingerprint();
        self.fake.holds(&json!([{
            "number": 1,
            "title": rendered.title,
            "body": marked_as(&rendered.body, wf::UnitId(1), Named::Defect(&named)),
            "state": "OPEN",
            "labels": [{"name": PROPOSED}, {"name": crate::DEFECT}],
            "createdAt": now,
        }]));
    }

    fn proposed(&self) -> Vec<Value> {
        self.fake.issues().as_array().unwrap().clone()
    }

    fn sources(&self) -> Vec<String> {
        self.proposed()
            .iter()
            .flat_map(|issue| {
                crate::propose::source_keys(issue["body"].as_str().unwrap())
                    .map(String::from)
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}

#[test]
fn the_most_widespread_friction_above_the_floor_is_proposed_once_and_the_next_one_a_day_later() {
    let fixture = Fixture::with_two_above_the_floor();
    let [first, second, narrow] =
        [MOST_WIDESPREAD, NEXT, IN_TOO_FEW_UNITS].map(|title| fixture.friction(title));
    assert!(narrow.sessions > first.sessions && first.sessions > second.sessions);

    let said = fixture.runs(DAYS[0]);
    assert_eq!(said, "proposed https://github.test/o/r/issues/1");
    assert_eq!(fixture.sources(), [first.name.as_str()]);
    assert_eq!(
        fixture.proposed()[0]["labels"],
        json!([{"name": "proposed"}])
    );

    let said = fixture.runs(DAYS[0]);
    assert!(said.contains("the cap of 1 proposed a day"), "{said}");
    assert_eq!(fixture.sources().len(), 1);

    fixture.runs(DAYS[1]);
    assert_eq!(
        fixture.sources(),
        [first.name.as_str(), second.name.as_str()]
    );

    let said = fixture.runs(DAYS[2]);
    assert!(
        said.ends_with("no other friction is left to propose"),
        "{said}"
    );
    assert_eq!(fixture.sources().len(), 2);
}

#[test]
fn a_defect_reported_the_same_day_leaves_room_for_the_one_proposal() {
    let fixture = Fixture::with_two_above_the_floor();
    fixture.has_a_defect_reported(DAYS[0]);

    let said = fixture.runs(DAYS[0]);
    assert_eq!(said, "proposed https://github.test/o/r/issues/2");
    assert_eq!(
        fixture.sources(),
        [fixture.friction(MOST_WIDESPREAD).name.as_str()]
    );

    let said = fixture.runs(DAYS[0]);
    assert!(said.contains("the cap of 1 proposed a day"), "{said}");
    assert_eq!(fixture.proposed().len(), 2);
}

#[test]
fn a_friction_that_an_experiment_targets_is_skipped_and_the_next_one_is_proposed() {
    let fixture = Fixture::with_two_above_the_floor();
    let [first, second] = [MOST_WIDESPREAD, NEXT].map(|title| fixture.friction(title).name);
    fixture.is_targeted(&first);
    let said = fixture.runs(DAYS[0]);
    assert!(
        said.contains(&format!("{first}: less of {first} (E-001) already targets")),
        "{said}"
    );
    assert_eq!(fixture.sources(), [second.as_str()]);

    fixture.is_targeted(&second);
    let calls = fixture.fake.calls().len();
    let said = fixture.runs(DAYS[1]);
    assert!(
        said.ends_with("no other friction is left to propose"),
        "{said}"
    );
    assert_eq!(fixture.fake.calls().len(), calls);
}

#[test]
fn the_issue_is_the_frictions_own_draft_and_the_command_that_opens_the_experiment() {
    let fixture = Fixture::with_two_above_the_floor();
    let friction = fixture.friction(MOST_WIDESPREAD);
    assert!(
        friction.examples[0].input.contains(PRIVATE_FILE),
        "{friction:#?}"
    );
    fixture.runs(DAYS[0]);

    let name = &friction.name;
    let draft = mining::Draft::of(&fixture.calls(), &name.parse().unwrap(), 1).unwrap();
    let issue = &fixture.proposed()[0];
    let (title, body) = (
        issue["title"].as_str().unwrap(),
        issue["body"].as_str().unwrap(),
    );
    let (before_the_command, after) = body.split_once("To open the experiment").unwrap();
    assert_eq!(
        format!("# {title}\n\n{before_the_command}"),
        format!("{}\n", draft.text())
    );
    assert!(!body.contains("/home/"), "{body}");

    let (command, after) = after
        .split_once('`')
        .and_then(|(_, rest)| rest.split_once('`'))
        .unwrap();
    assert_eq!(
        after,
        format!("\n\nProposed by wfactory from the source key: {name}")
    );
    let command = command.replace("#N", "#1");
    let matches = super::super::command()
        .try_get_matches_from(command.split_whitespace())
        .unwrap();
    assert!(matches!(
        super::super::Experiment::from_arg_matches(&matches).unwrap(),
        super::super::Experiment::New(_)
    ));
}

#[test]
fn below_the_floor_nothing_is_filed_and_the_largest_count_is_said() {
    for (sessions, count) in [
        (most_widespread(&[1, 2, 3, 3]), "sessions: 4, units: 3"),
        (
            most_widespread(&[1, 1, 1, 2, 2, 2]),
            "sessions: 6, units: 2",
        ),
        (Vec::new(), "the log holds none"),
    ] {
        let fixture = Fixture::logged(&sessions);
        let said = fixture.runs(DAYS[0]);
        assert!(said.ends_with(count), "{count}: {said}");
        assert!(fixture.fake.calls().is_empty());
    }
}

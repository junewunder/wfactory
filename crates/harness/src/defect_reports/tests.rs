#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use wf::{Submitter, Tracker, UnitId};

use super::*;
use crate::experiment::LABEL;
use crate::intake::issues::fake::{Fake, someones_issue};
use crate::intake::voice::{Voice, marked_as};
use crate::intake::{marked, marked_by};
use crate::{DEFECT, READY};

const TITLE: &str = "`greet --reader Ada`: greet: 2 names missing in /tmp/.tmpA1b2C3/names.txt";
const COMMENTS: &str = "issues/100/comments";

struct World {
    github: Fake,
    units: [(Unit, PathBuf); 2],
}

impl World {
    fn new() -> World {
        let github = Fake::new();
        let state = github.at("state");
        let units = ["Greet sooner", "Greet louder"].map(|title| {
            let unit = wf::add_unit(&state, title, "", crate::KIND).unwrap();
            let mut store =
                store::Store::open(&state.join(wf::DATABASE_FILE), uuid::Uuid::now_v7()).unwrap();
            let (unit, _) = Tracker::new(&mut store).show(UnitId(unit)).unwrap();
            let tree = lane::work_tree(&state, unit.id, 1);
            std::fs::create_dir_all(&tree).unwrap();
            for args in [
                &["init", "-q"][..],
                &["remote", "add", "origin", "git@github.com:o/r.git"],
            ] {
                let git = std::process::Command::new("git")
                    .current_dir(&tree)
                    .args(args)
                    .status()
                    .unwrap();
                assert!(git.success(), "git {args:?}");
            }
            (unit, tree)
        });
        World { github, units }
    }

    fn reports(&self, by: usize, defect: &Value) -> Result<String, String> {
        let (unit, workspace) = &self.units[by];
        let gh = self.github.gh();
        let as_patient_as_shipped = Gh {
            backoff: lane::Backoff {
                patience: crate::github().backoff.patience,
                ..gh.backoff.clone()
            },
            ..gh
        };
        report(
            &as_patient_as_shipped,
            &ToolScope {
                unit,
                attempt: 1,
                submitter: Submitter::Session,
                session: "a session",
                workspace,
                answers: &[],
            },
            defect,
        )
    }

    fn issues(&self) -> Vec<Value> {
        self.github.held("issues").as_array().unwrap().clone()
    }

    fn comments(&self) -> Vec<(String, String)> {
        if self.github.at("comments").exists() {
            serde_json::from_value(self.github.held("comments")).unwrap()
        } else {
            Vec::new()
        }
    }
}

fn greeting() -> Value {
    json!({
        "observed": {
            "command": "greet --reader Ada",
            "output": "greet: 2 names missing in /tmp/.tmpA1b2C3/names.txt\n"
        },
        "reproduce": { "command": "greet --reader Ada" },
        "expected": "The reader is greeted by name.",
        "suspectedCause": "The cache is stale."
    })
}

fn greeting_in_other_words() -> Value {
    json!({
        "observed": {
            "command": "cd hall && LANG=C greet --reader Ada 2>&1 | tail -n 5",
            "output": "greet: 1 name missing in /tmp/greet-81/names.txt\nnobody was greeted\n"
        },
        "reproduce": {
            "setup": "Start with an empty table.",
            "command": "greet --reader Ada"
        },
        "expected": "Ada hears hello.",
        "suspectedCause": "The table is read before it is written."
    })
}

#[test]
fn a_first_report_files_one_bug_that_carries_the_mark_and_is_not_approved() {
    let world = World::new();
    assert_eq!(
        world.reports(0, &greeting()).unwrap(),
        format!("{TITLE} (#100)")
    );
    let [issue] = &world.issues()[..] else {
        panic!("{:#?}", world.issues());
    };
    assert_eq!(issue["title"], TITLE);
    assert_eq!(issue["labels"], json!([{"name": DEFECT}]));
    let checked = serde_json::from_value::<Defect>(greeting())
        .unwrap()
        .check()
        .unwrap();
    let unit = world.units[0].0.id;
    assert_eq!(
        issue["body"],
        marked_as(
            &checked.render().body,
            unit,
            Named::Defect(&checked.fingerprint())
        )
    );
    let body = issue["body"].as_str().unwrap();
    assert_eq!(marked_by(body), Some(unit));
    assert_eq!(Voice::of(body, || unreachable!()), Ok(Voice::Factory));
    assert_eq!(world.github.writes().len(), 1);
    assert!(
        !world
            .github
            .calls()
            .concat()
            .iter()
            .any(|arg| arg.contains(READY) || arg.contains(LABEL)),
        "Only the owner admits work, so no call may carry {READY} or {LABEL}"
    );
}

#[test]
fn another_unit_that_words_the_same_defect_differently_adds_one_comment_and_no_issue() {
    let world = World::new();
    let first = world.reports(0, &greeting()).unwrap();
    assert_eq!(world.reports(1, &greeting_in_other_words()).unwrap(), first);
    assert_eq!(world.issues().len(), 1);
    let unit = &world.units[1].0;
    assert_eq!(
        world.comments(),
        [(
            COMMENTS.to_owned(),
            marked(
                &format!("Unit {} (Greet louder) met this defect again.", unit.id),
                unit.id
            )
        )]
    );
    assert_eq!(world.github.writes().len(), 2);
}

#[test]
fn another_command_under_the_same_title_is_another_defect() {
    let world = World::new();
    world.reports(0, &greeting()).unwrap();
    let mut other = greeting();
    other["reproduce"]["command"] = json!("greet --all");
    assert_eq!(world.reports(1, &other).unwrap(), format!("{TITLE} (#101)"));
    assert_eq!(world.comments(), []);
}

#[test]
fn two_units_that_report_at_once_file_one_issue_between_them() {
    let world = World::new();
    std::thread::scope(|scope| {
        for by in [0, 1] {
            let world = &world;
            scope.spawn(move || world.reports(by, &greeting()).unwrap());
        }
    });
    assert_eq!(world.issues().len(), 1);
    assert_eq!(world.comments().len(), 1);
}

#[test]
fn a_defect_filed_with_the_old_label_is_still_found_by_its_mark() {
    let world = World::new();
    let first = world.reports(0, &greeting()).unwrap();
    let mut issues = world.github.held("issues");
    issues[0]["labels"] = json!([{"name": "proposed"}, {"name": DEFECT}]);
    world.github.holds("issues", &issues);
    assert_eq!(world.reports(1, &greeting()).unwrap(), first);
    assert_eq!(world.issues().len(), 1);
}

#[test]
fn an_issue_the_owner_renamed_and_approved_is_commented_on_and_a_closed_one_is_not() {
    let world = World::new();
    world.reports(0, &greeting()).unwrap();
    let mut issues = world.github.held("issues");
    issues[0]["title"] = json!("Find every name");
    issues[0]["labels"] = json!([{"name": READY}]);
    world.github.holds("issues", &issues);
    assert_eq!(
        world.reports(1, &greeting()).unwrap(),
        "Find every name (#100)"
    );
    assert_eq!(world.comments().len(), 1);

    issues[0]["state"] = json!("closed");
    world.github.holds("issues", &issues);
    assert_eq!(
        world.reports(1, &greeting()).unwrap(),
        format!("{TITLE} (#101)")
    );
    assert_eq!(world.comments().len(), 1);
}

#[test]
fn a_mark_copied_by_an_account_the_factory_does_not_read_hides_no_report() {
    let world = World::new();
    world.reports(0, &greeting()).unwrap();
    let copied = world.issues()[0]["body"].as_str().unwrap().to_owned();
    world
        .github
        .holds("issues", &json!([someones_issue(1, "stranger", &copied)]));
    world.reports(1, &greeting()).unwrap();
    assert_eq!(world.issues().len(), 2);
    assert_eq!(world.comments(), []);
}

#[test]
fn a_refused_report_makes_no_call_and_says_what_the_validator_said() {
    let world = World::new();
    let mut blank = greeting();
    blank["expected"] = json!(" ");
    let validator = serde_json::from_value::<Defect>(blank.clone())
        .unwrap()
        .check()
        .unwrap_err();
    assert_eq!(world.reports(0, &blank).unwrap_err(), validator);

    let mut untyped = greeting();
    untyped["observed"]["output"] = json!(3);
    let refused = world.reports(0, &untyped).unwrap_err();
    assert!(refused.contains("observed.output"), "{refused}");
    assert_eq!(world.github.calls(), Vec::<Vec<String>>::new());
}

#[test]
fn a_report_github_refuses_is_not_answered_as_filed() {
    let world = World::new();
    world
        .github
        .holds("fault", &json!({"write": 1, "lands": false}));
    let why = world.reports(0, &greeting()).unwrap_err();
    assert!(why.contains("HTTP 422"), "{why}");
}

#[test]
fn a_report_made_while_github_limits_calls_is_refused_at_once_and_names_the_wait() {
    const UNTIL: &str = "2100-01-01T00:00:00Z";
    let world = Arc::new(World::new());
    world.github.holds(
        "github.json",
        &json!({
            "state": "backing_off",
            "last": {
                "at": "2026-01-01T00:00:00Z",
                "until": UNTIL,
                "refusals": 1,
                "why": "HTTP 403: API rate limit exceeded"
            }
        }),
    );
    let (answers, answered) = mpsc::channel();
    let reporting = Arc::clone(&world);
    std::thread::spawn(move || answers.send(reporting.reports(0, &greeting())));
    let why = answered
        .recv_timeout(Duration::from_secs(60))
        .expect("report_defect holds its session and every other lane's report while it waits: give it gh.impatient()")
        .unwrap_err();
    assert!(why.contains("rate limit") && why.contains(UNTIL), "{why}");
    assert_eq!(world.github.calls(), Vec::<Vec<String>>::new());
    assert!(!world.github.at("issues").exists());
}

#[test]
fn without_confirmed_write_access_the_session_gets_a_local_draft_and_no_tracker_call() {
    for permission in [
        json!("READ"),
        json!("TRIAGE"),
        json!("NEW_ROLE"),
        Value::Null,
        json!(123),
    ] {
        let world = World::new();
        world.github.holds("permission", &permission);
        let why = world.reports(0, &greeting()).unwrap_err();
        let calls = world.github.calls();
        assert_eq!(
            calls.len(),
            1,
            "Check access before looking for duplicates or writing: {calls:?}"
        );
        assert!(calls[0].join(" ").contains("OwnPermission"));
        assert!(world.github.writes().is_empty());
        let path = std::path::Path::new(why.split_once("Draft kept at ").unwrap().1);
        assert!(path.starts_with(world.github.at("state/drafts")), "{why}");
        let bytes = std::fs::read(path).unwrap();
        let _: crate::propose::Draft = serde_json::from_slice(&bytes).unwrap();
        let kept: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(kept["title"], TITLE);
        let body = kept["body"].as_str().unwrap();
        assert!(body.contains("The reader is greeted by name."), "{body}");
        assert_eq!(marked_by(body), Some(world.units[0].0.id));
    }
}

#[test]
fn losing_write_access_also_stops_a_repeat_report_from_commenting() {
    let world = World::new();
    world.reports(0, &greeting()).unwrap();
    world.github.holds("permission", &json!("READ"));
    let why = world.reports(1, &greeting_in_other_words()).unwrap_err();
    assert!(why.contains("Draft kept at"), "{why}");
    assert!(
        world.comments().is_empty(),
        "Refuse the comment as well as a new issue"
    );
    assert_eq!(world.github.writes().len(), 1);
}

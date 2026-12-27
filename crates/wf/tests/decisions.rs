#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Output;

use jiff::Timestamp;
use rusqlite::{Connection, params};
use serde_json::Value;
use store::Store;
use test_services::command_in_world;
use tracker::{
    Acting, Effort, Grantable, LimitChanged, NewGoal, NewGoalLane, NewQuestion, NewSetting,
    OWNER_ACTOR, OwnerAction, QuestionId, QuestionRef, Runs, SetFor, SettingValue, Tracker, Up,
    log_limit_changed,
};

const FIRST: &str = "overseer-1";
const SECOND: &str = "overseer-2";
const START: i64 = 1_700_000_000;

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(START + second).unwrap()
}

struct Fixture {
    temp: tempfile::TempDir,
    store: Store,
}

impl Fixture {
    fn new() -> Fixture {
        let temp = tempfile::tempdir().unwrap();
        wf::add_unit(temp.path(), "say hello", "", "unit").unwrap();
        wf::add_unit(temp.path(), "say goodbye", "", "unit").unwrap();
        let store = Store::open(
            &temp.path().join("state.db"),
            wf::uuid_v7(Timestamp::UNIX_EPOCH),
        )
        .unwrap();
        Fixture { temp, store }
    }

    fn act(&mut self, second: i64, by: &str, why: &str, act: impl FnOnce(&mut Store, &Acting)) {
        let log = self.temp.path().join("log.db");
        let (layer, guard) =
            logdb::open(&log, format!("command-{second}"), |error| panic!("{error}")).unwrap();
        let acting = Acting::new(by, why).unwrap();
        test_log::captured_by(layer, || {
            act(&mut self.store, &acting);
        });
        drop(guard);
        Connection::open(&log)
            .unwrap()
            .execute(
                "UPDATE event SET at = ?1 WHERE invocation = ?2",
                params![at(second).as_microsecond(), format!("command-{second}")],
            )
            .unwrap();
    }

    fn up(&mut self, second: i64, by: &str, why: &str) {
        let up = Up {
            lanes: Some(2),
            ..Up::default()
        };
        self.act(second, by, why, |store, acting| {
            Runs::new(store).acting(acting).up(&up, at(second)).unwrap();
        });
    }

    fn close(&mut self, second: i64) {
        let mut runs = Runs::new(&mut self.store);
        let open = runs.open_run().unwrap().unwrap();
        assert!(runs.close(&open, || at(second)).unwrap());
    }

    fn prioritize(&mut self, second: i64, by: &str, why: &str) {
        self.act(second, by, why, |store, acting| {
            Tracker::new(store)
                .acting(acting)
                .prioritize(tracker::UnitId(2), second, at(second))
                .unwrap();
        });
    }

    fn two_runs() -> Fixture {
        let mut fixture = Fixture::new();
        let question = NewQuestion {
            title: "Keep the old API?",
            detail: "",
            name: None,
            options: &[],
            default: None,
            asked_by: None,
            blocks: &[],
            default_after: None,
        };
        Tracker::new(&mut fixture.store)
            .add_question(&question, at(0))
            .unwrap();
        fixture.up(0, OWNER_ACTOR, "");
        fixture.prioritize(10, FIRST, "it blocks the most");
        fixture.close(100);
        fixture.prioritize(150, FIRST, "after the end");
        fixture.up(200, OWNER_ACTOR, "");
        fixture.act(210, SECOND, "two lanes sit idle", |store, acting| {
            let mut runs = Runs::new(store).acting(acting);
            let run = runs.open_run().unwrap().unwrap();
            runs.resize(run.id, 2, 3, at(210)).unwrap();
        });
        fixture.act(220, FIRST, "nothing calls it\nany more", |store, acting| {
            Tracker::new(store)
                .acting(acting)
                .answer(
                    &QuestionRef::Id(QuestionId(1)),
                    None,
                    acting.reason(),
                    at(220),
                )
                .unwrap();
        });
        fixture.prioritize(225, OWNER_ACTOR, "mine");
        let mut runs = Runs::new(&mut fixture.store);
        let run = runs.open_run().unwrap().unwrap().id;
        runs.grant(run, Grantable::Drop, "clear the pile", at(228))
            .unwrap();
        fixture.act(230, SECOND, "done by hand", |store, acting| {
            Tracker::new(store)
                .acting(acting)
                .drop_unit(tracker::UnitId(1), acting.reason(), at(230))
                .unwrap();
        });
        fixture
    }

    fn said(&self, args: &[&str]) -> String {
        let output = wf(self.temp.path(), args);
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn whys(&self, args: &[&str]) -> Vec<String> {
        let shown: Value = serde_json::from_str(&self.said(&[args, &["--json"]].concat())).unwrap();
        shown["decisions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|decision| decision["reason"].as_str().unwrap().to_owned())
            .collect()
    }
}

fn wf(state_dir: &Path, args: &[&str]) -> Output {
    command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), state_dir)
        .args(args)
        .env("WF_STATE_DIR", state_dir)
        .output()
        .unwrap()
}

const LATEST: &str = "\
TIME                  WHO         ACTION  ON                         WHY
2023-11-14T22:16:50Z  overseer-2  resize  lanes 2 to 3 (run 2)       two lanes sit idle
2023-11-14T22:17:00Z  overseer-1  answer  \"Keep the old API?\" (q:1)  nothing calls it ⏎ any more
2023-11-14T22:17:10Z  overseer-2  drop    \"say hello\" (unit 1)       done by hand
";

#[test]
fn the_latest_runs_decisions_are_listed_in_order_whether_or_not_it_is_open() {
    let mut fixture = Fixture::two_runs();
    assert_eq!(fixture.said(&["report", "decisions"]), LATEST);
    fixture.close(300);
    assert_eq!(fixture.said(&["report", "decisions"]), LATEST);
}

#[test]
fn a_decision_whose_reason_was_forgotten_is_still_listed_and_says_so() {
    let fixture = Fixture::two_runs();
    let log = fixture.temp.path().join("log.db");
    let answer: i64 = Connection::open(&log)
        .unwrap()
        .query_row(
            "SELECT id FROM event WHERE json_extract(fields, '$.action') = 'answer'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    logdb::cut(
        &log,
        &[(
            logdb::Row::Event(answer),
            &["latest_note", "reason", "title"],
        )],
    )
    .unwrap();
    let said = fixture.said(&["report", "decisions"]);
    let line = said.lines().find(|line| line.contains("(q:1)")).unwrap();
    assert!(line.ends_with("(forgotten on request)"), "{said}");
}

#[test]
fn a_run_an_actor_and_the_owners_own_can_be_asked_for() {
    let fixture = Fixture::two_runs();
    let decisions = ["report", "decisions"];
    let with = |more: &[&str]| fixture.whys(&[&decisions, more].concat());
    assert_eq!(
        with(&["--run", "1"]),
        ["it blocks the most", "after the end"]
    );
    assert_eq!(
        with(&["--by", SECOND]),
        ["two lanes sit idle", "done by hand"]
    );
    assert_eq!(
        fixture.whys(&["--by", SECOND, "report", "decisions"]),
        ["two lanes sit idle", "done by hand"],
        "--by before the command is not the name of who runs it"
    );
    assert_eq!(with(&["--by", OWNER_ACTOR]), ["", "mine"]);
    assert_eq!(with(&["--by", "operator"]), ["", "mine"]);
    assert_eq!(
        fixture.whys(&["--by", "operator", "report", "decisions"]),
        ["", "mine"]
    );
    assert_eq!(
        with(&["--all"]),
        [
            "",
            "two lanes sit idle",
            "nothing calls it\nany more",
            "mine",
            "done by hand"
        ]
    );
}

#[test]
fn a_goal_lanes_first_goal_and_the_one_that_replaced_it_are_listed_with_their_reasons() {
    let mut fixture = Fixture::new();
    fixture.up(0, OWNER_ACTOR, "");
    fixture.act(10, FIRST, "landings wait on them", |store, acting| {
        let new = NewGoalLane {
            name: "trim-tests",
            label: "slow",
            kind: None,
            goal: "under 1475",
            reading: None,
        };
        let mut runs = Runs::new(store).acting(acting);
        runs.start_goal_lane(&new, at(10)).unwrap();
    });
    fixture.act(20, SECOND, "three are half the time", |store, acting| {
        let new = NewGoal {
            text: "none over 10",
            same_number: false,
            reading: None,
        };
        let mut runs = Runs::new(store).acting(acting);
        runs.set_lane_goal("trim-tests", &new, at(20)).unwrap();
    });
    let listed = fixture.said(&["report", "decisions"]);
    for (on, why) in [
        (
            r#"goal lane trim-tests: "under 1475" (run 1)"#,
            "landings wait on them",
        ),
        (
            r#"goal lane trim-tests: "under 1475" to "none over 10" (run 1)"#,
            "three are half the time",
        ),
    ] {
        let line = listed.lines().find(|line| line.contains(on));
        assert!(
            line.is_some_and(|line| line.contains(why)),
            "{on}: {listed}"
        );
    }
}

#[test]
fn a_changed_setting_is_listed_with_what_it_was_and_became() {
    let mut fixture = Fixture::new();
    fixture.up(0, OWNER_ACTOR, "");
    for (second, by, effort) in [(10, FIRST, Effort::High), (20, SECOND, Effort::Low)] {
        fixture.act(second, by, "the plan is nearly spent", |store, acting| {
            let new = NewSetting {
                worker: None,
                value: SettingValue::Effort(effort),
            };
            let mut runs = Runs::new(store).acting(acting);
            runs.set(SetFor::OpenRun, &[new], at(second)).unwrap();
        });
    }
    let listed = fixture.said(&["report", "decisions"]);
    for on in [
        "settings of run 1: nothing to effort high",
        "settings of run 1: effort high to effort low",
    ] {
        let line = listed.lines().find(|line| line.contains(on));
        assert!(
            line.is_some_and(|line| line.contains("the plan is nearly spent")),
            "{on}: {listed}"
        );
    }
}

#[test]
fn a_run_with_nothing_decided_for_the_owner_says_so() {
    let mut fixture = Fixture::new();
    let decisions = ["report", "decisions"];
    assert_eq!(
        fixture.said(&decisions),
        "no run has started, so no decision was made for the operator in one\n"
    );
    fixture.up(0, OWNER_ACTOR, "");
    assert_eq!(
        fixture.said(&decisions),
        "no decision was made for the operator in run 1\n"
    );
    assert_eq!(
        fixture.said(&["report", "decisions", "--by", SECOND]),
        "overseer-2 made no decision in run 1\n"
    );
    let refused = wf(fixture.temp.path(), &["report", "decisions", "--run", "9"]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains('9'));
}

#[test]
fn an_empty_report_of_the_operators_own_decisions_names_the_operator() {
    let mut fixture = Fixture::new();
    fixture.up(0, FIRST, "start the run");
    assert_eq!(
        fixture.said(&["report", "decisions", "--by", OWNER_ACTOR]),
        "the operator made no decision in run 1\n"
    );
}

#[test]
fn decisions_json_keeps_its_documented_shape() {
    let fixture = Fixture::two_runs();
    let shown: Value =
        serde_json::from_str(&fixture.said(&["--json", "report", "decisions"])).unwrap();
    let shown = format!("{}\n", serde_json::to_string_pretty(&shown).unwrap());
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/decisions.json");
    if std::env::var_os("WF_UPDATE_SNAPSHOTS").is_some() {
        std::fs::write(&path, &shown).unwrap();
    }
    let held = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        held == shown,
        "the --json shape of report decisions changed from {}; the report at the end of a run reads it, so change it on purpose: rerun with WF_UPDATE_SNAPSHOTS=1 to write the new shape and review the diff\n{shown}",
        path.display()
    );
}

#[test]
fn an_exemption_is_listed_by_its_issue_until_that_has_a_unit() {
    let mut fixture = Fixture::new();
    fixture.up(0, OWNER_ACTOR, "");
    fixture.act(10, FIRST, "it ends the conflicts", |store, acting| {
        Tracker::new(store)
            .acting(acting)
            .exempt("github:o/r#7", at(10))
            .unwrap();
    });
    let said = fixture.said(&["report", "decisions"]);
    let line = said.lines().last().unwrap();
    assert_eq!(
        line.split_whitespace()
            .skip(1)
            .collect::<Vec<_>>()
            .join(" "),
        "overseer-1 exempt github:o/r#7 it ends the conflicts"
    );
}

#[test]
fn a_priority_kept_for_an_issue_with_no_unit_is_listed_by_the_issue() {
    let mut fixture = Fixture::new();
    fixture.up(0, OWNER_ACTOR, "");
    fixture.act(10, FIRST, "it blocks the most", |store, acting| {
        Tracker::new(store)
            .acting(acting)
            .prioritize_issue("github:o/r#7", tracker::NewPriority::First, at(10))
            .unwrap();
    });
    let said = fixture.said(&["report", "decisions"]);
    assert!(
        said.lines().last().unwrap().contains("github:o/r#7")
            && said.contains("it blocks the most"),
        "{said}"
    );
}

#[test]
fn a_changed_machine_limit_is_listed_with_both_values() {
    let mut fixture = Fixture::new();
    fixture.up(0, OWNER_ACTOR, "");
    fixture.act(10, FIRST, "builds swap", |_, acting| {
        let changed = LimitChanged {
            limit: String::from("slots.heavy"),
            before: Some(String::from("2")),
            after: None,
        };
        log_limit_changed(acting, OwnerAction::UnsetMachineLimit, &changed);
    });
    let said = fixture.said(&["report", "decisions"]);
    let line = said.lines().last().unwrap();
    assert_eq!(
        line.split_whitespace()
            .skip(1)
            .collect::<Vec<_>>()
            .join(" "),
        "overseer-1 unset_machine_limit machine limit slots.heavy: 2 to not set builds swap"
    );
}

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use rusqlite::{Connection, params};
use support::{answers, succeeds, wfactory};
use wf::{Value, json};

const HOUR: i64 = 3_600_000;

#[allow(
    clippy::disallowed_methods,
    reason = "the binary counts --since back from its own clock"
)]
fn now_millis() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

struct Fixture {
    state: tempfile::TempDir,
    log: Connection,
    journal: Connection,
    now: i64,
}

struct Sizes {
    rules: u64,
    prompt: u64,
    inputs: u64,
    handed: u64,
    tools: u64,
    instructions: u64,
}

const SMALL: Sizes = Sizes {
    rules: 100,
    prompt: 1000,
    inputs: 50,
    handed: 3000,
    tools: 7000,
    instructions: 300,
};
const MIDDLE: Sizes = Sizes {
    rules: 200,
    prompt: 1100,
    inputs: 4000,
    handed: 3500,
    tools: 7100,
    instructions: 310,
};
const LARGE: Sizes = Sizes {
    rules: 900,
    prompt: 9000,
    inputs: 5000,
    handed: 12000,
    tools: 7900,
    instructions: 390,
};

impl Fixture {
    fn new() -> Fixture {
        let state = tempfile::tempdir().unwrap();
        let log = wf::log_path(state.path());
        drop(logdb::open(&log, "fixture".into(), |error| panic!("{error}")).unwrap());
        let database = state.path().join(wf::DATABASE_FILE);
        drop(store::Store::open(&database, uuid::Uuid::from_u128(1)).unwrap());
        let journal = Connection::open(database).unwrap();
        journal.pragma_update(None, "foreign_keys", false).unwrap();
        Fixture {
            log: Connection::open(log).unwrap(),
            journal,
            state,
            now: now_millis(),
        }
    }

    fn event(&self, name: &str, at: i64, fields: &Value) {
        self.log
            .execute(
                "INSERT INTO event (at, level, target, name, invocation, fields) VALUES (?1, 'INFO', 'fixture', ?2, 'fixture', ?3)",
                params![at * 1000, name, fields.to_string()],
            )
            .unwrap();
    }

    fn given(&self, unit: i64, at: i64, arm: &str, sizes: &Sizes) {
        self.event(
            "arm.given",
            at,
            &json!({
                "unit": unit, "attempt": 1, "arm": arm, "rules_bytes": sizes.rules,
                "prompt_bytes": sizes.prompt, "first_inputs_bytes": sizes.inputs,
            }),
        );
    }

    fn step(&self, id: i64, unit: i64, kind: &str, at: i64) {
        self.journal
            .execute(
                "INSERT INTO effect (id, unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, 1, ?1, ?3, '{}', ?4)",
                params![id, unit, kind, at],
            )
            .unwrap();
    }

    fn selected(&self, unit: i64, at: i64, prompt_bytes: Option<u64>) {
        let fields = json!({"unit": unit, "attempt": 1, "prompt_bytes": prompt_bytes});
        self.event("worker.selected", at, &fields);
    }

    fn offered(&self, id: i64, unit: i64, at: i64, sizes: &Sizes) {
        self.event(
            "tools.offered",
            at,
            &json!({
                "unit": unit, "attempt": 1, "effect": id,
                "tool_bytes": sizes.tools, "instruction_bytes": sizes.instructions,
            }),
        );
    }

    fn session(&self, unit: i64, at: i64, arm: &str, sizes: &Sizes) {
        let id = unit * 10;
        self.given(unit, at, arm, sizes);
        self.step(id, unit, "session", at);
        self.selected(unit, at + 1, Some(sizes.handed));
        self.offered(id, unit, at + 2, sizes);
    }

    fn command(&self, args: &[&str]) -> std::process::Command {
        let mut command = wfactory(self.state.path());
        command
            .current_dir(self.state.path())
            .env("WF_STATE_DIR", self.state.path())
            .arg("carried")
            .args(args);
        command
    }

    fn arms(&self, args: &[&str]) -> Vec<Value> {
        let report = answers(self.command(&[args, &["--json"]].concat()));
        report["arms"].as_array().unwrap().clone()
    }

    fn text(&self) -> String {
        String::from_utf8(succeeds(self.command(&[])).stdout).unwrap()
    }
}

fn part<'a>(arm: &'a Value, name: &str) -> &'a Value {
    let parts = arm["parts"].as_array().unwrap();
    parts.iter().find(|part| part["part"] == name).unwrap()
}

#[test]
fn three_sessions_give_each_part_s_median_and_largest_with_the_largest_part_first() {
    let fixture = Fixture::new();
    for (unit, sizes) in [(1, &LARGE), (2, &SMALL), (3, &MIDDLE)] {
        fixture.session(unit, fixture.now - HOUR, "current", sizes);
    }
    let sized = |part: &str, median: u64, largest: u64| json!({"part": part, "sessions": 3, "median": median, "largest": largest});
    assert_eq!(
        fixture.arms(&[]),
        [json!({
            "arm": "current",
            "sessions": 3,
            "parts": [
                sized("tool_descriptions", 7100, 7900),
                sized("first_inputs", 4000, 5000),
                sized("handed_prompt", 3500, 12000),
                sized("harness_prompt", 1100, 9000),
                sized("instructions", 310, 390),
                sized("rules", 200, 900),
            ],
            "wf_adds": 2400,
            "without": {"arm.given": 0, "worker.selected": 0, "tools.offered": 0},
        })]
    );
    assert_eq!(
        fixture.text().trim_end(),
        "current: 3 sessions\n\
         MEDIAN  LARGEST  PART\n\
         7100    7900     tool descriptions\n\
         4000    5000     first inputs\n\
         3500    12000    prompt as handed to the worker\n\
         1100    9000     the harness's whole prompt\n\
         310     390      instructions\n\
         200     900      rules\n\
         wf adds 2400 bytes to the median prompt"
    );
}

#[test]
fn a_session_without_an_event_is_counted_and_left_out_of_that_event_s_medians() {
    let fixture = Fixture::new();
    let at = fixture.now - HOUR;
    fixture.session(1, at, "current", &SMALL);
    fixture.session(2, at, "current", &LARGE);
    fixture.given(3, at, "current", &MIDDLE);
    fixture.step(30, 3, "session", at);
    fixture.selected(3, at + 1, None);
    let arms = fixture.arms(&[]);
    assert_eq!(arms[0]["sessions"], 3);
    assert_eq!(
        part(&arms[0], "tool_descriptions"),
        &json!({"part": "tool_descriptions", "sessions": 2, "median": 7450, "largest": 7900})
    );
    assert_eq!(part(&arms[0], "handed_prompt")["median"], 7500);
    assert_eq!(part(&arms[0], "rules")["median"], 200);
    assert_eq!(
        arms[0]["without"],
        json!({"arm.given": 0, "worker.selected": 1, "tools.offered": 1})
    );
    let shown = fixture.text();
    for said in [
        "current: 3 sessions\n",
        "\n1 session without sizes from worker.selected",
        "\n1 session without sizes from tools.offered",
    ] {
        assert!(shown.contains(said), "{shown}");
    }
    assert!(!shown.contains("arm.given"), "{shown}");
}

#[test]
fn a_replay_a_reconnect_a_review_and_an_unused_fix_add_no_session_and_no_size() {
    let fixture = Fixture::new();
    let at = fixture.now - HOUR;
    fixture.session(1, at, "current", &SMALL);
    fixture.offered(10, 1, at + 3, &LARGE);
    fixture.given(1, at + 4, "current", &SMALL);
    fixture.selected(1, at + 5, None);
    fixture.step(11, 1, "review", at + 6);
    fixture.selected(1, at + 7, Some(90_000));
    fixture.offered(11, 1, at + 8, &LARGE);
    fixture.given(1, at + 9, "current", &LARGE);
    let arms = fixture.arms(&[]);
    assert_eq!(arms.len(), 1);
    assert_eq!(arms[0]["sessions"], 1);
    for (name, bytes) in [
        ("rules", SMALL.rules),
        ("harness_prompt", SMALL.prompt),
        ("first_inputs", SMALL.inputs),
        ("handed_prompt", SMALL.handed),
        ("tool_descriptions", SMALL.tools),
        ("instructions", SMALL.instructions),
    ] {
        assert_eq!(
            part(&arms[0], name),
            &json!({"part": name, "sessions": 1, "median": bytes, "largest": bytes})
        );
    }
}

#[test]
fn a_repair_in_the_same_attempt_is_a_session_with_its_own_sizes() {
    let fixture = Fixture::new();
    let at = fixture.now - HOUR;
    fixture.session(1, at, "current", &SMALL);
    fixture.given(1, at + 10, "current", &LARGE);
    fixture.step(11, 1, "session", at + 11);
    fixture.selected(1, at + 12, Some(LARGE.handed));
    fixture.offered(11, 1, at + 13, &LARGE);
    let arms = fixture.arms(&[]);
    assert_eq!(arms[0]["sessions"], 2);
    for (name, small, large) in [
        ("rules", SMALL.rules, LARGE.rules),
        ("handed_prompt", SMALL.handed, LARGE.handed),
        ("tool_descriptions", SMALL.tools, LARGE.tools),
    ] {
        let part = part(&arms[0], name);
        assert_eq!(part["median"], u64::midpoint(small, large), "{name}");
        assert_eq!(part["largest"], large, "{name}");
    }
}

#[test]
fn each_arm_is_reported_apart_and_since_leaves_out_sessions_that_started_earlier() {
    let fixture = Fixture::new();
    fixture.session(1, fixture.now - 48 * HOUR, "current", &LARGE);
    fixture.session(2, fixture.now - HOUR, "current", &SMALL);
    fixture.session(3, fixture.now - HOUR, "minimal", &MIDDLE);
    fixture.step(40, 4, "session", fixture.now - 48 * HOUR);
    let counted = |arms: &[Value]| -> Vec<(Value, Value)> {
        arms.iter()
            .map(|arm| (arm["arm"].clone(), arm["sessions"].clone()))
            .collect()
    };
    let all = fixture.arms(&[]);
    assert_eq!(
        counted(&all),
        [
            (Value::Null, json!(1)),
            (json!("current"), json!(2)),
            (json!("minimal"), json!(1)),
        ]
    );
    assert_eq!(all[0]["wf_adds"], Value::Null);
    assert_eq!(part(&all[0], "rules")["median"], Value::Null);
    let recent = fixture.arms(&["--since", "2h"]);
    assert_eq!(
        counted(&recent),
        [(json!("current"), json!(1)), (json!("minimal"), json!(1))]
    );
    assert_eq!(part(&recent[0], "rules")["largest"], SMALL.rules);
    let shown = fixture.text();
    assert!(
        shown.starts_with("no arm on record: 1 session\n"),
        "{shown}"
    );
    assert!(
        shown.contains(
            "\nwhat wf adds to the prompt is unknown\n1 session without sizes from arm.given\n"
        ),
        "{shown}"
    );
}

#[test]
fn a_factory_that_ran_no_session_says_so() {
    let fixture = Fixture::new();
    assert_eq!(fixture.text().trim_end(), "no sessions");
    assert!(fixture.arms(&[]).is_empty());
}

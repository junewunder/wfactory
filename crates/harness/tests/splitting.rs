#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};
use support::github::{GitHub, tools_in};
use support::runner::Runner;
use support::{EDITED, succeeds};

const APPROVED: [&str; 2] = ["proposed", "wf-ready"];
const NOT_APPROVED: [&str; 1] = ["proposed"];
const PIECES: [&str; 3] = [
    "Read the greeting from a file (#100)",
    "Greet before the page loads (#101)",
    "Greet a returning reader (#102)",
];

struct Rehearsal {
    github: GitHub,
}

impl Rehearsal {
    fn of(split: &Value, then: &str) -> Rehearsal {
        let mut asked = support::issue();
        asked["body"] = json!("The greeting is hard to change. Readers leave before it.");
        asked["labels"] = json!([{"name": "small"}]);
        let github = GitHub::with_issue(asked);
        let messages = [
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "split", "arguments": split}}),
        ];
        github.sessions_ask_their_server(&messages, then);
        Rehearsal { github }
    }

    fn asks_first(split: &Value, once_answered: &str) -> Rehearsal {
        let rehearsal = Rehearsal::of(split, "outcome=needs");
        let world = &rehearsal.github.world;
        let asks = json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "ask_owner", "arguments": {"question": "May I split this, or do you want it whole?"}}});
        std::fs::write(world.at("asks"), format!("{asks}\n")).unwrap();
        let declares = std::fs::read_to_string(world.at("edit")).unwrap();
        world.workers_edit_by(&format!(
            r#"if [ -f '{answers}' ]; then
{once_answered}
else
{declares}
"$wf" mcp < '{asks}'
fi"#,
            answers = world.at("answers").display(),
            asks = world.at("asks").display(),
        ));
        rehearsal
    }

    fn loses_its_approval_during_the_session(&self) {
        let world = &self.github.world;
        let shown = world.at("gh/issue_text");
        let mut asked: Value = serde_json::from_slice(&std::fs::read(&shown).unwrap()).unwrap();
        asked["labels"] = json!([{"name": "small"}]);
        std::fs::write(world.at("unapproved"), asked.to_string()).unwrap();
        let declares = std::fs::read_to_string(world.at("edit")).unwrap();
        world.workers_edit_by(&format!(
            "{declares}\ncp '{}' '{}'",
            world.at("unapproved").display(),
            shown.display()
        ));
    }

    fn lane(&self) -> Command {
        self.github.runs(&["lane", "--name", "t", "--once"])
    }

    fn works(&self) -> &Rehearsal {
        succeeds(self.lane());
        self
    }

    fn answers(&self) -> (Vec<String>, Value) {
        let answers = self.github.answers_of_their_server();
        let [listed, called] = answers.as_slice() else {
            panic!("{answers:#?}");
        };
        (tools_in(listed), called.clone())
    }

    fn ended(&self) -> (String, String) {
        let unit = self.github.unit();
        let last = unit["transitions"].as_array().unwrap().last().unwrap();
        let text = |field: &str| last[field].as_str().unwrap().to_owned();
        (text("to"), text("note"))
    }

    fn filed_each_piece_once_and_finished_as_split(&self, labels: [&[&str]; 3]) {
        let (state, note) = self.ended();
        assert_eq!(state, "done", "{note}");
        assert_eq!(note, format!("finished: split into {}", PIECES.join(", ")));
        let filed: Vec<(Value, Value)> = self
            .github
            .pieces("issues")
            .as_array()
            .unwrap()
            .iter()
            .map(|issue| (issue["title"].clone(), issue["labels"].clone()))
            .collect();
        let titles = [
            "Read the greeting from a file",
            "Greet before the page loads",
            "Greet a returning reader",
        ];
        let expected: Vec<(Value, Value)> = titles
            .iter()
            .zip(labels)
            .map(|(title, labels)| {
                let labels: Vec<Value> =
                    labels.iter().map(|name| json!({ "name": name })).collect();
                (json!(title), json!(labels))
            })
            .collect();
        assert_eq!(filed, expected);
        assert_eq!(
            self.github.pieces("links"),
            json!({
                "issues/42/sub_issues": [9100, 9101, 9102],
                "issues/101/dependencies/blocked_by": [9100]
            })
        );
        let approvals = labels.iter().filter(|labels| **labels == APPROVED).count();
        let writes = self.github.writes_to_issues();
        let (before, last) = writes.split_at(7);
        assert!(
            last.len() == approvals
                && last.iter().all(|call| call.contains("/labels "))
                && !before.iter().any(|call| call.contains("wf-ready")),
            "File three pieces, then four links, then approve {approvals} pieces, and leave the split issue open with its labels: {writes:#?}"
        );
        assert_eq!(
            self.github.steps(),
            ["claim", "work"],
            "Gate, review and land nothing: {:#?}",
            self.github.world.calls()
        );
        assert_eq!(self.github.greeting_on_main(), None);
    }

    fn worked_the_issue_whole(&self) {
        assert_eq!(
            self.github.steps(),
            ["claim", "work", "gate", "review", "status", "pull request"],
            "{:#?}",
            self.github.unit()
        );
        self.filed_nothing();
    }

    fn filed_nothing(&self) {
        assert_eq!(self.github.pieces("issues"), Value::Null);
        assert_eq!(self.github.writes_to_issues(), Vec::<String>::new());
    }
}

fn split() -> Value {
    json!({
        "issue": {"repo": "o/r", "number": 42},
        "pieces": [
            {
                "key": "file",
                "title": "Read the greeting from a file",
                "reason": "The greeting is hard to change.",
                "change": "Load the greeting at startup.",
                "doneWhen": ["A changed file changes the greeting."]
            },
            {
                "key": "sooner",
                "title": "Greet before the page loads",
                "reason": "Readers leave before it.",
                "change": "Send the greeting first.",
                "doneWhen": ["The greeting is the first line sent."],
                "needs": ["file"]
            },
            {
                "key": "returning",
                "title": "Greet a returning reader",
                "reason": "Readers leave before it.",
                "change": "Greet a reader who was here before.",
                "doneWhen": ["A second visit is greeted."],
                "question": "Should a returning reader be greeted in the same words?"
            }
        ]
    })
}

#[test]
fn the_factory_as_it_ships_files_a_split_approves_the_pieces_with_no_question_and_lands_nothing() {
    for then in [
        String::new(),
        format!("echo hello > {EDITED}"),
        String::from("outcome=cant"),
    ] {
        let rehearsal = Rehearsal::of(&split(), &then);
        rehearsal.works();
        let (tools, called) = rehearsal.answers();
        assert!(tools.iter().any(|tool| tool == "split"), "{tools:?}");
        assert_eq!(called["result"]["isError"], false, "{called:#}");
        rehearsal.filed_each_piece_once_and_finished_as_split([
            &APPROVED,
            &APPROVED,
            &NOT_APPROVED,
        ]);
    }
}

#[test]
fn the_split_issue_stays_open_and_approved_and_no_lane_takes_it_again() {
    let rehearsal = Rehearsal::of(&split(), "");
    rehearsal.works().works();
    rehearsal.filed_each_piece_once_and_finished_as_split([&APPROVED, &APPROVED, &NOT_APPROVED]);
}

#[test]
fn a_lane_killed_between_filing_and_approving_and_started_again_finishes_with_nothing_done_twice() {
    let rehearsal = Rehearsal::of(&split(), "");
    let pieces = rehearsal.github.world.at("pieces");
    std::fs::write(pieces.join("holds"), "").unwrap();
    let mut lane = Runner::starts(rehearsal.lane());
    lane.wait_until("the pieces were filed", || pieces.join("filed").exists());
    lane.dies_with_its_lane();
    let (state, note) = rehearsal.ended();
    assert_ne!(state, "done", "{note}");
    let writes = rehearsal.github.writes_to_issues();
    assert!(
        !writes.iter().any(|call| call.contains("wf-ready")),
        "{writes:#?}"
    );
    std::fs::remove_file(pieces.join("holds")).unwrap();
    rehearsal.works();
    rehearsal.filed_each_piece_once_and_finished_as_split([&APPROVED, &APPROVED, &NOT_APPROVED]);
}

#[test]
fn a_split_issue_that_lost_its_approval_during_the_session_approves_no_piece() {
    let rehearsal = Rehearsal::of(&split(), "");
    rehearsal.loses_its_approval_during_the_session();
    rehearsal.works();
    rehearsal.filed_each_piece_once_and_finished_as_split([&NOT_APPROVED; 3]);
}

#[test]
fn a_split_whose_session_asked_the_owner_is_not_filed_over_the_next_sessions_finished_work() {
    let rehearsal = Rehearsal::asks_first(&split(), &format!("echo hello > {EDITED}"));
    let github = &rehearsal.github;
    rehearsal.works();
    let (_, called) = rehearsal.answers();
    assert_eq!(called["result"]["isError"], false, "{called:#}");
    assert_eq!(rehearsal.ended().0, "waiting", "{:#}", github.unit());
    succeeds(github.runs(&["tracker", "answer", "1", "--note", "Keep it whole."]));
    rehearsal.works();
    assert_eq!(
        github.steps(),
        [
            "claim",
            "work",
            "work",
            "gate",
            "review",
            "status",
            "pull request"
        ],
        "{:#?}",
        github.unit()
    );
    rehearsal.filed_nothing();
}

#[test]
fn a_refused_split_leaves_the_session_free_to_finish_the_issue_whole() {
    let mut refused = split();
    refused["pieces"].as_array_mut().unwrap().truncate(1);
    let rehearsal = Rehearsal::of(&refused, &format!("echo hello > {EDITED}"));
    rehearsal.works();
    let (_, called) = rehearsal.answers();
    assert_eq!(called["result"]["isError"], true, "{called:#}");
    assert!(called.to_string().contains("only piece"), "{called:#}");
    rehearsal.worked_the_issue_whole();
}

#[test]
fn an_attempt_that_went_on_before_splits_were_looked_for_keeps_its_session_on_a_build_that_looks() {
    let rehearsal = Rehearsal::of(&json!({}), &format!("echo hello > {EDITED}"));
    let world = &rehearsal.github.world;
    let (gating, go) = (world.at("gating"), world.at("go"));
    world.gate_first(&format!(
        "touch '{}'; go='{}'; {}",
        gating.display(),
        go.display(),
        test_services::wait_in_sh!(until r#"[ -e "$go" ]"#, "the test to let the gate go on")
    ));
    let mut lane = Runner::starts(rehearsal.lane());
    lane.wait_until("the gate began", || gating.exists());
    lane.dies_with_its_lane();
    std::fs::write(&go, "").unwrap();
    forgets_that_it_looked_for_a_split(&world.at("state/state.db"));
    rehearsal.works();
    let worked = rehearsal.github.steps();
    let sessions = worked.iter().filter(|step| **step == "work").count();
    assert_eq!(sessions, 1, "{worked:?}\n{:#}", rehearsal.github.unit());
    rehearsal.filed_nothing();
}

fn forgets_that_it_looked_for_a_split(database: &Path) {
    let sql = rusqlite::Connection::open(database).unwrap();
    let looked: i64 = sql
        .query_row(
            "SELECT seq FROM effect WHERE json_extract(input, '$.name') = 'declared_split'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    sql.execute("DELETE FROM effect WHERE seq = ?1", [looked])
        .unwrap();
    let after: Vec<i64> = sql
        .prepare("SELECT id FROM effect WHERE seq > ?1 ORDER BY seq")
        .unwrap()
        .query_map([looked], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for id in after {
        sql.execute("UPDATE effect SET seq = seq - 1 WHERE id = ?1", [id])
            .unwrap();
    }
}

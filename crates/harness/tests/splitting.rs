#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::process::Command;

use serde_json::{Value, json};
use support::github::GitHub;
use support::runner::{Runner, wait_until};
use support::{EDITED, succeeds};

const SPLITTING: &str = "WFACTORY_REHEARSE_SPLITTING";
const PIECES: [&str; 2] = [
    "Read the greeting from a file (#100)",
    "Greet before the page loads (#101)",
];

struct Rehearsal {
    github: GitHub,
    splitting: bool,
}

impl Rehearsal {
    fn of(split: &Value, splitting: bool, then: &str) -> Rehearsal {
        let mut asked = support::issue();
        asked["body"] = json!("The greeting is hard to change. Readers leave before it.");
        let github = GitHub::with_issue(asked);
        let world = &github.world;
        let messages = [
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "split", "arguments": split}}),
        ];
        std::fs::write(
            world.at("messages"),
            messages.map(|message| format!("{message}\n")).concat(),
        )
        .unwrap();
        world.workers_edit_by(&format!(
            r#"wf=$(eval "set -- $WF_SUBMIT"; echo "$1")
"$wf" mcp < '{}' > '{}'
{then}"#,
            world.at("messages").display(),
            world.at("answers").display(),
        ));
        Rehearsal { github, splitting }
    }

    fn asks_first(split: &Value, once_answered: &str) -> Rehearsal {
        let rehearsal = Rehearsal::of(split, true, "outcome=needs");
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

    fn lane(&self) -> Command {
        let mut lane = self.github.runs(&["lane", "--name", "t", "--once"]);
        if self.splitting {
            lane.env(SPLITTING, "on");
        }
        lane
    }

    fn works(&self) -> &Rehearsal {
        succeeds(self.lane());
        self
    }

    fn answers(&self) -> (Vec<String>, Value) {
        let told = std::fs::read_to_string(self.github.world.at("answers")).unwrap();
        let answers: Vec<Value> = told
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let [listed, called] = answers.as_slice() else {
            panic!("{answers:#?}");
        };
        let tools = listed["result"]["tools"].as_array().unwrap();
        let names = tools
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect();
        (names, called.clone())
    }

    fn ended(&self) -> (String, String) {
        let unit = self.github.unit();
        let last = unit["transitions"].as_array().unwrap().last().unwrap();
        let text = |field: &str| last[field].as_str().unwrap().to_owned();
        (text("to"), text("note"))
    }

    fn writes_to_issues(&self) -> Vec<String> {
        self.github
            .world
            .gh_calls()
            .into_iter()
            .filter(|call| {
                call.starts_with("issue ")
                    && !call.starts_with("issue view ")
                    && !call.starts_with("issue list ")
                    || call.contains("POST repos/o/r/issues")
            })
            .collect()
    }

    fn filed_each_piece_once_and_finished_as_split(&self) {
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
        let proposed = |title: &str| (json!(title), json!([{"name": "proposed"}]));
        assert_eq!(
            filed,
            [
                proposed("Read the greeting from a file"),
                proposed("Greet before the page loads")
            ]
        );
        assert_eq!(
            self.github.pieces("links"),
            json!({
                "issues/42/sub_issues": [9100, 9101],
                "issues/101/dependencies/blocked_by": [9100]
            })
        );
        assert_eq!(
            self.writes_to_issues().len(),
            5,
            "File two pieces and three links, and leave the split issue open with its labels: {:#?}",
            self.writes_to_issues()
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
        assert_eq!(self.writes_to_issues(), Vec::<String>::new());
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
            }
        ]
    })
}

#[test]
fn a_declared_split_files_each_piece_once_and_finishes_the_unit_with_nothing_landed() {
    for then in [
        String::new(),
        format!("echo hello > {EDITED}"),
        String::from("outcome=cant"),
    ] {
        let rehearsal = Rehearsal::of(&split(), true, &then);
        rehearsal.works();
        let (tools, called) = rehearsal.answers();
        assert!(tools.iter().any(|tool| tool == "split"), "{tools:?}");
        assert_eq!(called["result"]["isError"], false, "{called:#}");
        rehearsal.filed_each_piece_once_and_finished_as_split();
    }
}

#[test]
fn the_split_issue_stays_open_and_approved_and_no_lane_takes_it_again() {
    let rehearsal = Rehearsal::of(&split(), true, "");
    rehearsal.works().works();
    rehearsal.filed_each_piece_once_and_finished_as_split();
}

#[test]
fn a_lane_killed_after_the_pieces_are_filed_and_started_again_files_nothing_twice() {
    let rehearsal = Rehearsal::of(&split(), true, "");
    let pieces = rehearsal.github.world.at("pieces");
    std::fs::write(pieces.join("holds"), "").unwrap();
    let lane = Runner::starts(rehearsal.lane());
    wait_until("the pieces were filed", || pieces.join("filed").exists());
    lane.dies_with_its_lane();
    let (state, note) = rehearsal.ended();
    assert_ne!(state, "done", "{note}");
    std::fs::remove_file(pieces.join("holds")).unwrap();
    rehearsal.works();
    rehearsal.filed_each_piece_once_and_finished_as_split();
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
    refused["pieces"].as_array_mut().unwrap().pop();
    let rehearsal = Rehearsal::of(&refused, true, &format!("echo hello > {EDITED}"));
    rehearsal.works();
    let (_, called) = rehearsal.answers();
    assert_eq!(called["result"]["isError"], true, "{called:#}");
    assert!(called.to_string().contains("only piece"), "{called:#}");
    rehearsal.worked_the_issue_whole();
}

#[test]
fn switched_off_no_session_is_offered_the_tool_and_no_call_creates_an_issue() {
    let rehearsal = Rehearsal::of(&split(), false, &format!("echo hello > {EDITED}"));
    rehearsal.works();
    let (tools, called) = rehearsal.answers();
    assert!(tools.iter().any(|tool| tool == "tell_owner"), "{tools:?}");
    assert!(!tools.iter().any(|tool| tool == "split"), "{tools:?}");
    assert!(called["error"].is_object(), "{called:#}");
    rehearsal.worked_the_issue_whole();
}

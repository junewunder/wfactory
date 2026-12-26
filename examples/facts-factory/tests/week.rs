#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::Command;

use jiff::{SignedDuration, Timestamp};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use test_services::command_in_world;

const PERSON: &str = "ada";
const PROMPT: &str = "greet Ada from /home/ada/private/notes.md";
const LIKE_THE_OTHERS: usize = 10;
const EARLIER_WEEKS: std::ops::RangeInclusive<i64> = 1..=4;

#[derive(Clone, Copy, PartialEq)]
enum End {
    Answer,
    Interrupted,
    ProviderError,
    OfANewKind,
}

#[derive(Clone, Copy)]
struct Did {
    headless: bool,
    edits: bool,
    checks: &'static [bool],
    end: End,
}

const USUAL: Did = Did {
    headless: false,
    edits: true,
    checks: &[true],
    end: End::Answer,
};

struct World {
    dir: tempfile::TempDir,
    now: Timestamp,
}

fn reply(id: &str, stop: &str, content: &Value) -> Value {
    json!({"type": "assistant", "message": {
        "id": id, "model": "a-model", "stop_reason": stop, "content": [content]
    }})
}

fn call(id: &str, tool: &str, input: &Value, failed: bool) -> [Value; 2] {
    let said = if failed { "Exit code 1" } else { "fine" };
    [
        reply(
            id,
            "tool_use",
            &json!({"type": "tool_use", "id": id, "name": tool, "input": input}),
        ),
        json!({
            "type": "user",
            "message": {"content": [
                {"type": "tool_result", "tool_use_id": id, "is_error": failed, "content": said}
            ]},
            "toolUseResult": {"stdout": said, "stderr": "", "interrupted": false},
        }),
    ]
}

impl Did {
    fn lines(self) -> Vec<Value> {
        let mut lines = vec![json!({"type": "user", "message": {"content": PROMPT}})];
        if self.edits {
            let edited = json!({"file_path": "/home/ada/private/a.rs"});
            lines.extend(call("edit", "Edit", &edited, false));
        }
        for (n, passes) in self.checks.iter().enumerate() {
            let gate = json!({"command": "make gate"});
            lines.extend(call(&format!("check-{n}"), "Bash", &gate, !passes));
        }
        lines.push(match self.end {
            End::Answer => reply(
                "last",
                "end_turn",
                &json!({"type": "text", "text": "Done."}),
            ),
            End::Interrupted => json!({"type": "user", "message": {"content": [
                {"type": "text", "text": "[Request interrupted by user]"}
            ]}}),
            End::ProviderError => {
                let mut line = reply("last", "end_turn", &json!({"type": "text", "text": "529"}));
                line["isApiErrorMessage"] = json!(true);
                line
            }
            End::OfANewKind => {
                json!({"type": "user", "message": {"content": [{"type": "telepathy"}]}})
            }
        });
        lines
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "the binary counts its weeks back from its own clock, so the test dates its sessions by it too"
)]
fn now() -> Timestamp {
    Timestamp::now()
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
            now: now(),
        };
        for folder in [world.root(), world.state(), world.projects()] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let made = Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(world.root())
            .status()
            .unwrap();
        assert!(made.success());
        drop(logdb::open(&world.log(), "fixture".into(), |error| panic!("{error}")).unwrap());
        world
    }

    fn with_four_usual_weeks() -> World {
        let world = World::new();
        for week in EARLIER_WEEKS {
            world.had("usual", week, LIKE_THE_OTHERS, USUAL);
        }
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn root(&self) -> PathBuf {
        self.at("repo")
    }

    fn state(&self) -> PathBuf {
        self.at("state")
    }

    fn log(&self) -> PathBuf {
        wf::log_path(&self.state())
    }

    fn projects(&self) -> PathBuf {
        self.at("claude")
            .join(lane::PROJECTS_DIR)
            .join(lane::project_dir_name(&self.root()))
    }

    fn writes(&self, session: &str, weeks_ago: i64, lines: &[Value]) {
        let started = self.now - SignedDuration::from_hours(weeks_ago * 7 * 24 + 24);
        let mut text = String::new();
        for (second, line) in lines.iter().enumerate() {
            let mut line = line.clone();
            let at = started + SignedDuration::from_secs(i64::try_from(second).unwrap());
            line["uuid"] = json!(format!("{session}-{second}"));
            line["sessionId"] = json!(session);
            if line["entrypoint"].is_null() {
                line["entrypoint"] = json!("cli");
            }
            line["cwd"] = json!(self.root());
            line["timestamp"] = json!(at.to_string());
            text.push_str(&format!("{line}\n"));
        }
        std::fs::write(self.projects().join(format!("{session}.jsonl")), text).unwrap();
    }

    fn had(&self, name: &str, weeks_ago: i64, sessions: usize, did: Did) {
        let mut lines = did.lines();
        if did.headless {
            for line in &mut lines {
                line["entrypoint"] = json!("sdk-cli");
            }
        }
        for n in 0..sessions {
            self.writes(
                &format!("{PERSON}-{name}-{weeks_ago}-{n}"),
                weeks_ago,
                &lines,
            );
        }
    }

    fn codex_had(&self, sessions: usize, items: &[Value]) {
        let histories = self.at("codex/sessions");
        std::fs::create_dir_all(&histories).unwrap();
        let at = (self.now - SignedDuration::from_hours(24)).to_string();
        for n in 0..sessions {
            let id = format!("{PERSON}-codex-{n}");
            let meta = json!({
                "id": id, "session_id": id, "cwd": self.root(), "source": "cli", "thread_source": "user",
            });
            let mut payloads = vec![
                ("session_meta", meta),
                ("event_msg", json!({"type": "task_started"})),
                (
                    "turn_context",
                    json!({"cwd": self.root(), "model": "a-model"}),
                ),
            ];
            payloads.extend(items.iter().map(|item| {
                let done = json!({"type": "item_completed", "thread_id": id, "item": item});
                ("event_msg", done)
            }));
            payloads.push((
                "event_msg",
                json!({"type": "task_complete", "last_agent_message": "Done."}),
            ));
            let mut text = String::new();
            for (ordinal, (kind, payload)) in payloads.iter().enumerate() {
                let line =
                    json!({"timestamp": at, "ordinal": ordinal, "type": kind, "payload": payload});
                text.push_str(&format!("{line}\n"));
            }
            std::fs::write(histories.join(format!("rollout-{id}.jsonl")), text).unwrap();
        }
    }

    fn lanes_had(&self, weeks_ago: i64, sessions: usize, did: Did) {
        self.had("lane", weeks_ago, sessions, did);
        let log = Connection::open(self.log()).unwrap();
        for n in 0..sessions {
            let session = format!("{PERSON}-lane-{weeks_ago}-{n}");
            let ended = json!({
                "unit": n / 2 + 1, "attempt": 1, "job": weeks_ago * 100 + i64::try_from(n).unwrap(),
                "session": session, "said": "done",
            });
            log.execute(
                "INSERT INTO event (at, level, target, name, invocation, fields)
                 VALUES (0, 'INFO', 'lane', 'session.ended', 'fixture', ?1)",
                params![ended.to_string()],
            )
            .unwrap();
        }
    }

    fn prints(&self, args: &[&str]) -> String {
        let output = command_in_world(env!("CARGO_BIN_EXE_facts-factory"), self.dir.path())
            .args(args)
            .current_dir(self.root())
            .env("WF_STATE_DIR", self.state())
            .env(lane::CONFIG_DIR_VAR, self.at("claude"))
            .env("CODEX_HOME", self.at("codex"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn page(&self) -> Vec<String> {
        let page = self.prints(&["facts", "week"]);
        for private in [PERSON, "Ada", "greet", "private", "/"] {
            assert!(!page.contains(private), "{private} is in: {page}");
        }
        page.lines().map(str::to_owned).collect()
    }

    fn whole(&self) -> Value {
        serde_json::from_str(&self.prints(&["facts", "week", "--json"])).unwrap()
    }
}

#[test]
fn a_factory_reading_changes_finds_how_to_extend_and_schedule_facts_week() {
    let changes = World::new().prints(&["changes", "--after", "270", "--json"]);
    let changes: Value = serde_json::from_str(&changes).unwrap();
    let note = changes["notes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|note| note["changed"].as_str().unwrap().contains("facts week"))
        .expect("add a change note after 270 announcing facts week");
    for name in [
        "Keeping::WEEK",
        "facts::Section",
        "Factory::every",
        "facts::week_page",
    ] {
        assert!(
            note["to_do"].as_str().unwrap().contains(name),
            "explain how to use {name} in the facts week change note"
        );
    }
}

#[test]
fn a_week_like_the_others_says_nothing_unusual_and_gives_the_main_numbers_in_two_lines() {
    let world = World::with_four_usual_weeks();
    world.had("usual", 0, LIKE_THE_OTHERS - 1, USUAL);
    world.had(
        "run",
        0,
        1,
        Did {
            headless: true,
            ..USUAL
        },
    );
    let page = world.page();
    assert!(page[0].starts_with("Agents in this repository, 7 days to "));
    assert_eq!(
        page[1..],
        [
            "nothing unusual",
            "10 sessions: 9 by a person, 1 by a program; 10 of 10 edited a file",
            "0 of 10 checks failed; 0 of 10 sessions ended interrupted, 0 of 10 on a provider error",
        ]
    );
}

#[test]
fn what_changed_is_named_with_the_weeks_before_and_the_page_ends_with_one_thing_to_do() {
    let world = World::with_four_usual_weeks();
    world.had("usual", 0, 5, USUAL);
    let fails = Did {
        checks: &[false, true],
        end: End::Interrupted,
        ..USUAL
    };
    world.had("fails", 0, 4, fails);
    let stops = Did {
        checks: &[false],
        end: End::ProviderError,
        ..USUAL
    };
    world.had("stops", 0, 1, stops);
    assert_eq!(
        world.page()[1..],
        [
            "unlike the weeks before: checks, endings",
            "10 sessions: 10 by a person, 0 by a program; 10 of 10 edited a file",
            "5 of 14 checks failed, and a check passed in 4 of the 5 sessions with a failure; 4 of 10 sessions ended interrupted, 1 of 10 on a provider error",
            "checks that failed: 36% (5 of 14), up from 0% the week before; 0% to 0% in the 4 weeks before",
            "sessions that ended interrupted: 40% (4 of 10), up from 0% the week before; 0% to 0% in the 4 weeks before",
            "to do: see which sessions had failed checks, under CHECKS in facts list --since 7d",
        ]
    );
}

#[test]
fn three_sessions_are_counted_and_nothing_is_concluded_from_them() {
    let world = World::with_four_usual_weeks();
    let fails = Did {
        edits: false,
        checks: &[false],
        end: End::Interrupted,
        ..USUAL
    };
    world.had("fails", 0, 3, fails);
    assert_eq!(
        world.page()[1..],
        [
            "too few sessions to compare with other weeks",
            "3 sessions: 3 by a person, 0 by a program; 0 of 3 edited a file",
            "3 of 3 checks failed, and a check passed in 0 of the 3 sessions with a failure; 3 of 3 sessions ended interrupted, 0 of 3 on a provider error",
        ]
    );
}

#[test]
fn a_first_busy_week_is_compared_with_nothing() {
    let world = World::new();
    world.had("usual", 0, 30, USUAL);
    assert_eq!(world.page()[1], "too few earlier weeks to compare with");
}

#[test]
fn sessions_of_lanes_have_a_line_of_their_own_and_are_in_no_other_number() {
    let world = World::with_four_usual_weeks();
    world.had("usual", 0, LIKE_THE_OTHERS, USUAL);
    for week in EARLIER_WEEKS {
        world.lanes_had(week, 6, USUAL);
    }
    world.lanes_had(0, 6, USUAL);
    let usual = world.page();
    assert_eq!(
        usual[1..],
        [
            "nothing unusual",
            "10 sessions: 10 by a person, 0 by a program; 10 of 10 edited a file",
            "0 of 10 checks failed; 0 of 10 sessions ended interrupted, 0 of 10 on a provider error",
            "lanes: 6 sessions for 3 units; 6 of 6 edited a file; 0 of 6 checks failed; 0 of 6 sessions ended interrupted, 0 of 6 on a provider error; nothing unusual",
        ]
    );

    world.lanes_had(0, 12, USUAL);
    let busier = world.page();
    assert_eq!(busier[1], "unlike the weeks before: lanes");
    assert_eq!(busier[2..4], usual[2..4]);
    assert_eq!(
        busier[5..],
        ["lanes: sessions: 12, up from 6 the week before; 6 to 6 in the 4 weeks before"]
    );
}

#[test]
fn what_could_not_be_read_is_said_and_json_has_every_section_whole() {
    let world = World::with_four_usual_weeks();
    world.had("usual", 0, LIKE_THE_OTHERS, USUAL);
    let of_one = world.projects().join(format!("{PERSON}-usual-0-0.jsonl"));
    let text = std::fs::read_to_string(&of_one).unwrap();
    std::fs::write(&of_one, format!("{{broken\n{text}")).unwrap();
    world.writes(
        "opened-and-left",
        0,
        &[json!({"type": "user", "isMeta": true, "message": {"content": "<command-name>"}})],
    );
    let page = world.page();
    assert_eq!(page[1], "nothing unusual");
    assert_eq!(
        page.last().unwrap(),
        "not known: broken lines of transcripts (1)"
    );
    let whole = world.whole();
    let names: Vec<&str> = whole["sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|section| section["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "sessions",
            "edits",
            "checks",
            "endings",
            "lanes",
            "coverage",
            "added by the factory"
        ]
    );
    let sections = &whole["sections"];
    assert_eq!(
        sections[2]["whole"][0]["weeks_before"],
        json!([{"count": 0, "of": 10}, {"count": 0, "of": 10}, {"count": 0, "of": 10}, {"count": 0, "of": 10}])
    );
    assert_eq!(sections[5]["whole"]["broken_lines"], 1);
    assert_eq!(sections[6]["whole"], json!({"earlier_weeks": 4}));
}

#[test]
fn items_of_a_kind_wf_does_not_know_are_said_beside_the_numbers_they_may_be_missing_from() {
    let world = World::with_four_usual_weeks();
    world.codex_had(
        LIKE_THE_OTHERS,
        &[
            json!({"type": "UserMessage", "id": "u", "content": [{"type": "text", "text": PROMPT}]}),
            json!({"type": "FileChangeRenamed", "id": "e", "status": "completed"}),
            json!({
                "type": "AgentMessage", "id": "a", "phase": "final_answer",
                "content": [{"type": "Text", "text": "Done."}],
            }),
        ],
    );
    assert_eq!(
        world.page()[1..],
        [
            "unlike the weeks before: edits",
            "10 sessions: 10 by a person, 0 by a program; 0 of 10 edited a file",
            "no check is known to have passed or failed; 0 of 10 sessions ended interrupted, 0 of 10 on a provider error",
            "sessions with an edit: 0% (0 of 10), down from 100% the week before; 100% to 100% in the 4 weeks before",
            "not known: items of a new kind in transcripts (10)",
        ]
    );
    let coverage = &world.whole()["sections"][5]["whole"];
    assert_eq!(coverage["items_of_a_new_kind"], 10);
}

#[test]
fn endings_that_are_unknown_are_not_counted_as_good_ones() {
    let world = World::with_four_usual_weeks();
    let unknown = Did {
        end: End::OfANewKind,
        ..USUAL
    };
    world.had("unknown", 0, LIKE_THE_OTHERS, unknown);
    world.lanes_had(0, 6, unknown);
    assert_eq!(
        world.page()[1..],
        [
            "unlike the weeks before: coverage",
            "10 sessions: 10 by a person, 0 by a program; 10 of 10 edited a file",
            "0 of 10 checks failed; no ending is known",
            "lanes: 6 sessions for 3 units; 6 of 6 edited a file; 0 of 6 checks failed; no ending is known; too few earlier weeks to compare with",
            "sessions wf could read only in part: 100% (10 of 10), up from 0% the week before; 0% to 0% in the 4 weeks before",
            "sessions with facts wf could not read: 16",
            "to do: see what wf did not understand, and of which version of the app, with facts formats --since 7d",
        ]
    );
}

#[test]
fn a_week_with_no_known_check_is_not_named_among_the_weeks_compared_with() {
    let world = World::new();
    for week in EARLIER_WEEKS {
        let checks: &[bool] = if week == 2 { &[] } else { &[true] };
        world.had("usual", week, LIKE_THE_OTHERS, Did { checks, ..USUAL });
    }
    world.had("usual", 0, 5, USUAL);
    let fails = Did {
        checks: &[false],
        ..USUAL
    };
    world.had("fails", 0, 5, fails);
    assert_eq!(
        world.page()[4],
        "checks that failed: 50% (5 of 10), up from 0% the week before; 0% to 0% in 3 of the 4 weeks before"
    );
}

#[test]
fn a_factory_makes_the_same_page_on_a_schedule() {
    let world = World::with_four_usual_weeks();
    world.had("usual", 0, LIKE_THE_OTHERS, USUAL);
    world.prints(&["schedule", "run", "week-page"]);
    let written = std::fs::read_to_string(world.state().join("week.txt")).unwrap();
    assert_eq!(written, world.page().join("\n"));
}

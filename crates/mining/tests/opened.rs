#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use facts::OpenedTranscripts;
use mining::{Calls, Draft, FrictionList, Picked, Reason, Sample, StateLog, friction};
use serde_json::{Value, json};

const CHECK: &str = "just check";
const THREAD: &str = "a-thread";

struct Made {
    second: u32,
    tool: &'static str,
    input: Value,
    said: Option<(&'static str, bool)>,
}

fn bash(second: u32, command: &str) -> Made {
    Made {
        second,
        tool: "Bash",
        input: json!({"command": command}),
        said: None,
    }
}

fn at(second: u32) -> String {
    format!("2026-01-01T00:{:02}:{:02}Z", second / 60, second % 60)
}

struct Fixture {
    root: tempfile::TempDir,
    found: Vec<OpenedTranscripts>,
}

impl Fixture {
    fn new() -> Fixture {
        let root = tempfile::tempdir().unwrap();
        wf::add_unit(root.path(), "one", "", "fix").unwrap();
        let fixture = Fixture {
            root,
            found: Vec::new(),
        };
        fixture.logs(|| {});
        fixture
    }

    fn state(&self) -> &Path {
        self.root.path()
    }

    fn logs(&self, write: impl FnOnce()) {
        let (layer, guard) = logdb::open(
            &wf::log_path(self.state()),
            String::from("fixture"),
            |error| panic!("{error}"),
        )
        .unwrap();
        test_log::captured_by(layer, write);
        drop(guard);
    }

    fn happens_at(&self, second: u32) {
        let at: jiff::Timestamp = at(second).parse().unwrap();
        rusqlite::Connection::open(wf::log_path(self.state()))
            .unwrap()
            .execute("UPDATE event SET at = ?1", [at.as_microsecond()])
            .unwrap();
    }

    fn write(&self, name: &str, cwd: &Path, by_subagent: bool, calls: &[Made]) -> PathBuf {
        let mut text = String::new();
        for (n, made) in calls.iter().enumerate() {
            let head = |what: &str, message: Value| {
                json!({
                    "type": what, "uuid": format!("{name}-{n}-{what}"), "sessionId": name,
                    "timestamp": at(made.second), "isSidechain": by_subagent,
                    "entrypoint": "cli", "cwd": cwd, "message": message,
                })
            };
            let id = format!("{name}-{n}");
            let call = head(
                "assistant",
                json!({"model": "a-model", "content": [
                    {"type": "tool_use", "id": id, "name": made.tool, "input": made.input}
                ]}),
            );
            text.push_str(&format!("{call}\n"));
            if let Some((said, failed)) = made.said {
                let answer = head(
                    "user",
                    json!({"content": [
                        {"type": "tool_result", "tool_use_id": id, "is_error": failed, "content": said}
                    ]}),
                );
                text.push_str(&format!("{answer}\n"));
            }
        }
        let path = self.state().join(format!("{name}.jsonl"));
        std::fs::write(&path, text).unwrap();
        path
    }

    fn opens(mut self, session: &str, calls: &[Made], subagents: &[Vec<Made>]) -> Fixture {
        let cwd = Path::new("/w");
        let found = OpenedTranscripts {
            session: session.to_owned(),
            own: self.write(session, cwd, false, calls),
            of_its_subagents: subagents
                .iter()
                .enumerate()
                .map(|(n, calls)| self.write(&format!("agent-{session}-{n}"), cwd, true, calls))
                .collect(),
        };
        self.found.push(found);
        self
    }

    fn takes_the_unit(&self, session: Option<&str>, thread: Option<&str>, commands: &[&str]) {
        let copied_from_the_session = session.filter(|_| thread.is_none());
        self.logs(|| {
            for (n, command) in commands.iter().enumerate() {
                tracing::debug!(
                    name: "session.tool",
                    unit = 1, attempt = 1, thread, session = copied_from_the_session, n,
                    tool = "Bash", input = command,
                    "session.tool"
                );
            }
            tracing::info!(
                name: "session.ended",
                unit = 1, attempt = 1, thread, session, tool_calls = commands.len(),
                "session.ended"
            );
        });
        self.happens_at(3);
    }

    fn lane_ran(&self, job: i64, command: &str) {
        let transcript = json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "name": "Bash", "input": {"command": command}}
        ]}});
        self.logs(|| {
            lane::log_session_ended(&lane::SessionEnded {
                unit: tracker::UnitId(1),
                attempt: 1,
                effect: job,
                job: jobs::JobId(job),
                workspace: Path::new("/w/t1"),
                submit_command: &[],
                said: &lane::Said::Silent,
                transcript: &lane::parse_stream_json(&transcript.to_string()),
            });
        });
    }

    fn calls(&self, picked: Picked) -> Calls {
        StateLog::open(self.state())
            .unwrap()
            .calls_picked(picked, &self.found, None, &[])
            .unwrap()
    }

    fn listed(&self, picked: Picked) -> FrictionList {
        friction(&self.calls(picked))
    }
}

fn counts(list: &FrictionList, title: &str) -> (usize, usize, usize) {
    list.friction
        .iter()
        .find(|friction| friction.title == title)
        .map_or((0, 0, 0), |found| {
            (found.sessions, found.units, found.calls)
        })
}

#[test]
fn an_opened_session_that_took_a_unit_is_counted_once_and_whole() {
    for (session, thread) in [(Some("s"), None), (Some("s"), Some(THREAD))] {
        let fixture = Fixture::new().opens(
            "s",
            &[
                bash(1, CHECK),
                bash(2, CHECK),
                bash(3, CHECK),
                bash(9, "ls"),
            ],
            &[],
        );
        fixture.takes_the_unit(session, thread, &[CHECK, CHECK]);
        let both = fixture.listed(Picked::Both);
        assert_eq!(
            (counts(&both, CHECK), both.coverage.sessions_examined),
            ((1, 1, 3), 1),
            "Leave out the log's copy of a session whose transcript is read: {thread:?}"
        );
        assert_eq!(counts(&fixture.listed(Picked::Opened), CHECK), (1, 1, 3));
        assert_eq!(counts(&fixture.listed(Picked::Lanes), CHECK), (1, 1, 2));
    }
}

#[test]
fn a_thread_whose_session_only_the_store_names_is_still_the_transcripts_session() {
    let fixture = Fixture::new().opens("s", &[bash(1, CHECK), bash(5, CHECK)], &[]);
    fixture.takes_the_unit(None, Some(THREAD), &[CHECK]);
    assert_eq!(
        fixture.listed(Picked::Both).coverage.sessions_examined,
        2,
        "nothing tells yet that the thread is the session"
    );
    rusqlite::Connection::open(fixture.state().join(wf::DATABASE_FILE))
        .unwrap()
        .execute(
            "INSERT INTO opened_session (app, session, thread, checkout, state, reached_by, started_at, seen_at)
             VALUES ('claude-code', 's', ?1, '/w', 'open', 'hooks', 0, 0)",
            [THREAD],
        )
        .unwrap();
    let both = fixture.listed(Picked::Both);
    assert_eq!(both.coverage.sessions_examined, 1);
    assert_eq!(counts(&both, CHECK), (1, 1, 2));
}

#[test]
fn an_opened_session_whose_transcript_is_gone_counts_from_the_log_as_opened() {
    let fixture = Fixture::new();
    fixture.takes_the_unit(Some("gone"), None, &[CHECK, CHECK]);
    fixture.lane_ran(10, CHECK);
    let both = fixture.listed(Picked::Both);
    let groups = both.friction[0].by_group.unwrap();
    assert_eq!((groups.lanes.sessions, groups.opened.sessions), (1, 1));
    assert_eq!(counts(&fixture.listed(Picked::Opened), CHECK), (1, 1, 2));
}

#[test]
fn one_session_with_five_subagents_is_one_session() {
    let subagents: Vec<Vec<Made>> = (0..5).map(|n| vec![bash(n + 2, CHECK)]).collect();
    let fixture = Fixture::new().opens("s", &[bash(1, CHECK)], &subagents);
    let both = fixture.listed(Picked::Both);
    assert_eq!(counts(&both, CHECK), (1, 0, 6));
    assert_eq!(both.coverage.sessions_examined, 1);
}

#[test]
fn a_look_by_one_agent_does_not_end_the_sleep_of_another() {
    let look = |second| Made {
        tool: "mcp__wf__job",
        input: json!({"id": 1}),
        ..bash(second, "")
    };
    let polls = |fixture: Fixture| {
        fixture
            .listed(Picked::Both)
            .named("detour:sleep-poll")
            .map_or(0, |found| found.calls)
    };
    let apart = Fixture::new().opens("s", &[bash(1, "sleep 5"), bash(3, "ls")], &[vec![look(2)]]);
    assert_eq!(polls(apart), 0);
    let through_another =
        Fixture::new().opens("s", &[bash(1, "sleep 5"), look(3)], &[vec![bash(2, "ls")]]);
    assert_eq!(polls(through_another), 1);
}

#[test]
fn both_groups_are_counted_and_one_can_be_picked() {
    let fixture = Fixture::new()
        .opens("a", &[bash(1, CHECK)], &[])
        .opens("b", &[bash(1, CHECK)], &[])
        .opens("c", &[bash(1, "ls")], &[]);
    fixture.lane_ran(10, CHECK);
    let both = fixture.listed(Picked::Both);
    assert_eq!(counts(&both, CHECK), (3, 1, 3));
    let human = both.human();
    for part in ["SESSIONS  LANES   OPENED", "3 of 4    1 of 1  2 of 3"] {
        assert!(human.contains(part), "{human}");
    }
    assert_eq!(counts(&fixture.listed(Picked::Opened), CHECK), (2, 0, 2));

    let lanes = fixture.listed(Picked::Lanes);
    let log_alone = friction(
        &StateLog::open(fixture.state())
            .unwrap()
            .calls(None, &[])
            .unwrap(),
    );
    assert_eq!(lanes, log_alone);
    assert_eq!(
        serde_json::to_value(&lanes).unwrap()["friction"],
        json!([]),
        "one call in one session of a lane is no friction"
    );
    assert!(!lanes.human().contains("OPENED"), "{}", lanes.human());
}

#[test]
fn an_opened_session_is_not_judged_for_what_it_was_offered() {
    let fixture = Fixture::new().opens("s", &[bash(1, CHECK), bash(2, CHECK)], &[]);
    let both = fixture.listed(Picked::Both);
    let [unjudged] = both.unjudged.as_slice() else {
        panic!("{:#?}", both.unjudged);
    };
    assert_eq!(unjudged.reason, Reason::OfferUnknown);
    assert_eq!(unjudged.not_judged_by, [mining::Kind::Detour]);
    assert_eq!(unjudged.opened_session.as_deref(), Some("s"));
    let human = both.human();
    let said = "session s, which someone opened: what it was offered is unknown";
    assert!(human.contains(said), "{human}");
}

#[test]
fn a_session_with_a_line_that_cannot_be_read_is_not_judged() {
    let fixture = Fixture::new().opens("s", &[bash(1, CHECK), bash(2, CHECK)], &[]);
    let path = &fixture.found[0].own;
    let text = std::fs::read_to_string(path).unwrap();
    std::fs::write(path, format!("{text}{{\"type\": \"assis")).unwrap();
    let both = fixture.listed(Picked::Both);
    assert_eq!(counts(&both, CHECK), (0, 0, 0));
    assert_eq!(both.unjudged[0].reason, Reason::CallsMissing);
}

#[test]
fn a_call_carries_its_result_with_the_middle_of_a_long_one_left_out() {
    let long = "x".repeat(5000);
    let long: &'static str = Box::leak(format!("first {long} last").into_boxed_str());
    let answered = |second, said| Made {
        said: Some(said),
        ..bash(second, CHECK)
    };
    let fixture = Fixture::new().opens(
        "s",
        &[
            answered(1, ("Exit code 3\nno recipe", true)),
            answered(2, (long, false)),
            bash(3, CHECK),
        ],
        &[],
    );
    let calls = fixture.calls(Picked::Both);
    let results: Vec<_> = calls.sessions[0]
        .calls
        .iter()
        .map(|call| call.result.as_ref())
        .collect();
    let failed = results[0].unwrap();
    assert_eq!((failed.failed, failed.exit), (true, Some(3)));
    assert_eq!(failed.said, "Exit code 3\nno recipe");
    let kept = &results[1].unwrap().said;
    assert!(kept.starts_with("first ") && kept.ends_with(" last"));
    assert!(kept.len() < 2100, "{}", kept.len());
    assert_eq!(results[2], None);
}

#[test]
fn a_file_is_one_read_whichever_directory_or_tree_a_session_reads_it_from() {
    let tree = "/w/.wf/work/unit-1-a1";
    let read = |second, path: &str| Made {
        tool: "Read",
        input: json!({"file_path": path}),
        ..bash(second, "")
    };
    let mut fixture = Fixture::new().opens("root", &[read(1, "/w/src/a.rs")], &[]);
    let own = fixture.write(
        "taker",
        Path::new("/w"),
        false,
        &[bash(1, "ls"), read(3, &format!("{tree}/src/a.rs"))],
    );
    fixture.found.push(OpenedTranscripts {
        session: String::from("taker"),
        own,
        of_its_subagents: Vec::new(),
    });
    fixture.logs(|| {
        tracing::info!(
            name: "session.ended",
            unit = 1, attempt = 1, session = "taker", workspace = tree, tool_calls = 1,
            "session.ended"
        );
    });
    fixture.happens_at(3);
    assert_eq!(counts(&fixture.listed(Picked::Both), "src/a.rs"), (2, 1, 2));
}

#[test]
fn a_draft_measures_again_the_sessions_it_measured() {
    let fixture =
        Fixture::new()
            .opens("a", &[bash(1, CHECK)], &[])
            .opens("b", &[bash(1, CHECK)], &[]);
    for (picked, flag) in [
        (Picked::Both, "--min-sessions 2`"),
        (Picked::Opened, "--min-sessions 2 --sessions opened`"),
    ] {
        let calls = fixture.calls(picked);
        let name = friction(&calls).friction[0].name.parse().unwrap();
        let text = Draft::of(&calls, &name, 2).unwrap().text();
        assert!(text.contains(flag), "{text}");
        let sample = Sample::of(&calls, &name, 1).unwrap();
        assert_eq!((sample.sessions(), sample.calls()), (2, 2));
    }
}

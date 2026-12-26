#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::process::Command;

use facts::OpenedTranscripts;
use mining::{
    Calls, Draft, Friction, FrictionList, Kind, Picked, Reason, Sample, StateLog, friction,
};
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

fn read_inputs(second: u32) -> Made {
    Made {
        tool: "mcp__wf__read_inputs",
        input: json!({}),
        ..bash(second, "")
    }
}

fn edit(second: u32) -> Made {
    Made {
        tool: "Edit",
        input: json!({"file_path": "/w/src/a.rs", "old_string": "a", "new_string": "b"}),
        ..bash(second, "")
    }
}

fn tree_of(unit: i64) -> String {
    format!("/w/.wf/work/unit-{unit}-a1")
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

    fn has_unit_with_issue(&self, number: u64) -> i64 {
        wf::ensure_unit(
            self.state(),
            &format!("github:o/r#{number}"),
            &tracker::NewUnit {
                title: "one of an issue",
                kind: "issue",
                payload: Some(&json!({"repo": "o/r", "number": number})),
                ..tracker::NewUnit::default()
            },
        )
        .unwrap()
        .id()
        .0
    }

    fn held(&self, session: &str, unit: i64, seconds: RangeInclusive<u32>, calls: &[Made]) {
        let store = rusqlite::Connection::open(self.state().join(wf::DATABASE_FILE)).unwrap();
        let started: jiff::Timestamp = at(*seconds.start()).parse().unwrap();
        store
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                 VALUES (?1, 1, (SELECT COUNT(*) FROM effect), 'session', '{}', ?2)",
                rusqlite::params![unit, started.as_millisecond()],
            )
            .unwrap();
        let effect = store.last_insert_rowid();
        store
            .execute(
                "UPDATE effect SET result = '{}', ended_at = started_at WHERE id = ?1",
                [effect],
            )
            .unwrap();
        self.logs(|| {
            for (n, made) in calls.iter().enumerate() {
                let input = match made.input["command"].as_str() {
                    Some(command) => command.to_owned(),
                    None => made.input.to_string(),
                };
                tracing::debug!(
                    name: "session.tool",
                    unit, attempt = 1, session, n, tool = made.tool, input,
                    "session.tool"
                );
            }
            tracing::info!(
                name: "session.ended",
                unit, attempt = 1, effect, session, tool_calls = calls.len(),
                workspace = tree_of(unit),
                "session.ended"
            );
        });
        let ended: jiff::Timestamp = at(*seconds.end()).parse().unwrap();
        let logged_just_now: jiff::Timestamp = at(3000).parse().unwrap();
        rusqlite::Connection::open(wf::log_path(self.state()))
            .unwrap()
            .execute(
                "UPDATE event SET at = ?1 WHERE at > ?2",
                [ended, logged_just_now].map(jiff::Timestamp::as_microsecond),
            )
            .unwrap();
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
fn an_opened_session_whose_transcript_is_gone_is_one_session_whatever_it_took() {
    let fixture = Fixture::new();
    let other = fixture.has_unit_with_issue(2);
    let read_in = |unit| Made {
        tool: "Read",
        input: json!({"file_path": format!("{}/src/a.rs", tree_of(unit))}),
        ..bash(0, "")
    };
    fixture.held("gone", 1, 1..=10, &[bash(0, CHECK), read_in(1)]);
    fixture.held("gone", other, 20..=30, &[bash(0, "ls"), read_in(other)]);
    fixture.held("gone", other, 40..=50, &[bash(0, CHECK)]);
    for picked in [Picked::Both, Picked::Opened] {
        let calls = fixture.calls(picked);
        let list = friction(&calls);
        assert_eq!(list.coverage.sessions_examined, 1, "{picked}");
        assert_eq!(counts(&list, CHECK), (1, 2, 2), "{picked}");
        assert_eq!(counts(&list, "src/a.rs"), (1, 2, 2), "{picked}");
        let [session] = calls.sessions.as_slice() else {
            panic!("{:#?}", calls.sessions);
        };
        assert_eq!(session.calls_ran, Some(5));
        let numbers: Vec<i64> = session.calls.iter().map(|call| call.logged.n).collect();
        assert_eq!(numbers, [0, 1, 2, 3, 4]);
        let check = list
            .friction
            .iter()
            .find(|found| found.title == CHECK)
            .unwrap();
        assert_eq!(check.examples[0].opened_session.as_deref(), Some("gone"));
        let sample = Sample::of(&calls, &check.name.parse().unwrap(), 0).unwrap();
        assert_eq!((sample.sessions(), sample.calls()), (1, 2));
    }
    let lanes = fixture.listed(Picked::Lanes);
    assert_eq!(lanes.coverage.sessions_examined, 3);
    assert_eq!(counts(&lanes, CHECK), (2, 2, 2));
}

#[test]
fn a_session_joined_from_the_log_is_not_judged_when_the_calls_of_one_part_are_unknown() {
    let fixture = Fixture::new();
    let other = fixture.has_unit_with_issue(2);
    fixture.held("gone", 1, 1..=10, &[bash(0, CHECK), bash(0, CHECK)]);
    fixture.logs(|| {
        tracing::info!(
            name: "session.ended",
            unit = other, attempt = 1, session = "gone",
            "session.ended"
        );
    });
    let both = fixture.listed(Picked::Both);
    assert_eq!(both.coverage.sessions_examined, 1);
    assert_eq!(both.unjudged[0].reason, Reason::CallsMissing);
    assert_eq!(both.unjudged[0].calls_ran, None);
}

fn rereads(fixture: &Fixture) -> usize {
    let list = fixture.listed(Picked::Both);
    assert_eq!(list.coverage.sessions_examined, 1);
    list.named("detour:assignment-reread")
        .map_or(0, |found| found.calls)
}

fn two_units(fixture: &Fixture) -> [i64; 2] {
    [11, 12].map(|number| fixture.has_unit_with_issue(number))
}

#[test]
fn an_opened_session_that_reads_the_assignment_of_each_unit_it_took_once_rereads_none() {
    let units = two_units(&Fixture::new());
    let gathered = |second, unit| {
        let path = format!("{}/.wf-gathered/issue.json", tree_of(unit));
        bash(second, &format!("cat {path}"))
    };
    for calls in [
        [
            bash(1, "gh issue view 11"),
            bash(2, "gh issue view 12"),
            edit(45),
        ],
        [read_inputs(5), read_inputs(25), edit(45)],
        [gathered(5, units[0]), read_inputs(25), edit(45)],
        [read_inputs(5), gathered(15, units[0]), edit(45)],
    ] {
        let fixture = Fixture::new().opens("s", &calls, &[]);
        assert_eq!(two_units(&fixture), units);
        fixture.held("s", units[0], 4..=10, &[]);
        fixture.held("s", units[1], 20..=30, &[]);
        assert_eq!(rereads(&fixture), 0);
    }
    let gone = Fixture::new();
    assert_eq!(two_units(&gone), units);
    gone.held("s", units[0], 4..=10, &[read_inputs(0)]);
    gone.held("s", units[1], 20..=30, &[read_inputs(0), edit(0)]);
    assert_eq!(rereads(&gone), 0);
}

#[test]
fn an_opened_session_that_took_two_units_and_read_one_issue_twice_rereads_it() {
    for again in [bash(6, "gh issue view 11"), read_inputs(6)] {
        let both = bash(1, "gh issue view 11; gh issue view 12");
        let fixture = Fixture::new().opens("s", &[both, again, edit(45)], &[]);
        let units = two_units(&fixture);
        fixture.held("s", units[0], 4..=10, &[]);
        fixture.held("s", units[1], 20..=30, &[]);
        assert_eq!(rereads(&fixture), 1);
    }
    let gone = Fixture::new();
    let units = two_units(&gone);
    let first_again = [bash(0, "gh issue view 11"), read_inputs(0)];
    gone.held("s", units[0], 4..=10, &[read_inputs(0)]);
    gone.held("s", units[1], 20..=30, &first_again);
    assert_eq!(rereads(&gone), 1);
}

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@localhost",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
}

#[test]
fn a_value_in_the_env_file_of_any_tree_a_session_worked_in_or_took_is_hidden() {
    const SAID: &str = "north-velvet-spoon quiet-maple-drum amber-fjord-kite plum-otter-lantern";
    let held = tempfile::tempdir().unwrap();
    let main = held.path().join("main");
    std::fs::create_dir(&main).unwrap();
    std::fs::write(main.join(".gitignore"), ".env\n").unwrap();
    git(&main, &["init", "-q"]);
    git(&main, &["add", "."]);
    git(&main, &["commit", "-q", "-m", "first"]);
    let with_env = |tree: &Path, value: &str| {
        std::fs::write(tree.join(".env"), format!("PHRASE={value}\n")).unwrap();
    };
    let worktree = |name: &str, value: &str| {
        let tree = held.path().join(name);
        let path = tree.display().to_string();
        git(&main, &["worktree", "add", "-q", "--detach", &path]);
        with_env(&tree, value);
        tree
    };
    let moved_into = worktree("moved-into", "north-velvet-spoon");
    let of_a_subagent = worktree("of-a-subagent", "quiet-maple-drum");
    let taken = worktree("taken", "amber-fjord-kite");
    let says = |second| Made {
        said: Some((SAID, false)),
        ..bash(second, &format!("echo {SAID}"))
    };
    let hidden_by = |found: &Fixture| {
        let calls = found.calls(Picked::Both);
        let [session] = calls.sessions.as_slice() else {
            panic!("{:#?}", calls.sessions);
        };
        let shown: Vec<(String, String)> = session
            .calls
            .iter()
            .map(|call| {
                let said = call.result.as_ref().unwrap().said.clone();
                (call.logged.input.clone(), said)
            })
            .collect();
        shown
    };

    let mut fixture = Fixture::new();
    let own = fixture.write("s", &main, false, &[says(1)]);
    let moved = fixture.write("moved", &moved_into, false, &[says(2)]);
    let lines = [&own, &moved].map(|path| std::fs::read_to_string(path).unwrap());
    std::fs::write(&own, lines.concat()).unwrap();
    let subagent = fixture.write("agent-s", &of_a_subagent, true, &[says(3)]);
    fixture.found.push(OpenedTranscripts {
        session: String::from("s"),
        own,
        of_its_subagents: vec![subagent],
    });
    fixture.logs(|| {
        tracing::info!(
            name: "session.ended",
            unit = 1, attempt = 1, session = "s", workspace = %taken.display(), tool_calls = 1,
            "session.ended"
        );
    });
    let shown = "(hidden) (hidden) (hidden) plum-otter-lantern";
    let each = (format!("echo {shown}"), shown.to_owned());
    assert_eq!(hidden_by(&fixture), vec![each; 3]);

    with_env(&main, "plum-otter-lantern");
    let mut fixture = Fixture::new();
    let own = fixture.write("s", &main.join("removed/deeper"), false, &[says(1)]);
    fixture.found.push(OpenedTranscripts {
        session: String::from("s"),
        own,
        of_its_subagents: Vec::new(),
    });
    let shown = "north-velvet-spoon quiet-maple-drum amber-fjord-kite (hidden)";
    let each = (format!("echo {shown}"), shown.to_owned());
    assert_eq!(hidden_by(&fixture), vec![each]);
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

fn fails(second: u32, command: &str, said: &'static str) -> Made {
    Made {
        said: Some((said, true)),
        ..bash(second, command)
    }
}

fn works(second: u32, command: &str) -> Made {
    Made {
        said: Some(("done", false)),
        ..bash(second, command)
    }
}

fn failure_titles(calls: &[Made]) -> Vec<String> {
    let list = Fixture::new().opens("s", calls, &[]).listed(Picked::Both);
    list.friction
        .into_iter()
        .filter(|friction| friction.kind == Kind::CallFailure)
        .map(|friction| friction.title)
        .collect()
}

fn title_of_both(one: &'static str, other: &'static str) -> String {
    let titles = failure_titles(&[fails(1, "deploy up", one), fails(2, "deploy up", other)]);
    let [title] = titles.as_slice() else {
        panic!("{one:?} and {other:?} must be one group, not {titles:#?}");
    };
    title.clone()
}

#[test]
fn failures_that_differ_in_what_varies_are_one_group() {
    for (one, other, title) in [
        (
            "Exit code 2\ncat: /w/a/one.txt: line 14 is not text",
            "Exit code 2\ncat: /w/b/c/two.txt: line 9 is not text",
            "Bash: cat: <path>: line <n> is not text",
        ),
        (
            "Exit code 1\ncat: Makefile: No such file or directory",
            "Exit code 1\ncat: src/a.rs: No such file or directory",
            "Bash: cat: <path>: No such file or directory",
        ),
        (
            "Exit code 1\nerror: run f47ac10b-58cc-4372-a567-0e02b2c3d479 is gone since 2026-01-02T03:04:05Z",
            "Exit code 1\nerror: run a1b2c3d4-aaaa-4bbb-8ccc-0e02b2c3d480 is gone since Thu Dec 24 11:02:03 PM EST 2026",
            "Bash: error: run <id> is gone since <time>",
        ),
        (
            "Exit code 143\nstarting\nCommand timed out after 2m 0s",
            "Exit code 143\nCommand timed out after 45s",
            "Bash: Command timed out after <n>",
        ),
        (
            "Exit code 1\nTraceback (most recent call last):\n  File \"/w/a.py\", line 3, in <module>\n    int(x)\nValueError: row 5 holds no date",
            "Exit code 1\nready\nTraceback (most recent call last):\n  File \"/w/b.py\", line 8, in <module>\nValueError: row 61 holds no date",
            "Bash: ValueError: row <n> holds no date",
        ),
        (
            "<tool_use_error>InputValidationError: Read failed due to the following issue:\nThe required parameter `a` is missing</tool_use_error>",
            "<tool_use_error>InputValidationError: Read failed due to the following issue:\nThe required parameter `b` is missing</tool_use_error>",
            "Bash: InputValidationError: Read failed due to the following issue: The required parameter <text> is missing",
        ),
        (
            "PreToolUse:Bash hook error: [python3 -I \"$HOME/hooks/guard.py\"]: name the process by its number, not 12",
            "PreToolUse:Bash hook error: [python3 -I \"$HOME/hooks/guard.py\"]: name the process by its number, not 7\nor ask",
            "Bash: PreToolUse:Bash hook error: [python3 -I <text>]: name the process by its number, not <n>",
        ),
        (
            "Exit code 3\nno deployment has the number 7\nlist them with deploy list",
            "Exit code 3\nno deployment has the number 12\nlist them with deploy list",
            "Bash: no deployment has the number <n>",
        ),
    ] {
        assert_eq!(title_of_both(one, other), title);
    }
}

#[test]
fn different_errors_of_one_program_are_different_groups() {
    for (one, other) in [
        (
            "Exit code 128\nfatal: not a git repository",
            "Exit code 128\nfatal: bad revision 'x'",
        ),
        (
            "Exit code 1\n{\"code\":\"task_not_found\",\"message\":\"nothing runs\"}",
            "Exit code 1\n{\"code\":\"no_access\",\"message\":\"ask first\"}",
        ),
        (
            "Exit code 1\nerror: \"the store is locked\"",
            "Exit code 1\nerror: \"the store is empty\"",
        ),
    ] {
        let calls = [one, other, one, other];
        let calls: Vec<Made> = (1..)
            .zip(calls)
            .map(|(second, said)| fails(second, "deploy up", said))
            .collect();
        assert_eq!(failure_titles(&calls).len(), 2, "{one}\n{other}");
    }
}

#[test]
fn what_is_no_failure_of_its_own_is_in_no_group() {
    for (command, said) in [
        ("grep -rn nothing src", "Exit code 1"),
        (
            "cat a.txt; grep nothing b.txt",
            "Exit code 1\nthe text of the first file",
        ),
        (
            "cat a.txt; grep -q nothing b.txt && echo found",
            "Exit code 1\nthe text of the first file",
        ),
        (
            "git status; [ -f x ] && cat x",
            "Exit code 1\nnothing to commit, working tree clean",
        ),
        (
            "git status; [[ -f x ]] && cat x",
            "Exit code 1\nnothing to commit, working tree clean",
        ),
        (
            "for f in a b; do cat $f; grep nothing $f; done",
            "Exit code 1\nthe text of the first file",
        ),
        (
            "cat a.txt\nif true; then\n  timeout 5 grep nothing b.txt\nfi",
            "Exit code 1\nthe text of the first file",
        ),
        (
            "set -e; cat a.txt; found=$(grep nothing b.txt); echo found",
            "Exit code 1\nthe text of the first file",
        ),
        (
            "cat a.txt; grep nothing b.txt || exit 1",
            "Exit code 1\nthe text of the first file",
        ),
        (
            "diff a b",
            "Exit code 1\n1c1\n< one line here\n---\n> another line here",
        ),
        (
            "diff old.log new.log",
            "Exit code 1\n1c1\n< error: one thing\n---\n> error: other thing",
        ),
        (
            "cd /w && diff old.log new.log && cat new.log",
            "Exit code 1\n1c1\n< error: one thing\n---\n> error: other thing",
        ),
        (
            "git -C /w diff --exit-code",
            "Exit code 1\n@@ -1 +1 @@\n     error: a thing around it\n-    error: one thing\n+    error: other thing",
        ),
        (
            "git diff /w/a /w/b",
            "Exit code 1\n@@ -1 +1 @@\n-one line here\n+another line here",
        ),
        (
            "git status; git diff --cached --quiet && git commit -m x",
            "Exit code 1\nnothing to commit, working tree clean",
        ),
        (
            "set -o pipefail; cat a.txt; grep nothing b.txt | sort",
            "Exit code 1\nthe text of the first file",
        ),
        (
            "set -euo pipefail; cat a.txt; found=$(grep nothing b.txt | sort); echo found",
            "Exit code 1\nthe text of the first file",
        ),
        (
            "cargo test -p a",
            "Exit code 101\ntest one ... FAILED\n\nfailures:\n    one\n\ntest result: FAILED. 0 passed; 1 failed\n\nerror: test failed, to rerun pass `-p a --lib`",
        ),
        (
            "npm test",
            "Exit code 1\nError: expected three rows but got four",
        ),
        (
            "cd web && make check",
            "Exit code 2\nmake: *** [Makefile:3: check] Error 1",
        ),
        (
            "./run",
            "Exit code 1\nerror[E0308]: mismatched types\n --> src/a.rs:3:5\n\nerror: could not compile `a` (lib) due to 1 previous error",
        ),
        (
            "ls",
            "The user doesn't want to proceed with this tool use. The tool use was rejected",
        ),
        (
            "ls",
            "<tool_use_error>Cancelled: parallel tool call Bash(ls) errored</tool_use_error>",
        ),
    ] {
        let titles = failure_titles(&[fails(1, command, said), fails(2, command, said)]);
        assert_eq!(titles, Vec::<String>::new(), "{command}: {said}");
    }
}

#[test]
fn a_failure_beside_a_search_or_a_comparison_is_still_a_failure() {
    for (command, said, title) in [
        (
            "grep -q one a.txt; deploy up",
            "Exit code 1\nthe queue is full",
            "Bash: the queue is full",
        ),
        (
            "if [ -f x ]; then deploy up; fi",
            "Exit code 1\nthe queue is full",
            "Bash: the queue is full",
        ),
        (
            "grep -q one a.txt && deploy up",
            "Exit code 1\nerror: the queue is full",
            "Bash: error: the queue is full",
        ),
        (
            "diff a b; deploy up",
            "Exit code 1\n1c1\n< error: one thing\n---\n> error: other thing\nerror: the queue is full",
            "Bash: error: the queue is full",
        ),
        (
            "git diff HEAD~1 -- a.rs | git apply -R",
            "Exit code 1\nerror: patch failed: a.rs:3\nerror: a.rs: patch does not apply",
            "Bash: error: <path>: patch does not apply",
        ),
        (
            "git diff | python3 check.py",
            "Exit code 1\nTraceback (most recent call last):\n  File \"/w/check.py\", line 3, in <module>\nValueError: no file is named",
            "Bash: ValueError: no file is named",
        ),
        (
            "diff a b | deploy up",
            "Exit code 1\nthe queue is full",
            "Bash: the queue is full",
        ),
        (
            "grep one a.txt | deploy up",
            "Exit code 1\nthe queue is full",
            "Bash: the queue is full",
        ),
        (
            "for f in a b; do grep one $f; done | deploy up",
            "Exit code 1\nthe queue is full",
            "Bash: the queue is full",
        ),
        (
            "git diff --stat && deploy up",
            "Exit code 1\n a.rs | 2 +-\nthe queue is full",
            "Bash: the queue is full",
        ),
        (
            "git diff --cached --stat && git commit -m x",
            "Exit code 1\n a.rs | 2 +-\nthe message names no issue",
            "Bash: the message names no issue",
        ),
        (
            "comm -12 a b && deploy up",
            "Exit code 1\n\t\tone line\nthe queue is full",
            "Bash: the queue is full",
        ),
        (
            "diff a b",
            "Exit code 2\ndiff: b: No such file or directory",
            "Bash: diff: <path>: No such file or directory",
        ),
    ] {
        let titles = failure_titles(&[fails(1, command, said), fails(2, command, said)]);
        assert_eq!(titles, [title], "{command}");
    }
}

#[test]
fn a_check_that_never_ran_is_a_failure_and_not_the_output_of_a_check() {
    for (command, said, title) in [
        (
            "pytest -q",
            "Exit code 127\nbash: line 1: pytest: command not found",
            "Bash: bash: line <n>: pytest: command not found",
        ),
        (
            "cargo test one two",
            "Exit code 1\nerror: unexpected argument 'two' found\n\nUsage: cargo test [OPTIONS] [TESTNAME]",
            "Bash: error: unexpected argument <text> found",
        ),
    ] {
        let titles = failure_titles(&[fails(1, command, said), fails(2, command, said)]);
        assert_eq!(titles, [title]);
    }
}

#[test]
fn a_token_and_a_home_directory_stay_out_of_a_failures_title() {
    let token = format!("ghp_{}", "a1B2c3D4e5F6".repeat(3));
    let said: &'static str = Box::leak(
        format!(
            "Exit code 1\nfatal: cannot push from /home/quillon with {token} as (~/.netrc) says"
        )
        .into_boxed_str(),
    );
    let list = Fixture::new()
        .opens("a", &[fails(1, "deploy up", said)], &[])
        .opens("b", &[fails(1, "deploy up", said)], &[])
        .listed(Picked::Both);
    let failure = failure_in(&list);
    assert_eq!(
        failure.title,
        "Bash: fatal: cannot push from <path> with (hidden) as (<path>) says"
    );
    let human = format!("{}{}", list.human(), failure.human());
    assert!(
        !human.contains(&token) && !human.contains("quillon"),
        "{human}"
    );
}

fn failure_in(list: &FrictionList) -> &Friction {
    list.friction
        .iter()
        .find(|friction| friction.kind == Kind::CallFailure)
        .unwrap()
}

#[test]
fn three_sessions_that_fail_once_rank_above_one_that_fails_forty_times() {
    const OFTEN: &str = "Exit code 1\nerror: the queue is full";
    const WIDELY: &str = "Exit code 1\nerror: the door is shut";
    let forty: Vec<Made> = (1..=40)
        .map(|second| fails(second, "deploy up", OFTEN))
        .collect();
    let list = Fixture::new()
        .opens("often", &forty, &[])
        .opens("a", &[fails(1, "deploy a", WIDELY)], &[])
        .opens("b", &[fails(1, "deploy b", WIDELY)], &[])
        .opens("c", &[fails(1, "deploy c", WIDELY)], &[])
        .listed(Picked::Both);
    let ranked: Vec<(&str, usize, usize)> = list
        .friction
        .iter()
        .filter(|friction| friction.kind == Kind::CallFailure)
        .map(|friction| (friction.title.as_str(), friction.sessions, friction.calls))
        .collect();
    assert_eq!(
        ranked,
        [
            ("Bash: error: the door is shut", 3, 3),
            ("Bash: error: the queue is full", 1, 40),
        ]
    );
}

#[test]
fn a_failure_shows_what_worked_next_when_most_sessions_did_the_same() {
    const REFUSED: &str = "PreToolUse:Bash hook error: [guard]: give the whole name";
    let asks = |second, input| Made {
        tool: "mcp__wf__github_read",
        input,
        ..works(second, "")
    };
    let after = |nexts: [Made; 3]| {
        let mut fixture = Fixture::new();
        for (session, next) in ["a", "b", "c"].into_iter().zip(nexts) {
            let calls = [
                fails(1, "deploy up", REFUSED),
                fails(2, "deploy again", "Exit code 1\nerror: no"),
                next,
                works(9, "just later"),
            ];
            fixture = fixture.opens(session, &calls, &[vec![works(2, "just beside")]]);
        }
        let list = fixture.listed(Picked::Both);
        let failure = list
            .friction
            .iter()
            .find(|friction| friction.title.contains("give the whole name"))
            .unwrap();
        let next = failure.worked_next.clone();
        if let Some(next) = &next {
            let said = format!("in {} of 3 sessions: {}", next.sessions, next.call);
            assert!(failure.human().contains(&said), "{}", failure.human());
            assert!(list.human().contains(&said), "{}", list.human());
        }
        next.map(|next| (next.call, next.sessions))
    };
    assert_eq!(
        after([
            works(3, "cd /w && deploy up --name one"),
            works(3, "if true; then echo ok; fi; deploy up --name two"),
            works(3, "ls"),
        ]),
        Some((String::from("Bash: deploy up --name <arg>"), 2))
    );
    assert_eq!(
        after([
            asks(3, json!({"number": 1, "kind": "pr"})),
            asks(3, json!({"kind": "issue", "number": 2})),
            works(3, "ls"),
        ]),
        Some((String::from("mcp__wf__github_read with kind, number"), 2))
    );
    let edits = |chars: usize| Made {
        tool: "Edit",
        input: json!({"file_path": "/w/a.rs", "old_string": "a", "new_string": "b".repeat(chars)}),
        ..works(3, "")
    };
    assert_eq!(
        after([edits(1), edits(lane::TOOL_INPUT_CHARS), works(3, "ls")]),
        Some((
            String::from("Edit with file_path, new_string, old_string"),
            2
        ))
    );
    assert_eq!(
        after([works(3, "just a"), works(3, "deploy b"), works(3, "ls")]),
        None
    );
}

#[test]
fn a_failure_can_be_sampled_and_drafted() {
    const SAID: &str = "Exit code 1\nerror: no deployment 7 in /home/quillon/app";
    let session = |second| {
        [
            bash(second, "git status"),
            fails(second + 1, "deploy up", SAID),
            works(second + 2, "deploy list"),
        ]
    };
    let calls = Fixture::new()
        .opens("a", &session(1), &[])
        .opens("b", &session(11), &[])
        .calls(Picked::Both);
    let list = friction(&calls);
    let failure = failure_in(&list);
    let name = failure.name.parse().unwrap();
    let sample = Sample::of(&calls, &name, 1).unwrap();
    assert_eq!((sample.sessions(), sample.calls()), (2, 6));
    assert_eq!(sample.text().matches("\n* 1 ").count(), 2);
    let text = Draft::of(&calls, &name, 2).unwrap().text();
    for part in [
        "# Sessions run into the same failed call (call-failure:",
        "```text\nBash: error: no deployment <n> in <path>\nthe next call that worked, in 2 of 2 sessions: Bash: deploy list\n```",
        "2 of 2 judged sessions",
    ] {
        assert!(text.contains(part), "{text}");
    }
    assert!(!text.contains("quillon"), "{text}");
}

#[test]
fn a_draft_shows_no_home_directory_in_the_call_that_worked_next() {
    for (next, shown) in [
        (
            "gcc -I/home/quillon/include a.c",
            "Bash: gcc -I<path> <path>",
        ),
        (
            "gcc -Wl,-rpath,/home/quillon/lib a.c",
            "Bash: gcc -Wl<path> <path>",
        ),
        (
            r"gcc -L/home/ada\ quillon/lib a.c",
            "Bash: gcc -L<path> <path>",
        ),
        ("tar -C~/quillon -x", "Bash: tar -C<path> -x"),
        (
            "node -e 'show(/home/quillon/a)'",
            "Bash: node: show([path])",
        ),
    ] {
        let session = || {
            [
                fails(1, "deploy up", "Exit code 1\nerror: the door is shut"),
                works(2, next),
            ]
        };
        let calls = Fixture::new()
            .opens("a", &session(), &[])
            .opens("b", &session(), &[])
            .calls(Picked::Both);
        let name = failure_in(&friction(&calls)).name.parse().unwrap();
        let text = Draft::of(&calls, &name, 2).unwrap().text();
        assert!(
            text.contains(&format!("in 2 of 2 sessions: {shown}\n")),
            "{text}"
        );
        assert!(!text.contains("quillon"), "{text}");
    }
}

#[test]
fn a_session_known_from_the_log_alone_is_not_judged_for_failures() {
    const SAID: &str = "Exit code 1\nerror: the door is shut";
    let fixture = Fixture::new().opens(
        "s",
        &[fails(1, "deploy", SAID), fails(2, "deploy", SAID)],
        &[],
    );
    fixture.lane_ran(10, "ls");
    let both = fixture.listed(Picked::Both);
    let failure = failure_in(&both);
    assert_eq!((failure.sessions, failure.coverage.sessions_judged), (1, 1));
    assert_eq!(
        failure.coverage.not_judged[0].reason,
        Reason::ResultsUnknown
    );
    assert_eq!(both.sessions_without_results, 1);
    assert!(
        both.human()
            .contains("the log keeps no results of calls: 1"),
        "{}",
        both.human()
    );
    let lanes = fixture.listed(Picked::Lanes);
    assert!(
        lanes
            .unjudged
            .iter()
            .all(|one| one.reason != Reason::ResultsUnknown)
    );
}

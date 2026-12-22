#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use mining::{Friction, FrictionList, Kind, MAX_EXAMPLES, StateLog, friction};
use serde_json::{Value, json};
use tracing_subscriber::layer::SubscriberExt;

type ToolCall = (String, Value);

fn bash(command: &str) -> ToolCall {
    (String::from("Bash"), json!({"command": command}))
}

fn read(path: &str) -> ToolCall {
    (String::from("Read"), json!({"file_path": path}))
}

fn served(tool: &str, input: Value) -> ToolCall {
    (lane::served_name(tool), input)
}

struct Fixture {
    state: tempfile::TempDir,
}

impl Fixture {
    fn with_units(titles: &[&str]) -> Fixture {
        let state = tempfile::tempdir().unwrap();
        for title in titles {
            wf::add_unit(state.path(), title, "", "fix").unwrap();
        }
        Fixture { state }
    }

    fn log(self, sessions: &[(i64, i64, Vec<ToolCall>)]) -> Fixture {
        let (layer, guard) = logdb::open(
            &wf::log_path(self.state.path()),
            String::from("fixture"),
            |error| panic!("{error}"),
        )
        .unwrap();
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
            for (unit, job, calls) in sessions {
                let transcript: Vec<String> = calls
                    .iter()
                    .map(|(tool, input)| {
                        json!({"type": "assistant", "message": {"content": [
                            {"type": "tool_use", "name": tool, "input": input}
                        ]}})
                        .to_string()
                    })
                    .collect();
                lane::log_session_ended(&lane::SessionEnded {
                    unit: tracker::UnitId(*unit),
                    attempt: 1,
                    effect: *job,
                    job: jobs::JobId(*job),
                    workspace: Path::new(&format!("/w/t{unit}")),
                    submit_command: &["/opt/toy", "submit"].map(String::from),
                    said: &lane::Said::Silent,
                    transcript: &lane::parse_stream_json(&transcript.join("\n")),
                });
            }
        });
        drop(guard);
        self
    }

    fn found(&self) -> FrictionList {
        let log = StateLog::open(self.state.path()).unwrap();
        friction(&log.calls(None, &[]).unwrap())
    }
}

fn titled<'a>(list: &'a FrictionList, kind: Kind, title: &str) -> &'a Friction {
    list.friction
        .iter()
        .find(|friction| friction.kind == kind && friction.title == title)
        .unwrap_or_else(|| panic!("no {kind:?} titled {title} in {list:#?}"))
}

#[test]
fn three_sessions_of_two_units_rank_above_one_session_calling_twenty_times() {
    let fixture = Fixture::with_units(&["one", "two", "three"]).log(&[
        (3, 10, vec![bash("git status"); 20]),
        (1, 11, vec![bash("just check")]),
        (1, 12, vec![bash("just check")]),
        (2, 13, vec![bash("just check")]),
    ]);
    let found = fixture.found();
    let ranked: Vec<_> = found
        .friction
        .iter()
        .map(|friction| {
            (
                friction.title.as_str(),
                friction.sessions,
                friction.units,
                friction.calls,
                friction.sessions_examined,
            )
        })
        .collect();
    assert_eq!(
        ranked,
        [("just check", 3, 2, 3, 4), ("git status", 1, 1, 20, 4)]
    );
}

#[test]
fn units_break_a_tie_of_sessions_before_calls_do() {
    let fixture = Fixture::with_units(&["one", "two"]).log(&[
        (1, 10, vec![bash("git status"); 9]),
        (1, 11, vec![bash("git status"), bash("just check")]),
        (2, 12, vec![bash("just check")]),
    ]);
    let found = fixture.found();
    let titles: Vec<&str> = found.friction.iter().map(|f| f.title.as_str()).collect();
    assert_eq!(titles, ["just check", "git status"]);
}

#[test]
fn examples_come_from_every_session_before_one_session_gives_a_second() {
    let fixture = Fixture::with_units(&["one", "two"]).log(&[
        (1, 10, vec![bash("git status"); 20]),
        (1, 11, vec![bash("git status")]),
        (2, 12, vec![bash("git status")]),
    ]);
    let found = fixture.found();
    let status = titled(&found, Kind::Command, "git status");
    let from: Vec<(Option<&str>, Option<i64>)> = status
        .examples
        .iter()
        .map(|example| (example.unit_title.as_deref(), example.job))
        .collect();
    assert_eq!(from.len(), MAX_EXAMPLES);
    assert_eq!(
        from[..3],
        [
            (Some("one"), Some(10)),
            (Some("one"), Some(11)),
            (Some("two"), Some(12))
        ]
    );
}

#[test]
fn a_call_that_repeats_a_shape_within_itself_is_one_call() {
    let fixture = Fixture::with_units(&["one"]).log(&[(
        1,
        10,
        vec![bash("git status && git status"), bash("git status")],
    )]);
    let found = fixture.found();
    let status = titled(&found, Kind::Command, "git status");
    assert_eq!((status.calls, status.examples.len()), (2, 2));
}

#[test]
fn every_kind_is_found_and_counted_as_report_tools_counts_it() {
    let calls = |tree: &str, literal: &str| {
        vec![
            bash(&format!("cargo test -p {literal} | tail -n 5")),
            bash(&format!("python3 -c 'print(\"{literal}\")'")),
            read(&format!("{tree}/src/a.rs")),
            bash("cat src/b.rs"),
            served(lane::RUN_CHECK_TOOL, json!({"check": "gate"})),
            served(
                lane::START_JOB_TOOL,
                json!({"name": "test", "target": "-p lane --lib"}),
            ),
            bash("/opt/toy submit --outcome done"),
        ]
    };
    let fixture = Fixture::with_units(&["one", "two"]).log(&[
        (1, 10, calls("/w/t1", "x")),
        (2, 11, calls("/w/t2", "y")),
        (2, 11, calls("/w/t2", "z")),
    ]);
    let found = fixture.found();
    let kinds: BTreeSet<Kind> = found.friction.iter().map(|f| f.kind).collect();
    assert_eq!(kinds.len(), 4, "{found:#?}");
    assert!(
        found.friction.iter().all(|f| !f.title.contains("submit")),
        "{found:#?}"
    );
    titled(&found, Kind::Read, "src/a.rs");
    titled(&found, Kind::Request, "start_job test -p lane --lib");

    let log = wf::log_path(fixture.state.path());
    let store = fixture.state.path().join(wf::DATABASE_FILE);
    let reader = logdb::Reader::open(&log, Some(&store)).unwrap();
    let sources = wf::report::load(&reader, true, fixture.state.path(), None).unwrap();
    let report = wf::report::tools_report(&sources, None, usize::MAX);
    assert_eq!(report.kinds.len(), 1);
    let tools = &report.kinds[0];
    assert_eq!(found.sessions_examined, tools.sessions);
    let reported: BTreeMap<(Kind, &str), (usize, usize)> = [
        (Kind::Command, &tools.commands),
        (Kind::InlineScript, &tools.inline_scripts),
        (Kind::Read, &tools.reads),
        (Kind::Request, &tools.requests),
    ]
    .into_iter()
    .flat_map(|(kind, recurring)| {
        recurring
            .iter()
            .map(move |item| ((kind, item.shape.as_str()), (item.sessions, item.calls)))
    })
    .collect();
    let mined: BTreeMap<(Kind, &str), (usize, usize)> = found
        .friction
        .iter()
        .map(|f| ((f.kind, f.title.as_str()), (f.sessions, f.calls)))
        .collect();
    assert_eq!(
        mined, reported,
        "Count what recurs as report tools does, or the two lists disagree on one log"
    );
}

#[test]
fn a_name_is_the_kind_and_eight_hex_digits_of_the_title_alone() {
    let first = Fixture::with_units(&["one"]).log(&[(1, 10, vec![bash("git status"); 2])]);
    let second = Fixture::with_units(&["other"]).log(&[(1, 77, vec![bash("git status"); 7])]);
    let name = first.found().friction[0].name.clone();
    assert_eq!(name, second.found().friction[0].name);
    let hash = name.strip_prefix("command:").unwrap();
    assert!(
        hash.len() == 8 && hash.chars().all(|c| c.is_ascii_hexdigit()),
        "{name}"
    );
}

#[test]
fn a_log_without_calls_says_nothing_recurs() {
    let fixture = Fixture::with_units(&["one"]).log(&[]);
    assert_eq!(
        fixture.found().human(),
        "sessions examined: 0\nnothing recurs"
    );
}

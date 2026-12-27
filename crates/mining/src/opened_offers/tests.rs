use std::path::Path;

use facts::OpenedTranscripts;
use jiff::{SignedDuration, Timestamp};
use lane::{EachPackage, OperatorCheck, Run, RunCheck};
use serde_json::{Value, json};

use super::{Enough, OfferedToOpened, PieceUse, Standing};
use crate::calls::StateLog;
use crate::opened::Picked;
use crate::repo_pieces::{PieceKind, RepoPieces};

const SESSIONS: usize = 10;
const WORK_TREE: &str = "/w";

fn check(name: &str, command: &[&str]) -> OperatorCheck {
    OperatorCheck::from(RunCheck {
        name: name.to_owned(),
        command: command.iter().map(|word| (*word).to_owned()).collect(),
        time_limit: SignedDuration::from_mins(1),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: None,
        red_at_base: None,
        must_run_tests: lane::MustRunTests::Never,
    })
}

fn of_each_package(name: &str, command: &[&str]) -> OperatorCheck {
    check(name, command)
        .for_each_package(EachPackage::of_javascript())
        .unwrap()
}

fn asks_for(check: &str) -> Value {
    json!({"name": "mcp__wf__run_check", "input": {"check": check}})
}

fn in_the_shell(command: &str) -> Value {
    json!({"name": "Bash", "input": {"command": command}})
}

fn made(session: &str, call: &Value, said: &str) -> String {
    let line = |kind: &str, content: Value| {
        json!({
            "type": kind, "uuid": format!("{session}-{kind}"), "sessionId": session,
            "timestamp": "2026-01-01T00:00:00Z", "entrypoint": "cli", "cwd": WORK_TREE,
            "message": {"model": "a-model", "content": [content]},
        })
    };
    let mut called = call.clone();
    called["type"] = json!("tool_use");
    called["id"] = json!("call");
    let answer = json!({"type": "tool_result", "tool_use_id": "call", "content": said});
    format!("{}\n{}\n", line("assistant", called), line("user", answer))
}

fn is_offered(state: &Path, session: &str, here: &RepoPieces) {
    rusqlite::Connection::open(state.join(wf::DATABASE_FILE))
        .unwrap()
        .execute(
            "INSERT INTO opened_session (app, session, checkout, state, reached_by, started_at, seen_at)
             VALUES ('claude-code', ?1, ?2, 'open', 'both', 0, 0)",
            [session, WORK_TREE],
        )
        .unwrap();
    let names = |commands: &[crate::NamedCommand]| {
        let names: Vec<&str> = commands.iter().map(|one| one.name.as_str()).collect();
        json!(names).to_string()
    };
    let log = rusqlite::Connection::open(wf::log_path(state)).unwrap();
    let opened_session: i64 = log
        .query_row("SELECT COUNT(*) / 2 + 1 FROM event", [], |row| row.get(0))
        .unwrap();
    for (name, fields) in [
        (
            "mcp.owner_session_started",
            json!({"owner_session": session, "opened_session": opened_session}),
        ),
        (
            "tools.offered",
            json!({
                "owner_session": session, "tools": "[]",
                "checks": names(&here.commands.checks), "jobs": names(&here.commands.jobs),
            }),
        ),
    ] {
        log.execute(
            "INSERT INTO event (at, level, target, name, fields, invocation)
             VALUES (0, 'INFO', 'a-test', ?1, ?2, 'fixture')",
            [name, &fields.to_string()],
        )
        .unwrap();
    }
}

fn ten_sessions_that(call: &Value, said: &str, checks: &[OperatorCheck]) -> OfferedToOpened {
    let state = tempfile::tempdir().unwrap();
    wf::add_unit(state.path(), "one", "", "fix").unwrap();
    let (_, guard) = logdb::open(
        &wf::log_path(state.path()),
        String::from("fixture"),
        |error| panic!("{error}"),
    )
    .unwrap();
    drop(guard);
    let here = RepoPieces::offered_in(None, checks, &[]).unwrap();
    let mut found = Vec::new();
    for n in 0..SESSIONS {
        let session = format!("s{n}");
        let own = state.path().join(format!("{session}.jsonl"));
        std::fs::write(&own, made(&session, call, said)).unwrap();
        is_offered(state.path(), &session, &here);
        found.push(OpenedTranscripts {
            session,
            own,
            of_its_subagents: Vec::new(),
        });
    }
    let log = StateLog::open(state.path()).unwrap();
    let calls = log.calls_picked(Picked::Opened, &found, None, &[]).unwrap();
    let until: Timestamp = "2026-02-01T00:00:00Z".parse().unwrap();
    let enough = Enough {
        sessions: SESSIONS,
        days: 7,
    };
    log.offered_to_opened(&calls, &here, (None, until), &enough, None)
        .unwrap()
}

fn standing(found: &OfferedToOpened, kind: PieceKind, name: &str) -> Standing {
    let is_it = |one: &&PieceUse| one.piece.kind == kind && one.piece.name == name;
    found.pieces.iter().find(is_it).unwrap().standing
}

fn standings(call: &Value, checks: &[OperatorCheck]) -> Vec<Standing> {
    let found = ten_sessions_that(call, "", checks);
    checks
        .iter()
        .map(|check| standing(&found, PieceKind::Check, &check.run.name))
        .collect()
}

#[test]
fn a_check_with_a_colon_in_its_name_is_used_when_asked_for_and_the_one_named_like_its_start_is_not()
{
    let plain = [
        check("test", &["just", "test"]),
        check("test:core", &["just", "core"]),
    ];
    let as_asked = [Standing::Unused, Standing::Used];
    assert_eq!(standings(&asks_for("test:core"), &plain), as_asked);
    let needed = "Checks this change calls for: 1.\n- the check test:core passed. It ran 3s.";
    let found = ten_sessions_that(&asks_for(lane::ALL_NEEDED), needed, &plain);
    for (name, stands) in ["test", "test:core"].into_iter().zip(as_asked) {
        assert_eq!(standing(&found, PieceKind::Check, name), stands, "{name}");
    }
    let each = [
        of_each_package("test", &["just", "test", "{package}"]),
        check("lint", &["just", "lint"]),
    ];
    assert_eq!(
        standings(&asks_for("test:web"), &each),
        [Standing::Used, Standing::Unused]
    );
}

#[test]
fn a_check_on_each_package_is_done_by_hand_only_where_all_of_its_command_was_typed() {
    let filtered = [
        of_each_package("test", &["pnpm", "--filter", "{package}", "test"]),
        of_each_package("lint", &["pnpm", "--filter", "{package}", "lint"]),
        of_each_package("types", &["npm", "run", "types", "--prefix={directory}"]),
        of_each_package("build", &["sh", "-c", "cd {directory} && just build"]),
        of_each_package(
            "docs",
            &["sh", "-c", "cd {directory} && just \"$@\"", "sh", "docs"],
        ),
    ];
    for (typed, by_hand) in [
        ("pnpm --filter web test", Some("test")),
        ("pnpm --filter web lint --fix", Some("lint")),
        ("pnpm --filter web build", None),
        ("pnpm --filter", None),
        ("npm run types --prefix=apps/web", Some("types")),
        ("npm run types", None),
        ("sh -c 'cd apps/web && just build'", Some("build")),
        ("sh -c 'cd apps/web && just other'", None),
        ("just docs", None),
    ] {
        let expected: Vec<Standing> = filtered
            .iter()
            .map(|check| match by_hand == Some(check.run.name.as_str()) {
                true => Standing::DoneByHand,
                false => Standing::Unused,
            })
            .collect();
        assert_eq!(
            standings(&in_the_shell(typed), &filtered),
            expected,
            "{typed}"
        );
    }
}

#[test]
fn the_fix_of_a_check_is_a_job_that_is_unused_done_by_hand_or_used() {
    let format = Run::from(&check("format", &["just", "format"]).run);
    let lints = [check("lints", &["just", "lints"]).fixed_by(format)];
    let started = json!({"name": "mcp__wf__start_job", "input": {"name": "format"}});
    for (call, stands) in [
        (in_the_shell("ls"), Standing::Unused),
        (in_the_shell("just format"), Standing::DoneByHand),
        (started, Standing::Used),
    ] {
        let found = ten_sessions_that(&call, "", &lints);
        assert_eq!(standing(&found, PieceKind::Job, "format"), stands, "{call}");
        assert_eq!(
            standing(&found, PieceKind::Check, "lints"),
            Standing::Unused
        );
    }
}

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "drafted/check.rs"]
mod check;
#[path = "drafted/guard.rs"]
mod guard;
#[path = "drafted/tool.rs"]
mod tool;

use std::path::Path;

use facts::OpenedTranscripts;
use guides::Guide;
use lane::{FailedCheckStep, FixAsked};
use mining::{
    Calls, Fix, Kind, MARK, NamedUnit, Picked, Remedy, SharedFix, StateLog,
    friction_and_the_everyday,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use wf::{Factory, OperatorCheck, Timestamp, UnitId};

const WORK_TREE: &str = "/w";
const FORCED: &str = "git push --force";
const NOT_ALLOWED: &str = "Exit code 1\nerror: forced pushes are off here";
const BEHIND: &str = "Exit code 1\nerror: the branch is behind its remote";
const FINDING: &str = "The new branch has no test that fails without it.";

struct Made {
    tool: String,
    input: Value,
    said: &'static str,
    failed: bool,
}

fn made(tool: &str, input: Value) -> Made {
    Made {
        tool: tool.to_owned(),
        input,
        said: "done",
        failed: false,
    }
}

fn bash(command: &str) -> Made {
    made("Bash", json!({"command": command}))
}

fn read(path: &str) -> Made {
    made("Read", json!({"file_path": path}))
}

fn fails(command: &str, said: &'static str) -> Made {
    Made {
        said,
        failed: true,
        ..bash(command)
    }
}

struct Opened {
    state: tempfile::TempDir,
    calls: Calls,
}

fn opened(sessions: &[Vec<Made>]) -> Opened {
    let state = tempfile::tempdir().unwrap();
    wf::add_unit(state.path(), "one", "", "fix").unwrap();
    log_in(state.path(), || {});
    let found: Vec<OpenedTranscripts> = sessions
        .iter()
        .enumerate()
        .map(|(at, made)| {
            let session = format!("s{at}");
            let own = state.path().join(format!("{session}.jsonl"));
            std::fs::write(&own, transcript(&session, made)).unwrap();
            OpenedTranscripts {
                session,
                own,
                of_its_subagents: Vec::new(),
            }
        })
        .collect();
    let calls = StateLog::open(state.path())
        .unwrap()
        .calls_picked(Picked::Both, &found, None, &[])
        .unwrap();
    Opened { state, calls }
}

fn log_in(state: &Path, write: impl FnOnce()) {
    let (layer, guard) = logdb::open(&wf::log_path(state), String::from("fixture"), |error| {
        panic!("{error}")
    })
    .unwrap();
    test_log::captured_by(layer, write);
    drop(guard);
}

fn transcript(session: &str, made: &[Made]) -> String {
    let mut lines = Vec::new();
    for (n, made) in made.iter().enumerate() {
        let id = format!("{session}-{n}");
        let asked = json!({"type": "tool_use", "id": id, "name": made.tool, "input": made.input});
        let answered = json!({"type": "tool_result", "tool_use_id": id, "is_error": made.failed, "content": made.said});
        for (kind, content) in [("assistant", asked), ("user", answered)] {
            lines.push(
                json!({
                    "type": kind, "uuid": format!("{id}-{kind}"), "sessionId": session,
                    "timestamp": format!("2026-01-01T00:00:{n:02}Z"), "isSidechain": false,
                    "entrypoint": "cli", "cwd": WORK_TREE,
                    "message": {"model": "a-model", "content": [content]},
                })
                .to_string(),
            );
        }
    }
    lines.join("\n") + "\n"
}

fn times(times: usize, session: impl Fn() -> Vec<Made>) -> Vec<Vec<Made>> {
    (0..times).map(|_| session()).collect()
}

fn name_in(calls: &Calls, kind: Kind, title: Option<&str>) -> String {
    let listed = friction_and_the_everyday(calls);
    let found = listed.friction.iter().find(|friction| {
        friction.kind == kind && title.is_none_or(|title| friction.title == title)
    });
    found
        .unwrap_or_else(|| panic!("no {kind:?} {title:?} in {listed:#?}"))
        .name
        .clone()
}

fn fix_of(calls: &Calls, kind: Kind, title: Option<&str>) -> Fix {
    let name = name_in(calls, kind, title).parse().unwrap();
    Fix::of_calls(calls, &name, 3).unwrap()
}

fn three_forced_pushes() -> Vec<Vec<Made>> {
    times(3, || vec![fails(FORCED, NOT_ALLOWED), bash("git fetch")])
}

fn asked_in(units: i64) -> Vec<FixAsked> {
    (1..=units)
        .map(|unit| FixAsked {
            step: unit,
            unit: UnitId(unit),
            unit_title: String::from("Tell Quillon"),
            attempt: 1,
            findings: String::from(FINDING),
            when_asked_what_else: false,
            ended_at: Timestamp::from_second(unit).unwrap(),
        })
        .collect()
}

fn fix_of_the_finding(units: i64, min_units: usize) -> anyhow::Result<Fix> {
    let asked = asked_in(units);
    let found = mining::review_findings(&asked, None).unwrap();
    Fix::of_review_finding(&asked, &found.friction[0].name, min_units)
}

fn without_layout(rust: &str) -> String {
    let dense: String = rust.split_whitespace().collect();
    dense
        .replace(",)", ")")
        .replace(",]", "]")
        .replace(",}", "}")
}

fn is_compiled_here(fix: &Fix, file: &str, compiled: &str) {
    assert_eq!(
        without_layout(fix.piece()),
        without_layout(compiled),
        "tests/drafted/{file} is what this test compiles. Make it this:\n{}",
        fix.piece()
    );
}

#[test]
fn the_drafted_check_guard_and_tool_compile_in_a_factory() {
    let forced = opened(&three_forced_pushes());
    let drafted_guard = fix_of(&forced.calls, Kind::CallFailure, None);
    is_compiled_here(&drafted_guard, "guard.rs", include_str!("drafted/guard.rs"));
    let drafted_check = fix_of_the_finding(3, 3).unwrap();
    is_compiled_here(&drafted_check, "check.rs", include_str!("drafted/check.rs"));
    let scripts = opened(&times(3, || {
        vec![bash("python3 -c 'import sqlite3; sqlite3.connect(\"a\")'")]
    }));
    let drafted_tool = fix_of(&scripts.calls, Kind::InlineScript, None);
    is_compiled_here(&drafted_tool, "tool.rs", include_str!("drafted/tool.rs"));

    let factory = Factory::new("drafted")
        .guard(guard::guard())
        .operator_check(OperatorCheck::from(check::check()))
        .tool(tool::tool());
    assert!(
        factory
            .guards()
            .iter()
            .any(|declared| declared.name == guard::guard().name)
    );
    assert_eq!(wf::guard::faults(&[guard::guard()]), [""; 0]);
}

#[test]
fn a_guard_is_proposed_with_the_past_calls_it_would_have_refused() {
    let mut sessions = three_forced_pushes();
    sessions[0].push(bash("cd a && git push --force"));
    let forced = opened(&sessions);
    let fix = fix_of(&forced.calls, Kind::CallFailure, None);
    assert_eq!(
        (fix.remedy(), fix.otherwise()),
        (Remedy::Guard, Remedy::Guide)
    );
    let refused = fix.refused().unwrap();
    assert_eq!(
        (
            refused.calls,
            refused.sessions,
            refused.worked,
            refused.failed
        ),
        (4, 3, 1, 3)
    );
    let evidence = fix.evidence();
    for part in [
        "A failure with one known way round is a guard",
        "Otherwise it would be a guide.",
        "3 of 3 judged sessions run into the same failed call, with 3 such calls",
        "The period is 2026-01-01T00:00:01Z..2026-01-01T00:00:03Z",
        "It would have refused 4 past calls in 3 sessions: 1 had worked, 3 had failed",
        "Bash git push --force",
    ] {
        assert!(evidence.contains(part), "{part} is not in {evidence}");
    }
}

#[test]
fn a_guard_that_would_have_refused_what_worked_in_most_sessions_gives_way_to_a_guide() {
    let sessions = times(3, || {
        vec![
            fails("git push", BEHIND),
            bash("git fetch"),
            bash("git push"),
        ]
    });
    let pushed = opened(&sessions);
    let fix = fix_of(&pushed.calls, Kind::CallFailure, None);
    assert_eq!(fix.remedy(), Remedy::Guide);
    assert!(
        fix.why()
            .starts_with("A guard is not proposed: a call it would have refused had worked in most sessions. A guide "),
        "{}",
        fix.why()
    );
    let refused = fix.refused().unwrap();
    assert_eq!((refused.worked, refused.sessions_where_one_worked), (3, 3));
    assert!(fix.evidence().contains(&refused.in_words()));
    let guide = guide_in(&fix);
    assert_eq!(guide.called_for_by("commands"), ["git push"]);
}

#[test]
fn a_guard_is_drafted_from_the_variables_a_call_sets_as_past_calls_are_read() {
    let fetches = "url=http://a; curl -sf \"$url\"";
    for (failing, works_later) in [
        (fetches, fetches),
        ("g=git; $g push", "git push"),
        ("g=git; out=$($g push)", "git push"),
    ] {
        let sessions = opened(&times(3, || {
            vec![fails(failing, NOT_ALLOWED), bash("ls"), bash(works_later)]
        }));
        let fix = fix_of(&sessions.calls, Kind::CallFailure, None);
        let refused = fix.refused().unwrap();
        assert_eq!(
            (refused.failed, refused.sessions_where_one_worked),
            (3, 3),
            "{failing}"
        );
        assert_eq!(fix.remedy(), Remedy::Guide, "{failing}");
        assert!(
            fix.why().contains("had worked in most sessions"),
            "{}",
            fix.why()
        );
    }
    let never_works = opened(&times(3, || vec![fails(fetches, NOT_ALLOWED), bash("ls")]));
    let fix = fix_of(&never_works.calls, Kind::CallFailure, None);
    assert_eq!(fix.remedy(), Remedy::Guard);
    let refused = fix.refused().unwrap();
    assert_eq!((refused.failed, refused.worked), (3, 0));
}

#[test]
fn a_guard_that_would_not_have_refused_the_failure_it_is_for_gives_way_to_a_guide() {
    let known_only_by_its_folder = ". .venv/bin/activate; git push $VIRTUAL_ENV";
    let sessions = opened(&times(3, || {
        vec![
            fails(known_only_by_its_folder, NOT_ALLOWED),
            bash("git fetch"),
        ]
    }));
    let fix = fix_of(&sessions.calls, Kind::CallFailure, None);
    assert_eq!(fix.remedy(), Remedy::Guide);
    assert!(
        fix.why().starts_with(
            "A guard is not proposed: it would not have refused the calls that failed in most of their sessions. A guide "
        ),
        "{}",
        fix.why()
    );
    let evidence = fix.evidence();
    assert!(
        evidence.contains(
            "It would have refused the failure it is for in 0 of the 3 sessions that ran into it."
        ),
        "{evidence}"
    );
}

#[test]
fn a_failure_with_no_known_way_round_or_no_command_in_common_is_no_guard() {
    let nothing_after = opened(&times(3, || vec![fails(FORCED, NOT_ALLOWED)]));
    let no_command = opened(&times(3, || {
        vec![
            Made {
                said: "the file was not read yet",
                failed: true,
                ..made("Edit", json!({"file_path": "/w/a.rs"}))
            },
            read("/w/a.rs"),
        ]
    }));
    for (sessions, why) in [
        (nothing_after, "no one call worked next in most sessions"),
        (no_command, "run no shell command in common"),
    ] {
        let fix = fix_of(&sessions.calls, Kind::CallFailure, None);
        assert_eq!(fix.remedy(), Remedy::Guide);
        assert!(fix.why().contains(why), "{}", fix.why());
        guide_in(&fix);
    }
}

fn guide_in(fix: &Fix) -> Guide {
    let folder = tempfile::tempdir().unwrap();
    let written = fix.write_to(folder.path()).unwrap();
    let text = std::fs::read_to_string(&written.piece).unwrap();
    assert!(text.contains(MARK), "{text}");
    Guide::read(&written.piece, &text).unwrap_or_else(|faults| panic!("{faults:?} in {text}"))
}

#[test]
fn files_read_together_are_a_guide_that_names_them_and_no_file_from_outside() {
    let together = opened(&times(3, || {
        vec![
            read("/w/src/[id].rs"),
            read("/w/src/b.rs"),
            read("/home/quillon/ledger.md"),
        ]
    }));
    let fix = fix_of(&together.calls, Kind::Read, Some("src/[id].rs"));
    let guide = guide_in(&fix);
    assert_eq!(
        guide.called_for_by("reads"),
        ["src/[[]id[]].rs", "src/b.rs"]
    );
    assert!(!fix.piece().contains("quillon"), "{}", fix.piece());
}

#[test]
fn every_kind_of_pattern_in_the_calls_of_sessions_gives_a_draft_of_its_kind() {
    let state_of_jobs = "/w/.wf/jobs";
    let everything = opened(&times(3, || {
        vec![
            bash("just check"),
            bash("python3 -c 'import sqlite3; sqlite3.connect(\"a\")'"),
            read("/w/src/a.rs"),
            made(
                &lane::served_name(lane::RUN_CHECK_TOOL),
                json!({"check": "gate"}),
            ),
            bash(&format!("sleep 5; tail {state_of_jobs}/3.out")),
        ]
    }));
    let drafted = |kind, title| fix_of(&everything.calls, kind, title);
    for (kind, title, remedy) in [
        (Kind::InlineScript, None, Remedy::Tool),
        (Kind::Read, Some("src/a.rs"), Remedy::Guide),
        (Kind::Request, None, Remedy::Check),
        (Kind::Detour, None, Remedy::Tool),
    ] {
        assert_eq!(drafted(kind, title).remedy(), remedy, "{kind:?}");
    }
    let request = drafted(Kind::Request, None);
    let asks_for = format!(
        "{MARK} the program, and each of its arguments, that the check or job runs that friction show {} names",
        request.name()
    );
    assert!(request.piece().contains(&asks_for), "{}", request.piece());
    let fix = drafted(Kind::Command, Some("just check"));
    assert_eq!(fix.remedy(), Remedy::Job);
    let job = fix.piece();
    assert!(job.contains("The command: `just check`"), "{job}");
}

#[test]
fn a_detour_of_a_lane_is_drafted_from_what_the_lane_was_offered_and_where_jobs_write() {
    let state = tempfile::tempdir().unwrap();
    wf::add_unit(state.path(), "one", "", "fix").unwrap();
    let store = Connection::open(state.path().join(wf::DATABASE_FILE)).unwrap();
    let offer = json!({
        "may_run": [{"name": "gate", "command": ["just", "gate"]}],
        "may_start": [{"name": "test", "command": ["just", "test"]}],
    });
    let search = format!("ls {}", state.path().join(lane::JOBS_DIR).display());
    log_in(state.path(), || {
        for effect in 1..=3 {
            store
                .execute(
                    "INSERT INTO effect (id, unit, attempt, seq, kind, input, started_at)
                     VALUES (?1, 1, 1, ?1, 'session', ?2, 0)",
                    params![effect, offer.to_string()],
                )
                .unwrap();
            store
                .execute(
                    "UPDATE effect SET result = ?1, ended_at = 1 WHERE id = ?2",
                    params![json!({"job": effect}).to_string(), effect],
                )
                .unwrap();
            let read_inputs = made(&lane::served_name(lane::READ_INPUTS_TOOL), json!({}));
            let calls: Vec<Value> = [
                &bash("just gate"),
                &bash(&search),
                &bash("git fetch && git status"),
                &read_inputs,
                &read_inputs,
                &made(
                    &lane::served_name(lane::RUN_CHECK_TOOL),
                    json!({"check": "gate"}),
                ),
                &made(
                    &lane::served_name(lane::START_JOB_TOOL),
                    json!({"name": "test", "target": "a"}),
                ),
            ]
            .map(|made| json!({"type": "tool_use", "name": made.tool, "input": made.input}))
            .to_vec();
            let transcript = json!({"type": "assistant", "message": {"content": calls}});
            lane::log_session_ended(&lane::SessionEnded {
                unit: tracker::UnitId(1),
                attempt: 1,
                effect,
                job: jobs::JobId(effect),
                workspace: Path::new(WORK_TREE),
                submit_command: &[],
                said: &lane::Said::Silent,
                transcript: &lane::parse_stream_json(&transcript.to_string()),
            });
        }
    });
    let calls = StateLog::open(state.path())
        .unwrap()
        .calls(None, &[])
        .unwrap();
    let fix = |name: &str| Fix::of_calls(&calls, &name.parse().unwrap(), 3).unwrap();
    let offered = fix("detour:offered-command-in-shell");
    assert_eq!(guide_in(&offered).called_for_by("commands"), ["just gate"]);
    for lookup in [
        "detour:jobs-directory-search",
        "detour:assignment-reread",
        "detour:state-lookup",
    ] {
        assert_eq!(fix(lookup).remedy(), Remedy::Tool, "{lookup}");
    }
    let requested = |title| fix_of(&calls, Kind::Request, Some(title));
    let check = requested("run_check gate");
    let job = requested("start_job test a");
    let target = format!(
        "that the job test runs on the target that friction show {} gives",
        job.name()
    );
    for (request, asks_for) in [
        (check, "that the check gate runs\""),
        (job, target.as_str()),
    ] {
        assert_eq!(request.remedy(), Remedy::Check);
        assert!(request.piece().contains(asks_for), "{}", request.piece());
        assert!(
            !request.piece().contains("fails when"),
            "{}",
            request.piece()
        );
    }
}

#[test]
fn what_recurs_across_units_gives_a_draft_and_shows_no_title_of_a_unit() {
    let finding = fix_of_the_finding(3, 3).unwrap();
    assert_eq!(finding.remedy(), Remedy::Check);

    let failed: Vec<FailedCheckStep> = (1..=3)
        .map(|unit| FailedCheckStep {
            step: unit,
            unit: UnitId(unit),
            unit_title: String::from("Tell Quillon"),
            attempt: 1,
            check: String::from("gate"),
            exit: Some(1),
            why: String::from("exit 1"),
            output_tail: String::from("error: the list is not sorted\n"),
            failures: Vec::new(),
            ended_at: Timestamp::from_second(unit).unwrap(),
        })
        .collect();
    let name = &mining::sent_back(&failed, None).unwrap().friction[0].name;
    let gate = Fix::of_gate_failure(&failed, name, 3).unwrap();
    assert_eq!(gate.remedy(), Remedy::Guide);
    let failed_check = guide_in(&gate).failed.unwrap().check;
    assert_eq!(failed_check.as_deref(), Some("gate"));

    let shared = SharedFix {
        title: String::from("src/a.rs"),
        name: String::from("shared-fix:1a2b3c4d"),
        kind: Kind::SharedFix,
        path: String::from("src/a.rs"),
        lines: vec![String::from("let quillon = 1;"); 3],
        units: (1..=3)
            .map(|unit| NamedUnit {
                title: String::from("Tell Quillon"),
                unit: UnitId(unit),
            })
            .collect(),
    };
    let shared = Fix::of_shared_fix(&shared, Timestamp::from_second(9).unwrap(), 3).unwrap();
    assert_eq!(shared.remedy(), Remedy::Check);
    assert!(
        shared.piece().contains(
            "src/a.rs lacks the lines that friction shared shows for shared-fix:1a2b3c4d"
        ),
        "{}",
        shared.piece()
    );

    for fix in [finding, gate, shared] {
        let evidence = fix.evidence();
        assert!(evidence.contains("3 units "), "{evidence}");
        for hidden in ["Quillon", "quillon"] {
            assert!(
                !evidence.contains(hidden) && !fix.piece().contains(hidden),
                "{evidence}"
            );
        }
    }
}

#[test]
fn an_empty_input_is_a_check_and_a_check_run_again_unchanged_is_a_guide() {
    let state = tempfile::tempdir().unwrap();
    log_in(state.path(), || {});
    let store_file = state.path().join(wf::DATABASE_FILE);
    for unit in 1..=3 {
        wf::add_unit(state.path(), "one", "", "fix").unwrap();
        let store = Connection::open(&store_file).unwrap();
        store
            .execute(
                "INSERT INTO effect (id, unit, attempt, seq, kind, input, started_at)
                 VALUES (?1, ?1, 1, 0, 'gather', '{\"name\": \"issue.json\"}', 0)",
                [unit],
            )
            .unwrap();
        store
            .execute(
                "UPDATE effect SET result = '{\"gathered\": \"content\", \"content\": \"{}\"}', ended_at = 1 WHERE id = ?1",
                [unit],
            )
            .unwrap();
    }
    let mut calls = StateLog::open(state.path())
        .unwrap()
        .calls(None, &[])
        .unwrap();
    let empty = Fix::of_empty_input(&calls, "empty-input:issue.json", 3).unwrap();
    assert_eq!(empty.remedy(), Remedy::Check);
    assert!(empty.piece().contains("the input issue.json is empty"));

    calls.check_reruns.reruns = (1..=3)
        .map(|unit| mining::CheckRerun {
            check: String::from("gate"),
            after: mining::After::Pass,
            earlier_job: 1,
            job: 2,
            unit_title: None,
            unit,
            attempt: 1,
            tree: String::from("a"),
            took_ms: None,
            launched_at_ms: 0,
        })
        .collect();
    let again = Fix::of_check_reruns(&calls, 3).unwrap();
    assert_eq!(again.remedy(), Remedy::Guide);
    guide_in(&again);
}

#[test]
fn a_pattern_in_too_few_sessions_or_units_gives_no_draft() {
    let forced = opened(&three_forced_pushes());
    let name = name_in(&forced.calls, Kind::CallFailure, None);
    let refused = Fix::of_calls(&forced.calls, &name.parse().unwrap(), 4).unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("was seen in 3 sessions, below the minimum of 4"),
        "{refused}"
    );
    let refused = fix_of_the_finding(3, 4).unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("was seen in 3 units, below the minimum of 4"),
        "{refused}"
    );
}

#[test]
fn a_program_that_may_be_private_is_marked_in_place_of_its_name() {
    let private = opened(&times(3, || {
        vec![
            fails("quillonctl push", NOT_ALLOWED),
            bash("git fetch"),
            bash("quillonctl pull"),
            bash("quillonctl pull"),
        ]
    }));
    let guard = fix_of(&private.calls, Kind::CallFailure, None);
    let job = fix_of(&private.calls, Kind::Command, Some("quillonctl pull"));
    assert_eq!((guard.remedy(), job.remedy()), (Remedy::Guard, Remedy::Job));
    for fix in [guard, job] {
        assert!(!fix.piece().contains("quillon"), "{}", fix.piece());
        assert!(!fix.evidence().contains("quillon"), "{}", fix.evidence());
        assert!(fix.piece().contains(MARK), "{}", fix.piece());
    }
}

#[test]
fn a_way_round_that_runs_a_program_that_may_be_private_is_marked_and_not_named() {
    let then = |after: &[&str]| {
        opened(&times(3, || {
            std::iter::once(fails("quillonctl push", NOT_ALLOWED))
                .chain(after.iter().map(|command| bash(command)))
                .collect()
        }))
    };
    let guarded = then(&["quillonctl pull"]);
    let guided = then(&["quillonctl pull", "quillonctl push"]);
    for (sessions, remedy) in [(guarded, Remedy::Guard), (guided, Remedy::Guide)] {
        let fix = fix_of(&sessions.calls, Kind::CallFailure, None);
        assert_eq!(fix.remedy(), remedy);
        assert!(!fix.piece().contains("quillon"), "{}", fix.piece());
        assert!(!fix.evidence().contains("quillon"), "{}", fix.evidence());
        let pointer = format!(
            "in 3 sessions: {MARK} the call, which friction show {} gives",
            fix.name()
        );
        assert!(fix.piece().contains(&pointer), "{}", fix.piece());
    }
    let public = then(&["git fetch", "quillonctl push"]);
    let public = fix_of(&public.calls, Kind::CallFailure, None);
    assert!(
        public
            .piece()
            .contains("What worked next in 3 sessions: Bash: git fetch"),
        "{}",
        public.piece()
    );
}

#[test]
fn a_fix_writes_two_new_files_to_its_directory_and_leaves_what_is_there_alone() {
    let forced = opened(&three_forced_pushes());
    let fix = fix_of(&forced.calls, Kind::CallFailure, None);
    let around = tempfile::tempdir().unwrap();
    let folder = around.path().join("drafts");
    let written = fix.write_to(&folder).unwrap();
    let names = |folder: &Path| {
        let mut names: Vec<_> = folder
            .read_dir()
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        names.sort();
        names
    };
    assert_eq!(names(around.path()), std::slice::from_ref(&folder));
    let mut both = vec![written.piece.clone(), written.evidence.clone()];
    both.sort();
    assert_eq!(names(&folder), both);

    std::fs::remove_file(&written.piece).unwrap();
    std::fs::write(&written.evidence, "mine").unwrap();
    let refused = fix.write_to(&folder).unwrap_err().to_string();
    assert!(refused.contains("is already there"), "{refused}");
    assert_eq!(names(&folder), std::slice::from_ref(&written.evidence));
    assert_eq!(std::fs::read_to_string(&written.evidence).unwrap(), "mine");

    let nowhere = around.path().join("a/b");
    assert!(fix.write_to(&nowhere).is_err());
    assert!(!around.path().join("a").exists());
    drop(forced.state);
}

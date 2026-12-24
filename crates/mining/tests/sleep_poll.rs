#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use mining::{Friction, FrictionList, FrictionName, Kind, LookedWith, StateLog, friction};
use serde_json::{Value, json};
use tracing_subscriber::layer::SubscriberExt;

type ToolCall = (String, Value);

const DETOUR: &str = "detour:sleep-poll";

fn bash(command: &str) -> ToolCall {
    (String::from("Bash"), json!({"command": command}))
}

fn job() -> ToolCall {
    (lane::served_name(lane::JOB_TOOL), json!({"id": 5}))
}

fn run_check() -> ToolCall {
    (
        lane::served_name(lane::RUN_CHECK_TOOL),
        json!({"check": "gate"}),
    )
}

fn state() -> tempfile::TempDir {
    let state = tempfile::tempdir().unwrap();
    wf::add_unit(state.path(), "one", "", "fix").unwrap();
    state
}

fn write(state: &Path, write: impl FnOnce()) {
    let (layer, guard) = logdb::open(&wf::log_path(state), String::from("fixture"), |error| {
        panic!("{error}")
    })
    .unwrap();
    tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), write);
    drop(guard);
}

fn offer_nothing(state: &Path, session_job: i64) {
    let store = rusqlite::Connection::open(state.join(wf::DATABASE_FILE)).unwrap();
    store
        .execute(
            "INSERT INTO effect (id, unit, attempt, seq, kind, input, started_at) VALUES (?1, 1, 1, ?1, 'session', ?2, 0)",
            rusqlite::params![session_job, json!({"may_run": [], "may_start": []}).to_string()],
        )
        .unwrap();
    store
        .execute(
            "UPDATE effect SET result = ?2, ended_at = 1 WHERE id = ?1",
            rusqlite::params![
                session_job,
                json!({"said": "silent", "job": session_job}).to_string()
            ],
        )
        .unwrap();
}

fn log_session(state: &Path, session_job: i64, calls: &[ToolCall]) {
    offer_nothing(state, session_job);
    let transcript: Vec<String> = calls
        .iter()
        .map(|(tool, input)| {
            json!({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "name": tool, "input": input}
            ]}})
            .to_string()
        })
        .collect();
    write(state, || {
        lane::log_session_ended(&lane::SessionEnded {
            unit: tracker::UnitId(1),
            attempt: 1,
            effect: session_job,
            job: jobs::JobId(session_job),
            workspace: &lane::work_tree(state, tracker::UnitId(1), 1),
            submit_command: &["/opt/toy", "submit"].map(String::from),
            said: &lane::Said::Silent,
            transcript: &lane::parse_stream_json(&transcript.join("\n")),
        });
    });
}

fn found(state: &Path) -> FrictionList {
    friction(&StateLog::open(state).unwrap().calls(None, &[]).unwrap())
}

fn loops_in(state: &Path, calls: &[ToolCall]) -> usize {
    log_session(state, 10, calls);
    let found = found(state);
    assert_eq!(found.coverage.sessions_judged, 1, "{found:#?}");
    found.named(DETOUR).map_or(0, |detour| detour.calls)
}

fn loops(calls: &[ToolCall]) -> usize {
    loops_in(state().path(), calls)
}

#[test]
fn sleeping_before_a_job_call_three_times_is_one_session_with_three_loops() {
    let state = state();
    let looped = vec![[bash("sleep 60"), job()]; 3].concat();
    log_session(state.path(), 10, &looped);
    log_session(state.path(), 11, &[bash("sleep 60"), job()]);
    log_session(state.path(), 12, &[job()]);
    let found = found(state.path());
    let detour: &Friction = found.named(DETOUR).unwrap();
    assert_eq!(
        (detour.kind, detour.sessions, detour.calls),
        (Kind::Detour, 2, 4)
    );
    let by_session: Vec<(Option<i64>, usize)> = detour
        .loops_by_session
        .iter()
        .map(|session| (session.job, session.loops))
        .collect();
    assert_eq!(by_session, [(Some(10), 3), (Some(11), 1)]);
    let human = detour.human();
    assert!(
        human.contains("loops per session:\n  one (unit 1), attempt 1, job 10: 3\n"),
        "{human}"
    );
}

#[test]
fn one_loop_in_one_session_is_listed() {
    let state = state();
    assert_eq!(loops_in(state.path(), &[bash("sleep 60"), run_check()]), 1);
    let human = found(state.path()).human();
    assert!(human.contains(DETOUR), "{human}");
}

#[test]
fn asking_for_one_check_again_with_no_sleep_between_is_one_long_wait() {
    assert_eq!(
        loops(&[run_check(), run_check(), run_check(), run_check()]),
        0
    );
}

#[test]
fn a_sleep_for_a_server_or_with_no_look_next_is_not_counted() {
    for calls in [
        vec![bash("./serve & sleep 2 && curl localhost:8000")],
        vec![
            bash("./serve & sleep 2"),
            bash("curl localhost:8000"),
            job(),
        ],
        vec![
            bash("./serve & sleep 2 && curl localhost:8000"),
            run_check(),
        ],
        vec![
            bash("until curl -s localhost:8000; do sleep 1; done"),
            job(),
        ],
        vec![job(), bash("sleep 2"), bash("git status"), job()],
        vec![bash("git commit -m 'sleep 60'"), job()],
        vec![
            bash("git commit -m 'Stop the `sleep 60` loop'"),
            run_check(),
        ],
        vec![
            bash("git commit -m \"Stop the \\`sleep 60\\` loop\""),
            run_check(),
        ],
        vec![bash("out=/state/jobs/5.out; sleep 30")],
        vec![bash("export out=/state/jobs/5.out; sleep 30; echo $out")],
        vec![bash("out=/state/jobs/5.out; sleep 30; grep '$out' notes")],
        vec![bash("sleep 2 && cat src/jobs/mod.rs target/a.out")],
        vec![bash("sleep 2; echo job show jobs/5.out")],
        vec![bash("sleep 2; echo $WF_STATE_DIR/jobs")],
        vec![bash("sleep 2; grep '$WF_STATE_DIR/jobs' notes")],
        vec![bash("sleep 2; grep \"$WF_STATE_DIR/jobs\" notes")],
        vec![bash("sleep 2; grep -rn -e \"$WF_STATE_DIR/jobs\" notes")],
        vec![bash(
            "sleep 2; grep -rn --include='*.md' $WF_STATE_DIR/jobs notes",
        )],
        vec![bash("sleep 2; rg /state/jobs/5.out notes")],
        vec![
            bash("./serve & sleep 2"),
            bash("grep -rn \"$WF_STATE_DIR/jobs\" notes"),
        ],
        vec![bash("sleep 2; ls $WF_STATE_DIR")],
        vec![bash(
            "WF_STATE_DIR=/elsewhere; sleep 2; ls $WF_STATE_DIR/jobs",
        )],
        vec![bash("cd /elsewhere && sleep 2 && ls ../../jobs")],
        vec![bash("sleep 2 && /opt/toy job start -- make")],
    ] {
        assert_eq!(loops(&calls), 0, "{calls:?}");
    }
}

#[test]
fn a_path_to_the_jobs_directory_that_grep_only_searches_for_is_not_counted() {
    for searches in ["grep -rn 'STATE/jobs' docs", "rg STATE/jobs docs"] {
        let state = state();
        let name = state.path().file_name().unwrap().to_str().unwrap();
        let command = format!("./serve & sleep 2; {}", searches.replace("STATE", name));
        assert_eq!(loops_in(state.path(), &[bash(&command)]), 0, "{command}");
    }
}

#[test]
fn a_grep_input_cut_at_the_limit_is_counted_by_its_path_or_leaves_the_session_not_judged() {
    let long = "FAILED|".repeat(lane::TOOL_INPUT_CHARS);
    let state = state();
    let jobs = state.path().join("jobs");
    let grep = |input: Value| [bash("sleep 30"), (String::from("Grep"), input)];
    log_session(
        state.path(),
        10,
        &grep(json!({"path": jobs, "pattern": long})),
    );
    let listed = found(state.path());
    assert_eq!(listed.coverage.sessions_judged, 1, "{listed:#?}");
    assert_eq!(listed.named(DETOUR).map(|detour| detour.calls), Some(1));

    let state = self::state();
    let jobs = state.path().join("jobs");
    log_session(
        state.path(),
        10,
        &grep(json!({"pattern": long, "path": jobs})),
    );
    let listed = found(state.path());
    assert_eq!(listed.coverage.sessions_judged, 0, "{listed:#?}");
    assert_eq!(listed.named(DETOUR), None);
    let log = StateLog::open(state.path()).unwrap();
    let counted = log
        .count_in_worker_sessions(&DETOUR.parse::<FrictionName>().unwrap())
        .unwrap();
    assert_eq!(counted.matching, None);
}

#[test]
fn a_look_at_a_job_in_the_shell_or_at_its_output_is_counted_once_per_call() {
    let state = state();
    let output = state.path().join("jobs/5.out");
    let output = output.display();
    let state_name = |state: &tempfile::TempDir| {
        let name = state.path().file_name().unwrap();
        name.to_str().unwrap().to_owned()
    };
    let from_root = format!("{}/jobs", state_name(&state));
    let up_from_home = "../".repeat(std::env::home_dir().unwrap().components().count() - 1);
    let jobs_from_home = format!("{up_from_home}.{}/jobs", state.path().display());
    for calls in [
        vec![bash(&format!("sleep 30 && tail {output}"))],
        vec![bash(&format!("sleep 30 && tail -n 5 {output}")), job()],
        vec![bash(&format!(
            "until grep -q done {output}; do sleep 5; done"
        ))],
        vec![bash(&format!("sleep 30; grep -c ok < {output}"))],
        vec![bash(&format!(
            "timeout 600 bash -c 'while [ -z \"$(tail -1 {output})\" ]; do sleep 5; done'"
        ))],
        vec![bash(&format!("out={output}; sleep 30; tail \"$out\""))],
        vec![bash(&format!(
            "out={output}; until grep -q done \"$out\"; do sleep 5; done"
        ))],
        vec![bash(&format!(
            "out={output}; sleep 30; grep -c ok < ${{out}}"
        ))],
        vec![bash(&format!(
            "out={output}; while [ -z \"$(tail -1 \"$out\")\" ]; do sleep 5; done"
        ))],
        vec![bash("sleep 30; ls -t ../../jobs | head -1")],
        vec![bash(&format!("sleep 30; ls -t {from_root} | head -1"))],
        vec![bash(&format!("sleep 30; grep -rl FAILED {from_root}"))],
        vec![
            bash("sleep 30"),
            (
                String::from("Grep"),
                json!({"pattern": "FAILED", "path": from_root}),
            ),
        ],
        vec![bash("cd \"$WF_STATE_DIR/jobs\" && sleep 30 && tail 5.out")],
        vec![bash("sleep 30; ls -t \"$WF_STATE_DIR/jobs\" | head -1")],
        vec![
            bash("sleep 30"),
            bash("grep -rl FAILED ${WF_STATE_DIR}/jobs"),
        ],
        vec![bash("bash -c 'sleep 30; ls $WF_STATE_DIR/jobs'")],
        vec![bash("cd $WF_STATE_DIR && sleep 30 && ls -t jobs")],
        vec![bash(&format!("sleep 30; ls $HOME/{jobs_from_home}"))],
        vec![bash(&format!("sleep 30; ls ~/{jobs_from_home}"))],
        vec![bash("sleep 30; cd /elsewhere && tail jobs/*.out")],
        vec![bash("sleep 30 && /opt/toy --json job show 5")],
        vec![bash("sleep 30; cargo run -q -p toy -- job list")],
        vec![
            bash("sleep 30"),
            (
                String::from("Read"),
                json!({"file_path": output.to_string()}),
            ),
        ],
        vec![
            bash("sleep 30"),
            (
                String::from("Grep"),
                json!({"pattern": "ok", "path": output.to_string()}),
            ),
        ],
    ] {
        let fresh = self::state();
        let moved: Vec<ToolCall> = calls
            .iter()
            .map(|(tool, input)| {
                let input = input
                    .to_string()
                    .replace(&state_name(&state), &state_name(&fresh));
                (tool.clone(), serde_json::from_str(&input).unwrap())
            })
            .collect();
        assert_eq!(loops_in(fresh.path(), &moved), 1, "{calls:?}");
    }
}

#[test]
fn looks_at_a_job_still_running_are_told_apart_from_the_detour() {
    let state = state();
    log_session(state.path(), 10, &[job(), job(), job(), run_check()]);
    write(state.path(), || {
        for (job, answered) in [(5, "running"), (5, "running"), (5, "ended"), (6, "ended")] {
            tracing::info!(
                name: "job.looked_in_on",
                unit = 1,
                attempt = 1,
                effect = 10,
                job,
                state = answered,
                "job.looked_in_on"
            );
        }
        for (job, verdict) in [(7, "running"), (8, "building")] {
            tracing::info!(
                name: "check.tried",
                unit = 1,
                attempt = 1,
                effect = 10,
                check = "gate",
                job,
                verdict,
                "check.tried"
            );
        }
    });
    let found = found(state.path());
    let looks: Vec<_> = found
        .looked_in_on_while_running
        .iter()
        .map(|look| (look.job, look.with, look.unit, look.times))
        .collect();
    assert_eq!(
        looks,
        [
            (5, LookedWith::Job, Some(1), 2),
            (7, LookedWith::RunCheck, Some(1), 1),
            (8, LookedWith::RunCheck, Some(1), 1)
        ]
    );
    assert_eq!(found.named(DETOUR), None);
    assert!(found.human().contains("no detour by itself"));
    let later = StateLog::open(state.path())
        .unwrap()
        .calls(Some(i64::MAX), &[])
        .unwrap();
    assert_eq!(later.looked_in_on_while_running, []);
}

#[test]
fn looks_by_an_owner_session_are_counted_under_the_tool_it_called() {
    let state = state();
    write(state.path(), || {
        for (job, verdict) in [
            (7, "running"),
            (7, "running"),
            (7, "running"),
            (7, "pass"),
            (8, "fail"),
        ] {
            tracing::info!(
                name: "check.tried_by_owner_session",
                owner_session = 3,
                check = "gate",
                job,
                verdict,
                "check.tried_by_owner_session"
            );
        }
        tracing::info!(
            name: "check.tried",
            unit = 1,
            attempt = 1,
            effect = 10,
            check = "gate",
            job = 7,
            verdict = "running",
            "check.tried"
        );
        for (job, answered) in [(9, "running"), (9, "running"), (9, "ended")] {
            tracing::info!(
                name: "job.looked_in_on",
                owner_session = 3,
                job,
                state = answered,
                "job.looked_in_on"
            );
        }
    });
    let found = found(state.path());
    let looks: Vec<_> = found
        .looked_in_on_while_running
        .iter()
        .map(|look| (look.job, look.with, look.unit, look.times))
        .collect();
    assert_eq!(
        looks,
        [
            (7, LookedWith::RunCheck, Some(1), 4),
            (9, LookedWith::Job, None, 2)
        ]
    );
    assert_eq!(found.coverage.sessions_examined, 0);
    assert_eq!(
        found.human(),
        "no calls of a lane or reviewer session are logged in this period
jobs looked in on while still running, which is no detour by itself:
TIMES  JOB  TOOL       UNIT  ATTEMPT
4      7    run_check  1     1
2      9    job        -     -"
    );
}

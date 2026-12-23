#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output};

use rusqlite::{Connection, params};
use tracing_subscriber::layer::SubscriberExt;
use wf::{Value, json};

fn state_with_friction() -> tempfile::TempDir {
    let state = tempfile::tempdir().unwrap();
    for title in ["Fix the login", "Trim the log"] {
        wf::add_unit(state.path(), title, "", "issue").unwrap();
    }
    let (layer, guard) = logdb::open(
        &wf::log_path(state.path()),
        String::from("fixture"),
        |error| panic!("{error}"),
    )
    .unwrap();
    let transcript = json!({"type": "assistant", "message": {"content": [
        {"type": "tool_use", "name": "Bash", "input": {"command": "just check"}}
    ]}})
    .to_string();
    tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
        for (unit, job) in [(1, 10), (1, 11), (2, 12)] {
            lane::log_session_ended(&lane::SessionEnded {
                unit: tracker::UnitId(unit),
                attempt: 1,
                effect: job,
                job: jobs::JobId(job),
                workspace: Path::new("/w"),
                submit_command: &[],
                said: &lane::Said::Silent,
                transcript: &lane::parse_stream_json(&transcript),
            });
        }
    });
    drop(guard);
    state
}

fn friction(state: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wfactory"))
        .arg("friction")
        .args(args)
        .current_dir(state)
        .env("WF_STATE_DIR", state)
        .env("WF_GITHUB_FILE", state.join("github.json"))
        .env_remove("WFACTORY_CODEX_MODEL")
        .env_remove("WFACTORY_CODEX_SHARE")
        .env_remove("WFACTORY_CODEX_REVIEWS")
        .env_remove("WFACTORY_CLAUDE_EFFORT")
        .env_remove("WFACTORY_CODEX_EFFORT")
        .env_remove("WFACTORY_RED_BASE")
        .output()
        .unwrap()
}

fn said(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn the_factory_lists_friction_and_shows_a_record_by_a_name_that_stays() {
    let state = state_with_friction();
    let list = || -> Value {
        let listed = said(friction(state.path(), &["list", "--since", "2h", "--json"]));
        serde_json::from_str(&listed).unwrap()
    };
    let first = list();
    let record = &first["friction"][0];
    assert_eq!(
        (
            &record["title"],
            &record["sessions"],
            &record["units"],
            &record["calls"],
            &record["sessions_examined"]
        ),
        (
            &json!("just check"),
            &json!(3),
            &json!(2),
            &json!(3),
            &json!(3)
        )
    );
    assert_eq!(first, list(), "a second run gives the same names");

    let name = record["name"].as_str().unwrap();
    let shown = said(friction(state.path(), &["show", name]));
    assert_eq!(
        shown,
        format!(
            "just check ({name})
sessions: 3 of 3 judged, units: 2, calls: 3
sessions examined: 3, judged: 3, not judged: 0
examples:
  Fix the login (unit 1), attempt 1, job 10, call 0
    Bash: just check
  Fix the login (unit 1), attempt 1, job 11, call 0
    Bash: just check
  Trim the log (unit 2), attempt 1, job 12, call 0
    Bash: just check
"
        )
    );

    let missing = friction(state.path(), &["show", "command:00000000"]);
    assert!(!missing.status.success());
    let why = String::from_utf8(missing.stderr).unwrap();
    assert!(
        why.contains("no friction is named command:00000000: friction list shows every name, and friction shared shows each shared-fix whole"),
        "{why}"
    );
}

#[test]
fn the_factory_shows_the_checks_run_again_by_the_name_the_list_gives() {
    let state = state_with_friction();
    let listed = said(friction(state.path(), &["list", "--json"]));
    let listed: Value = serde_json::from_str(&listed).unwrap();
    let name = listed["check_reruns"]["name"].as_str().unwrap();
    assert_eq!(name, "detour:check-rerun-unchanged");
    let shown = said(friction(state.path(), &["show", name, "--json"]));
    let shown: Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(shown, listed["check_reruns"]);
}

fn state_with_gathers(
    titles: &[&str],
    gathers: &[(i64, i64, &str, Option<&str>)],
) -> tempfile::TempDir {
    let state = tempfile::tempdir().unwrap();
    for title in titles {
        wf::add_unit(state.path(), title, "", "issue").unwrap();
    }
    drop(
        logdb::open(
            &wf::log_path(state.path()),
            String::from("fixture"),
            |error| panic!("{error}"),
        )
        .unwrap(),
    );
    let store = Connection::open(state.path().join(wf::DATABASE_FILE)).unwrap();
    for ((unit, attempt, name, content), seq) in gathers.iter().zip(0..) {
        let result = match content {
            Some(text) => json!({"gathered": "content", "content": text}),
            None => json!({"gathered": "failed", "why": "privatefailure"}),
        };
        store
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                 VALUES (?1, ?2, ?3, 'gather', ?4, 0)",
                params![unit, attempt, seq, json!({"name": name}).to_string()],
            )
            .unwrap();
        store
            .execute(
                "UPDATE effect SET result = ?1, ended_at = 1 WHERE id = ?2",
                params![result.to_string(), store.last_insert_rowid()],
            )
            .unwrap();
    }
    state
}

#[test]
fn empty_inputs_name_the_affected_units_and_keep_content_and_failures_private() {
    let state = state_with_gathers(
        &["Add a search", "Fix the login", "Trim the log"],
        &[
            (1, 1, "issue.json", Some(r#"{"title":"privatebrief"}"#)),
            (2, 1, "issue.json", Some("")),
            (3, 1, "issue.json", Some("{}")),
            (1, 1, "other.json", Some(r#"{"key":1}"#)),
            (2, 1, "other.json", None),
            (3, 1, "other.json", Some("\u{2003}")),
        ],
    );
    let read = |args: &[&str]| {
        let output = said(friction(state.path(), args));
        for marker in ["privatebrief", "privatefailure"] {
            assert!(
                !output.contains(marker),
                "keep gather results out of {args:?}"
            );
        }
        output
    };
    let list = read(&["list"]);
    let listed: Value = serde_json::from_str(&read(&["list", "--json"])).unwrap();
    let inputs = listed["empty_inputs"]
        .as_array()
        .expect("list each gathered input even when no session ran");
    assert_eq!(inputs.len(), 2);
    let issue = &inputs[0];
    assert_eq!(issue["kind"], "empty-input");
    assert_eq!(issue["name"], "empty-input:issue.json");
    assert_eq!(issue["gathers_examined"], 3);
    assert_eq!(issue["empty"], 2);
    assert_eq!(issue["failed"], 0);
    assert_eq!(
        issue["units"],
        json!([
            {"unit": 2, "unit_title": "Fix the login", "empty": 1, "failed": 0, "empty_by_bytes": {"0": 1}},
            {"unit": 3, "unit_title": "Trim the log", "empty": 1, "failed": 0, "empty_by_bytes": {"2": 1}}
        ])
    );
    let other = &inputs[1];
    assert_eq!(other["gathers_examined"], 2);
    assert_eq!(
        other["empty"], 1,
        "a nine-byte object with a field has content"
    );
    assert_eq!(other["failed"], 1);
    assert_eq!(
        other["units"],
        json!([
            {"unit": 2, "unit_title": "Fix the login", "empty": 0, "failed": 1, "empty_by_bytes": {}},
            {"unit": 3, "unit_title": "Trim the log", "empty": 1, "failed": 0, "empty_by_bytes": {"3": 1}}
        ])
    );
    for input in inputs {
        let name = input["name"].as_str().unwrap();
        let shown = read(&["show", name]);
        assert!(list.contains(shown.trim_end()), "{list}");
        let json: Value = serde_json::from_str(&read(&["show", name, "--json"])).unwrap();
        assert_eq!(&json, input);
    }
    assert!(list.contains("empty-input:issue.json, 2 of 3 empty, 0 failed"));
    assert!(list.contains("Fix the login (unit 2), 0 bytes"));
    assert!(list.contains("Trim the log (unit 3), 2 bytes"));
    assert!(list.contains("empty-input:other.json, 1 of 2 empty, 1 failed"));
    assert!(list.contains("Fix the login (unit 2), failed"));
    let recent: Value = serde_json::from_str(&read(&["list", "--since", "2h", "--json"])).unwrap();
    assert_eq!(
        recent["empty_inputs"],
        json!([]),
        "skip gathers that ended before the period"
    );
}

#[test]
fn repeated_gathers_name_each_affected_unit_once_across_attempts() {
    let state = state_with_gathers(
        &["Add a search", "Fix the login"],
        &[
            (1, 1, "issue.json", Some("")),
            (1, 2, "issue.json", Some("")),
            (1, 3, "issue.json", Some("")),
            (1, 4, "issue.json", Some("")),
            (1, 5, "issue.json", Some("")),
            (1, 6, "issue.json", Some("{}")),
            (2, 1, "issue.json", Some("null")),
            (1, 7, "issue.json", None),
            (1, 8, "issue.json", None),
        ],
    );
    let list = said(friction(state.path(), &["list"]));
    assert!(list.contains("empty-input:issue.json, 7 of 7 empty, 2 failed"));
    for unit in ["Add a search (unit 1)", "Fix the login (unit 2)"] {
        assert_eq!(
            list.matches(unit).count(),
            1,
            "give each affected unit one place in the list across attempts\n{list}"
        );
    }
    assert!(!list.contains("more, which friction show"));
    assert!(list.contains("Add a search (unit 1), 6 empty (5 at 0 bytes, 1 at 2 bytes), 2 failed"));
    let listed = said(friction(state.path(), &["list", "--json"]));
    let listed: Value = serde_json::from_str(&listed).unwrap();
    let input = &listed["empty_inputs"][0];
    assert_eq!(input["gathers_examined"], 7);
    assert_eq!(input["empty"], 7);
    assert_eq!(input["failed"], 2);
    assert_eq!(
        input["units"],
        json!([
            {"unit": 1, "unit_title": "Add a search", "empty": 6, "failed": 2, "empty_by_bytes": {"0": 5, "2": 1}},
            {"unit": 2, "unit_title": "Fix the login", "empty": 1, "failed": 0, "empty_by_bytes": {"4": 1}}
        ])
    );
}

#[test]
fn the_empty_input_list_limits_distinct_units_and_show_names_them_all() {
    let state = state_with_gathers(
        &["Fix the login"; 6],
        &[
            (1, 1, "updates.json", Some("")),
            (1, 1, "updates.json", Some("")),
            (2, 1, "updates.json", None),
            (3, 1, "updates.json", Some("")),
            (4, 1, "updates.json", Some("")),
            (5, 1, "updates.json", Some("")),
            (6, 1, "updates.json", None),
        ],
    );
    let list = said(friction(state.path(), &["list"]));
    assert!(list.contains("Fix the login (unit 1), 2 empty (0 bytes)"));
    assert!(
        list.contains("and 1 more, which friction show empty-input:updates.json lists"),
        "{list}"
    );
    let shown = said(friction(
        state.path(),
        &["show", "empty-input:updates.json"],
    ));
    for unit in 1..=6 {
        let title = format!("Fix the login (unit {unit})");
        assert_eq!(
            list.matches(&title).count(),
            usize::from(unit <= 5),
            "{list}"
        );
        assert_eq!(shown.matches(&title).count(), 1, "{shown}");
    }
}

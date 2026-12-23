#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output};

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
        why.contains("no friction is named command:00000000: friction list shows every name"),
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

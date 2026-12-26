#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output};

use rusqlite::{Connection, params};
use test_services::command_in_world;
use wf::{Value, json};

fn state_with_friction() -> tempfile::TempDir {
    let state = tempfile::tempdir().unwrap();
    for title in ["Fix the login", "Trim the log"] {
        wf::add_unit(state.path(), title, "", "issue").unwrap();
    }
    let transcript = json!({"type": "assistant", "message": {"content": [
        {"type": "tool_use", "name": "Bash", "input": {"command": "just check"}}
    ]}})
    .to_string();
    log_sessions(state.path(), &[(1, 10), (1, 11), (2, 12)], &transcript);
    state
}

fn log_sessions(state: &Path, unit_and_job: &[(i64, i64)], transcript: &str) {
    let (layer, guard) = logdb::open(&wf::log_path(state), String::from("fixture"), |error| {
        panic!("{error}")
    })
    .unwrap();
    test_log::captured_by(layer, || {
        for &(unit, job) in unit_and_job {
            lane::log_session_ended(&lane::SessionEnded {
                unit: tracker::UnitId(unit),
                attempt: 1,
                effect: job,
                job: jobs::JobId(job),
                workspace: Path::new("/w"),
                submit_command: &[],
                said: &lane::Said::Silent,
                transcript: &lane::parse_stream_json(transcript),
            });
        }
    });
    drop(guard);
}

fn friction_command(state: &Path, args: &[&str]) -> Command {
    let mut command = command_in_world(env!("CARGO_BIN_EXE_wfactory"), state);
    command
        .arg("friction")
        .args(args)
        .current_dir(state)
        .env("WF_STATE_DIR", state)
        .env(lane::CONFIG_DIR_VAR, state.join("claude"))
        .env("WF_GITHUB_FILE", state.join("github.json"));
    command
}

fn friction(state: &Path, args: &[&str]) -> Output {
    friction_command(state, args).output().unwrap()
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
in sessions of lanes: 3 of 3 judged, in sessions someone opened: 0 of 0 judged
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

#[test]
fn the_factory_counts_a_reread_of_its_assignment_and_of_no_other_gathered_file() {
    for (file, rereads) in [
        ("assignment.json", 1),
        ("issue.json", 1),
        ("previous.json", 0),
    ] {
        let state = state_with_friction();
        let read = json!({"type": "tool_use", "name": "Read", "input": {"file_path": format!(".wf-gathered/{file}")}});
        let transcript =
            json!({"type": "assistant", "message": {"content": [read.clone(), read]}}).to_string();
        log_sessions(state.path(), &[(1, 20)], &transcript);
        let listed = said(friction(state.path(), &["list", "--json"]));
        let listed: Value = serde_json::from_str(&listed).unwrap();
        let found: Vec<&Value> = listed["friction"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|friction| friction["name"] == "detour:assignment-reread")
            .map(|friction| &friction["calls"])
            .collect();
        assert_eq!(found, vec![&json!(1); rereads], "{file}");
    }
}

#[test]
fn the_list_has_every_job_the_factory_offers_an_owners_session() {
    let state = state_with_friction();
    let listed = said(friction(state.path(), &["list", "--json"]));
    let listed: Value = serde_json::from_str(&listed).unwrap();
    let jobs: Vec<&str> = listed["owner_sessions"]["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|job| job["job"].as_str().unwrap())
        .collect();
    assert_eq!(
        jobs,
        [
            "test",
            "build",
            "clippy",
            "land_fifty",
            "land_ten",
            "land_thirty",
            "rehearse_discard"
        ]
    );
}

#[test]
fn the_factory_writes_a_sample_to_a_new_file_and_leaves_one_that_exists_alone() {
    let state = state_with_friction();
    let listed = said(friction(state.path(), &["list", "--json"]));
    let listed: Value = serde_json::from_str(&listed).unwrap();
    let name = listed["friction"][0]["name"].as_str().unwrap();
    let sample = |name: &str| {
        friction(
            state.path(),
            &["sample", name, "--to", "sample.txt", "--around", "2"],
        )
    };
    let written = said(sample(name));
    assert_eq!(
        written,
        "wrote 3 calls from 3 sessions to sample.txt: read it before you publish it\n"
    );
    let file = state.path().join("sample.txt");
    let text = std::fs::read_to_string(&file).unwrap();
    assert_eq!(
        text,
        format!(
            "{name}: its calls, marked *, and up to 2 before and after each

session A
* 0 Bash just check

session B
* 0 Bash just check

session C
* 0 Bash just check
"
        )
    );

    for (name, why) in [
        (name, "give --to a file that does not exist yet"),
        (
            "command:00000000",
            "no session has the friction command:00000000: friction list shows every name",
        ),
        (
            "empty-input:issue.json",
            "read it with friction show empty-input:issue.json",
        ),
    ] {
        let refused = sample(name);
        assert!(!refused.status.success(), "{name}");
        let said = String::from_utf8(refused.stderr).unwrap();
        assert!(said.contains(why), "{said}");
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
}

#[test]
fn the_factory_drafts_an_issue_to_a_new_file_without_gh_or_a_new_unit() {
    let state = state_with_friction();
    let bin = state.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let gh_ran = state.path().join("gh-ran");
    os::write_program(
        bin.join("gh"),
        format!("#!/bin/sh\ntouch '{}'\nexit 1\n", gh_ran.display()),
    )
    .unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let units = || -> Vec<(i64, String, String)> {
        let store = Connection::open(state.path().join(wf::DATABASE_FILE)).unwrap();
        let mut rows = store
            .prepare("SELECT id, title, state FROM unit ORDER BY id")
            .unwrap();
        rows.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let before = units();
    assert_eq!(before.len(), 2);
    let listed = said(friction(state.path(), &["list", "--json"]));
    let listed: Value = serde_json::from_str(&listed).unwrap();
    let name = listed["friction"][0]["name"].as_str().unwrap();
    let draft = |more: &[&str]| {
        friction_command(
            state.path(),
            &[&["draft", name, "--to", "draft.md"], more].concat(),
        )
        .env("PATH", &path)
        .output()
        .unwrap()
    };
    let refusal = |output: Output| {
        assert!(!output.status.success(), "{output:?}");
        String::from_utf8(output.stderr).unwrap()
    };
    let file = state.path().join("draft.md");

    let too_few = refusal(draft(&[]));
    assert!(
        too_few.contains("was seen in 3 sessions, below the minimum of 5"),
        "{too_few}"
    );
    assert!(!file.exists());

    assert_eq!(
        said(draft(&["--min-sessions", "3"])),
        "wrote a draft issue to draft.md: replace its marked line and read it before you publish it\n"
    );
    let text = std::fs::read_to_string(&file).unwrap();
    for part in [
        "3 of 3 judged sessions",
        "- Fix the login (unit 1)\n- Trim the log (unit 2)\n",
        "**Done when**",
        "Bash just check",
    ] {
        assert!(text.contains(part), "{part} is not in {text}");
    }

    let exists = refusal(draft(&["--min-sessions", "3"]));
    assert!(
        exists.contains("give --to a file that does not exist yet"),
        "{exists}"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    assert!(!gh_ran.exists(), "friction draft ran gh");
    assert_eq!(units(), before);
}

#[test]
fn the_factory_drafts_a_fix_and_its_evidence_in_the_named_directory_alone() {
    let state = state_with_friction();
    let listed = said(friction(state.path(), &["list", "--json"]));
    let listed: Value = serde_json::from_str(&listed).unwrap();
    let name = listed["friction"][0]["name"].as_str().unwrap();
    let files = || {
        let mut files: Vec<_> = state
            .path()
            .read_dir()
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        files.sort();
        files
    };
    let before = files();
    let fix = |name: &str, more: &[&str]| {
        friction(
            state.path(),
            &[&["fix", name, "--to", "drafts", "--json"], more].concat(),
        )
    };
    for (name, why) in [
        (name, "was seen in 3 sessions, below the minimum of 5"),
        ("command:00000000", "no session has the friction"),
        ("empty-input:issue.json", "friction list shows the names"),
        (
            "review-finding:1a2b3c4d",
            "friction sent-back shows the names",
        ),
        (
            "gate-failure:1a2b3c4d",
            "friction sent-back shows the names",
        ),
        ("detour:check-rerun-unchanged", "was seen in 0 units"),
        ("nothing", "is no friction's name"),
    ] {
        let refused = fix(name, &[]);
        assert!(!refused.status.success(), "{name}");
        let said = String::from_utf8(refused.stderr).unwrap();
        assert!(said.contains(why), "{said}");
    }
    assert_eq!(files(), before, "a refused fix writes nothing");

    let drafted: Value = serde_json::from_str(&said(fix(name, &["--min-sessions", "3"]))).unwrap();
    assert_eq!(
        (&drafted["fix"], &drafted["otherwise"]),
        (&json!("job"), &json!("tool"))
    );
    let mut after = files();
    after.retain(|file| !before.contains(file));
    assert_eq!(after, ["drafts"]);
    let read = |key: &str| {
        std::fs::read_to_string(state.path().join(drafted[key].as_str().unwrap())).unwrap()
    };
    assert!(read("piece").contains("The command: `just check`"));
    assert!(read("evidence").contains("3 of 3 judged sessions"));
}

#[test]
fn the_factory_compares_a_friction_across_two_periods() {
    let state = state_with_friction();
    let listed = said(friction(state.path(), &["list", "--json"]));
    let listed: Value = serde_json::from_str(&listed).unwrap();
    let name = listed["friction"][0]["name"].as_str().unwrap();
    let compared = said(friction(
        state.path(),
        &[
            "compare",
            name,
            "--before",
            "2000-01-01..2000-01-02",
            "--after",
            "2000-01-02..2900-01-01",
            "--json",
        ],
    ));
    let compared: Value = serde_json::from_str(&compared).unwrap();
    assert_eq!(compared["title"], "just check");
    assert_eq!(compared["min_sessions"], 8);
    assert_eq!(compared["before"]["sessions_judged"], 0);
    assert_eq!(compared["after"]["sessions_judged"], 3);
    assert_eq!(compared["after"]["sessions"], 3);
    assert_eq!(compared["after"]["units"], 2);
    assert_eq!(compared["verdict"], "too_few_sessions_to_say");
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

#[test]
fn sent_back_ranks_what_failed_steps_failed_on_and_show_takes_the_names_it_gives() {
    let state = tempfile::tempdir().unwrap();
    for title in ["Fix the login", "Trim the log"] {
        wf::add_unit(state.path(), title, "", "issue").unwrap();
    }
    let store = Connection::open(state.path().join(wf::DATABASE_FILE)).unwrap();
    for (unit, seq, words) in [(1, 0, 121), (1, 1, 130), (2, 0, 164)] {
        let result = json!({
            "check": "gate", "verdict": "fail", "exit": 1, "why": "exit 1",
            "output_tail": format!("Error: docs/a.md: an entry is {words} words\n"),
        });
        store
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                 VALUES (?1, 1, ?2, 'check', '{}', 0)",
                params![unit, seq],
            )
            .unwrap();
        store
            .execute(
                "UPDATE effect SET result = ?1, ended_at = 1000 WHERE id = ?2",
                params![result.to_string(), store.last_insert_rowid()],
            )
            .unwrap();
    }
    let listed = said(friction(state.path(), &["sent-back", "--json"]));
    let listed: Value = serde_json::from_str(&listed).unwrap();
    let group = &listed["friction"][0];
    assert_eq!(group["kind"], "gate-failure");
    assert_eq!(group["title"], "gate: <path>: an entry is <n> words");
    assert_eq!(
        (&group["units"], &group["failures"]),
        (&json!(2), &json!(3))
    );
    let name = group["name"].as_str().unwrap();
    let shown = said(friction(state.path(), &["show", name]));
    assert_eq!(
        shown,
        format!(
            "gate: <path>: an entry is <n> words ({name})
units: 2, failures: 3
examples:
  Fix the login (unit 1), attempt 1, step 1, 1970-01-01T00:00:01Z
    docs/a.md: an entry is 121 words
  Trim the log (unit 2), attempt 1, step 3, 1970-01-01T00:00:01Z
    docs/a.md: an entry is 164 words
  Fix the login (unit 1), attempt 1, step 2, 1970-01-01T00:00:01Z
    docs/a.md: an entry is 130 words
"
        )
    );
    let recent = said(friction(state.path(), &["sent-back", "--since", "2h"]));
    assert_eq!(
        recent.trim(),
        "no check step failed in this period\n\nno review asked for a fix in this period"
    );
    let missing = friction(state.path(), &["show", "gate-failure:00000000"]);
    assert!(!missing.status.success());
    let why = String::from_utf8(missing.stderr).unwrap();
    assert!(why.contains("friction sent-back shows the name"), "{why}");
}

#[test]
fn sent_back_ends_with_the_review_findings_units_share_and_show_takes_the_names_it_gives() {
    let state = tempfile::tempdir().unwrap();
    for title in ["Fix the login", "Trim the log"] {
        wf::add_unit(state.path(), title, "", "issue").unwrap();
    }
    let store = Connection::open(state.path().join(wf::DATABASE_FILE)).unwrap();
    let fix = |findings: &str| json!({"reviewed": "fix", "findings": findings, "job": 4});
    let reviews = [
        (1, fix("`src/a.rs:3` gained a comment.")),
        (
            1,
            json!({"reviewed": "pass", "report": "A comment is gone."}),
        ),
        (2, json!({"reviewed": "no_verdict", "why": "a comment"})),
        (
            2,
            fix("1. A comment was added to src/b.rs.\n2. No test covers src/a.rs."),
        ),
    ];
    for (seq, (unit, result)) in (0_i64..).zip(&reviews) {
        store
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                 VALUES (?1, 1, ?2, 'review', '{}', 0)",
                params![unit, seq],
            )
            .unwrap();
        store
            .execute(
                "UPDATE effect SET result = ?1, ended_at = 1000 WHERE id = ?2",
                params![result.to_string(), store.last_insert_rowid()],
            )
            .unwrap();
    }
    let listed = said(friction(state.path(), &["sent-back", "--json"]));
    let listed: Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(listed["failures"], 0);
    let found = &listed["review_findings"];
    assert_eq!(
        (&found["reviews"], &found["findings"]),
        (&json!(2), &json!(3))
    );
    let group = &found["friction"][0];
    assert_eq!(group["kind"], "review-finding");
    let name = group["name"].as_str().unwrap();
    let text = said(friction(state.path(), &["sent-back"]));
    assert!(text.contains(name), "{text}");
    assert!(
        text.trim_end()
            .ends_with("1 of 3 findings matched no other unit's"),
        "{text}"
    );
    assert_eq!(
        said(friction(state.path(), &["show", name])),
        format!(
            "<text> gained a comment ({name})
units: 2, findings: 2
examples:
  Fix the login (unit 1), attempt 1, step 1, 1970-01-01T00:00:01Z
    `src/a.rs:3` gained a comment.
  Trim the log (unit 2), attempt 1, step 4, 1970-01-01T00:00:01Z
    1. A comment was added to src/b.rs.
"
        )
    );
    let missing = friction(state.path(), &["show", "review-finding:00000000"]);
    assert!(!missing.status.success());
    let why = String::from_utf8(missing.stderr).unwrap();
    assert!(why.contains("friction sent-back shows the name"), "{why}");
}

fn state_with_offers() -> tempfile::TempDir {
    let state = tempfile::tempdir().unwrap();
    for title in ["Add a search", "Trim the log"] {
        wf::add_unit(state.path(), title, "", "issue").unwrap();
    }
    let store = Connection::open(state.path().join(wf::DATABASE_FILE)).unwrap();
    let (layer, guard) = logdb::open(
        &wf::log_path(state.path()),
        String::from("fixture"),
        |error| panic!("{error}"),
    )
    .unwrap();
    test_log::captured_by(layer, || {
        let named = |name: &str| json!({"name": name, "command": ["just", name]});
        let call = |tool: &str, input: Value| lane::ToolCall {
            name: lane::served_name(tool),
            input: input.to_string(),
            ..lane::ToolCall::default()
        };
        for effect in 1..=12 {
            let unit = 1 + effect % 2;
            let job = 100 + effect;
            let mut jobs = vec![named("lane_lib"), named("two_trackers")];
            if effect >= 10 {
                jobs.push(named("three"));
            }
            let mut tools = vec!["start_job", "run_check"];
            if effect >= 11 {
                jobs.push(named("build"));
                tools.push("recent_tool");
            }
            let input = json!({"may_run": [named("gate")], "may_start": jobs});
            store
                .execute(
                    "INSERT INTO effect (id, unit, attempt, seq, kind, input, started_at)
                 VALUES (?1, ?2, 1, ?1, 'session', ?3, 0)",
                    params![effect, unit, input.to_string()],
                )
                .unwrap();
            store
                .execute(
                    "UPDATE effect SET result = ?1, ended_at = 1 WHERE id = ?2",
                    params![json!({"job": job}).to_string(), effect],
                )
                .unwrap();
            for _ in 0..2 {
                tracing::info!(
                    name: "tools.offered", unit, attempt = 1, effect, kind = "session",
                    tools = %json!(tools), "tools.offered"
                );
            }
            let mut transcript = lane::Transcript::default();
            if effect <= 5 {
                transcript
                    .tools
                    .push(call("start_job", json!({"name": "lane_lib"})));
            }
            if effect == 1 {
                transcript.tools.push(call(
                    "start_job",
                    json!({"name": "lane_lib", "target": "extra"}),
                ));
                transcript
                    .tools
                    .push(call("run_check", json!({"check": "gate"})));
            }
            if effect == 6 {
                transcript
                    .tools
                    .push(call("start_job", json!({"name": "build"})));
                tracing::info!(
                    name: "tool.called", unit, attempt = 1, effect, tool = "start_job",
                    refused = true, "tool.called"
                );
                transcript.tools.push(call("recent_tool", json!({})));
            }
            if effect == 12 {
                transcript.tools.push(call("recent_tool", json!({})));
            }
            lane::log_session_ended(&lane::SessionEnded {
                unit: tracker::UnitId(unit),
                attempt: 1,
                effect,
                job: jobs::JobId(job),
                workspace: Path::new("/w"),
                submit_command: &[],
                said: &lane::Said::Silent,
                transcript: &transcript,
            });
        }
    });
    drop(guard);
    Connection::open(wf::log_path(state.path()))
        .unwrap()
        .execute(
            "UPDATE event SET at = CASE name
           WHEN 'tools.offered' THEN json_extract(fields, '$.effect') * 1000000 - 1
           WHEN 'tool.called' THEN json_extract(fields, '$.effect') * 1000000
           ELSE COALESCE((json_extract(fields, '$.job') - 100) * 1000000, at)
         END",
            [],
        )
        .unwrap();
    state
}

#[test]
fn offered_counts_only_names_offered_to_the_calling_session_and_lists_unused_names_with_evidence() {
    let state = state_with_offers();
    let output = said(friction(state.path(), &["offered", "--json"]));
    let report: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(report["min_sessions"], 10);
    assert_eq!(report["sessions_judged"], 12);
    let rows = report["offered"].as_array().unwrap();
    assert_eq!(rows.len(), 8);
    for (kind, name, offered, called, calls, last) in [
        ("job", "lane_lib", 12, 5, 6, 5),
        ("tool", "start_job", 12, 5, 6, 5),
        ("check", "gate", 12, 1, 1, 1),
        ("tool", "run_check", 12, 1, 1, 1),
        ("job", "two_trackers", 12, 0, 0, 0),
        ("job", "three", 3, 0, 0, 0),
        ("job", "build", 2, 0, 0, 0),
        ("tool", "recent_tool", 2, 1, 1, 12),
    ] {
        let row = rows
            .iter()
            .find(|row| row["kind"] == kind && row["name"] == name)
            .unwrap();
        assert_eq!(row["step"], "session");
        assert_eq!(row["sessions_offered"], offered, "{row}");
        assert_eq!(row["sessions_called"], called, "{row}");
        assert_eq!(row["calls"], calls, "{row}");
        let last = (last > 0).then(|| format!("1970-01-01T00:00:{last:02}Z"));
        assert_eq!(row["last_call"], json!(last), "{row}");
    }
    let unused = report["never_called"].as_array().unwrap();
    assert_eq!(unused.len(), 1);
    assert_eq!(unused[0]["name"], "two_trackers");
    assert_eq!(unused[0]["units"], 2);
    assert_eq!(unused[0]["first_session"], "1970-01-01T00:00:01Z");
    assert_eq!(unused[0]["last_session"], "1970-01-01T00:00:12Z");

    let human = said(friction(state.path(), &["offered"]));
    let (table, never) = human.split_once("Never called").unwrap();
    assert!(
        table
            .lines()
            .any(|line| line.contains("three") && line.contains("too few sessions to say")),
        "{human}"
    );
    assert!(
        never.contains(
            "two_trackers, 0 of 12 sessions, 2 units, 1970-01-01T00:00:01Z to 1970-01-01T00:00:12Z"
        ),
        "{human}"
    );
    assert!(
        !never.contains("three") && !never.contains("build"),
        "{human}"
    );
    let lower = said(friction(state.path(), &["offered", "--min-sessions", "3"]));
    let (_, never) = lower.split_once("Never called").unwrap();
    assert!(
        never.contains("three, 0 of 3 sessions") && !never.contains("build"),
        "{lower}"
    );
    let recent = said(friction(state.path(), &["offered", "--since", "2h"]));
    assert_eq!(recent.trim(), "no sessions in this period");
}

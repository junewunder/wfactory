#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;
use test_services::command_in_world;

fn wf(state_dir: &Path, args: &[&str]) -> Output {
    let output = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), state_dir)
        .args(args)
        .env("WF_STATE_DIR", state_dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "wf {args:?}: {output:?}");
    output
}

fn notes_in_the_source() -> usize {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("changes");
    std::fs::read_dir(directory).unwrap().count()
}

#[test]
fn changes_prints_the_notes_after_the_number_an_older_build_gave() {
    let state = tempfile::tempdir().unwrap();
    let state = state.path();
    let latest = notes_in_the_source();
    let all = wf_json(state, &["changes", "--after", "0"]);
    assert_eq!(all["latest"], latest);
    let notes = all["notes"].as_array().unwrap();
    assert_eq!(notes.len(), latest);
    assert_eq!(notes[0]["number"], 1);
    for says in ["changed", "to_do"] {
        assert!(notes[0][says].as_str().unwrap().contains("conflict_rounds"));
    }
    let none = wf(state, &["changes", "--after", &latest.to_string()]).stdout;
    assert_eq!(
        String::from_utf8(none).unwrap(),
        format!("No change notes after {latest}: the latest in this wf build is {latest}.\n")
    );
}

fn wf_json(state_dir: &Path, args: &[&str]) -> Value {
    let mut with_json = vec!["--json"];
    with_json.extend_from_slice(args);
    serde_json::from_slice(&wf(state_dir, &with_json).stdout).unwrap()
}

fn failing(state_dir: &Path, args: &[&str]) -> Output {
    let output = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), state_dir)
        .args(args)
        .env("WF_STATE_DIR", state_dir)
        .output()
        .unwrap();
    assert!(!output.status.success(), "wf {args:?}: {output:?}");
    output
}

fn checked_out_commit() -> String {
    let git = Command::new("git")
        .args(["--git-dir=../../.git", "rev-parse", "HEAD"])
        .output()
        .unwrap();
    if git.status.success() {
        String::from_utf8(git.stdout).unwrap().trim().to_owned()
    } else {
        String::from("unknown")
    }
}

#[test]
fn version_names_the_workspaces_version_its_revision_and_store_schema_without_opening_state() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path().join("absent");
    let version = String::from_utf8(wf(&state, &["--version"]).stdout).unwrap();
    let rev = checked_out_commit();
    assert_eq!(
        version,
        format!(
            "wf wfactory {} {rev} (store schema {}), change note {}\n",
            env!("CARGO_PKG_VERSION"),
            store::SCHEMA_VERSION,
            notes_in_the_source()
        )
    );
    assert!(!state.exists());
}

#[test]
fn a_newer_store_names_the_wf_to_install() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    wf(state, &["tracker", "add", "one"]);
    let db = rusqlite::Connection::open(state.join("state.db")).unwrap();
    let recorded: String = db
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_wfactory_rev'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        recorded,
        format!("{}:{}", store::SCHEMA_VERSION, checked_out_commit())
    );
    let newer = store::SCHEMA_VERSION + 1;
    let rev = "0123456789abcdef0123456789abcdef01234567";
    db.pragma_update(None, "user_version", newer).unwrap();
    db.execute(
        "UPDATE meta SET value = ?1 WHERE key = 'schema_wfactory_rev'",
        [format!("{newer}:{rev}")],
    )
    .unwrap();
    let refusal = || String::from_utf8(failing(state, &["tracker", "list"]).stderr).unwrap();
    let message = refusal();
    assert!(
        message.contains("newer than this wf understands"),
        "{message}"
    );
    let install = "cargo install --git https://github.com/junewunder/wfactory";
    assert!(
        message.contains(&format!("{install} --rev {rev} plain-wf")),
        "{message}"
    );
    assert!(!message.contains(state.to_str().unwrap()), "{message}");
    for value in [
        format!("{}:{rev}", store::SCHEMA_VERSION),
        format!("{newer}:bad rev"),
    ] {
        db.execute(
            "UPDATE meta SET value = ?1 WHERE key = 'schema_wfactory_rev'",
            [value],
        )
        .unwrap();
        let message = refusal();
        assert!(
            message.contains(&format!("{install} plain-wf")),
            "{message}"
        );
        assert!(!message.contains("--rev"), "{message}");
    }
}

#[test]
fn add_claim_finish_list_and_the_log_agree() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    wf(
        state_dir,
        &["tracker", "add", "first", "--body", "the first body"],
    );
    wf(state_dir, &["tracker", "add", "second"]);

    let claim = wf_json(state_dir, &["tracker", "claim", "--holder", "lane-1"]);
    assert_eq!(claim["unit"]["id"], 1);
    let attempt = claim["attempt"].as_u64().unwrap().to_string();
    wf(
        state_dir,
        &[
            "tracker",
            "finish",
            "1",
            "--attempt",
            &attempt,
            "--note",
            "shipped",
        ],
    );

    let list = wf_json(state_dir, &["tracker", "list"]);
    let states: Vec<(&Value, &Value)> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|unit| (&unit["id"], &unit["state"]))
        .collect();
    assert_eq!(
        states,
        vec![
            (&Value::from(1), &Value::from("done")),
            (&Value::from(2), &Value::from("queued")),
        ]
    );

    let logged = wf_json(state_dir, &["log", "--name", "transition", "--unit", "1"]);
    let events: Vec<&str> = logged
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["fields"]["event"].as_str().unwrap())
        .collect();
    assert_eq!(events, vec!["claim", "finish"]);
}

#[test]
fn park_and_unpark_through_the_binary() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    wf(state_dir, &["tracker", "add", "later"]);
    wf(state_dir, &["tracker", "add", "now"]);
    let parked = wf_json(
        state_dir,
        &["tracker", "park", "1", "--note", "after the release"],
    );
    assert_eq!(parked["state"], "parked");
    let parked_list = wf_json(state_dir, &["tracker", "list", "--state", "parked"]);
    assert_eq!(parked_list.as_array().unwrap().len(), 1);
    let claim = wf_json(state_dir, &["tracker", "claim", "--holder", "lane"]);
    assert_eq!(claim["unit"]["id"], 2);
    let unparked = wf_json(state_dir, &["tracker", "unpark", "1"]);
    assert_eq!(unparked["state"], "queued");
    let claim = wf_json(state_dir, &["tracker", "claim", "--holder", "lane"]);
    assert_eq!(claim["unit"]["id"], 1);
    let shown = wf_json(state_dir, &["tracker", "show", "1"]);
    let events: Vec<&str> = shown["transitions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|transition| transition["event"].as_str().unwrap())
        .collect();
    assert_eq!(events, vec!["park", "unpark", "claim"]);
}

#[test]
fn show_folds_renewals_in_its_text_and_keeps_every_row_and_full_name_in_json() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    let holder = "session-".repeat(20);
    wf(state_dir, &["tracker", "add", "one"]);
    wf(state_dir, &["tracker", "claim", "--holder", &holder]);
    for _ in 0..5 {
        wf(state_dir, &["tracker", "renew", "1", "--attempt", "1"]);
    }
    wf(state_dir, &["tracker", "finish", "1", "--attempt", "1"]);

    let shown = wf_json(state_dir, &["tracker", "show", "1"]);
    let transitions = shown["transitions"].as_array().unwrap();
    let events: Vec<&str> = transitions
        .iter()
        .map(|transition| transition["event"].as_str().unwrap())
        .collect();
    assert_eq!(
        events,
        [
            "claim", "renew", "renew", "renew", "renew", "renew", "finish"
        ]
    );
    assert!(transitions.iter().all(|row| row["actor"] == holder));

    let human = String::from_utf8(wf(state_dir, &["tracker", "show", "1"]).stdout).unwrap();
    let rows: Vec<&str> = human.lines().filter(|line| line.contains("-->")).collect();
    assert_eq!(rows.len(), 3, "{human}");
    assert!(rows[1].contains("5 renewals, the last at "), "{human}");
    assert!(rows.iter().all(|row| !row.contains(&holder)), "{human}");
}

fn called_off_while_it_waits(call: &str, settle: &[&str]) -> String {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    wf(state_dir, &["tracker", "add", "one"]);
    wf(state_dir, &["tracker", "claim", "--holder", "by-hand"]);
    let waiting = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), state_dir)
        .args(["tracker", call, "1", "--wait", "2m"])
        .env("WF_STATE_DIR", state_dir)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    test_services::until("the claimed unit is called off", || {
        wf_json(state_dir, &["tracker", "show", "1"])["unit"]["state"] != "claimed"
    });
    wf(state_dir, settle);
    let ended = waiting.wait_with_output().unwrap();
    assert!(ended.status.success(), "{ended:?}");
    String::from_utf8(ended.stdout).unwrap()
}

#[test]
fn a_call_that_waits_says_how_the_claimed_unit_ended() {
    let release = [
        "tracker",
        "release",
        "1",
        "--attempt",
        "1",
        "--reason",
        "stopped",
    ];
    let finish = ["tracker", "finish", "1", "--attempt", "1"];
    let done = "it finished before it could be called off, so it is done";
    for (call, settle, says) in [
        ("park", &release[..], "parked"),
        ("drop", &release, "dropped"),
        ("park", &finish, done),
        ("drop", &finish, done),
    ] {
        let said = called_off_while_it_waits(call, settle);
        assert!(said.contains(says), "{call} then {settle:?}: {said}");
    }
}

#[test]
fn a_claimed_unit_is_called_off_at_once_and_a_wait_that_runs_out_leaves_the_call_standing() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    wf(state_dir, &["tracker", "add", "one"]);
    wf(state_dir, &["tracker", "claim", "--holder", "by-hand"]);
    let said = String::from_utf8(wf(state_dir, &["tracker", "park", "1"]).stdout).unwrap();
    assert!(said.contains("its attempt was called off"), "{said}");
    assert!(said.contains("keeps its files on its branch"), "{said}");
    let said = String::from_utf8(wf(state_dir, &["tracker", "drop", "1"]).stdout).unwrap();
    assert!(said.contains("work is not kept"), "{said}");
    assert!(!said.contains("keeps its files"), "{said}");
    wf(state_dir, &["tracker", "add", "two"]);
    wf(state_dir, &["tracker", "claim", "--holder", "by-hand"]);
    let late = failing(state_dir, &["tracker", "drop", "2", "--wait", "1s"]);
    let late = String::from_utf8(late.stderr).unwrap();
    assert!(late.contains("the call stands"), "{late}");
    let shown = wf_json(state_dir, &["tracker", "show", "2"]);
    assert_eq!(shown["unit"]["state"], "dropping");
}

#[test]
fn a_claimed_unit_is_requeued_and_one_past_its_sessions_is_refused_with_the_command_that_fits() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    wf(state_dir, &["tracker", "add", "one"]);
    wf(state_dir, &["tracker", "claim", "--holder", "by-hand"]);
    let requeue = ["tracker", "requeue", "1", "--note", "look at the parser"];
    let said = String::from_utf8(wf(state_dir, &requeue).stdout).unwrap();
    assert!(said.contains("its attempt was called off"), "{said}");
    assert!(said.contains("queued ahead of the others"), "{said}");
    let again = String::from_utf8(failing(state_dir, &requeue).stderr).unwrap();
    assert!(again.contains("requeued already"), "{again}");
    let release = ["tracker", "release", "1", "--attempt", "1"];
    wf(
        state_dir,
        &[&release[..], &["--reason", "stopped"]].concat(),
    );
    let shown = wf_json(state_dir, &["tracker", "show", "1"]);
    assert_eq!(shown["unit"]["state"], "queued");
    wf(state_dir, &["tracker", "claim", "--holder", "by-hand"]);
    let late = failing(state_dir, &[&requeue[..], &["--wait", "1s"]].concat());
    let late = String::from_utf8(late.stderr).unwrap();
    assert!(late.contains("the call stands"), "{late}");
    wf(state_dir, &["tracker", "finish", "1", "--attempt", "2"]);
    let done = String::from_utf8(failing(state_dir, &requeue).stderr).unwrap();
    assert!(done.contains("tracker undo 1"), "{done}");
}

#[test]
fn both_spellings_of_the_operator_keep_the_stored_actor_and_log_event() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    for (id, by) in [("1", "owner"), ("2", "operator")] {
        wf(state, &["tracker", "add", "later"]);
        let parked = wf(state, &["tracker", "park", id, "--by", by]);
        let warning = String::from_utf8(parked.stderr).unwrap();
        assert_eq!(
            warning.contains("--by owner is deprecated, use --by operator"),
            by == "owner",
            "{warning}"
        );
    }
    let events = wf_json(state, &["log", "--name", "owner.acted"]);
    let rows = events.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row["fields"]["actor"], "owner");
    }
    let store = rusqlite::Connection::open(state.join("state.db")).unwrap();
    let count: i64 = store
        .query_row(
            "SELECT count(*) FROM transition WHERE event = 'park' AND actor = 'owner'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 2);
}

#[test]
fn by_is_logged_through_the_binary_and_the_owners_own_output_does_not_mention_it() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    wf(state_dir, &["tracker", "add", "later"]);
    let parked = wf(state_dir, &["tracker", "park", "1"]);
    let stderr = String::from_utf8(parked.stderr).unwrap();
    assert!(!stderr.contains("owner.acted"), "{stderr}");
    let unpark = ["--by", "overseer-2", "tracker", "unpark", "1"];
    let refused = String::from_utf8(failing(state_dir, &unpark).stderr).unwrap();
    assert!(refused.contains("--note"), "{refused}");
    wf(
        state_dir,
        &[&unpark[..], &["--note", "it is time"]].concat(),
    );
    let events = wf_json(state_dir, &["log", "--name", "owner.acted", "--unit", "1"]);
    let acted: Vec<(&Value, &Value, &Value)> = events
        .as_array()
        .unwrap()
        .iter()
        .map(|event| &event["fields"])
        .map(|fields| (&fields["actor"], &fields["action"], &fields["reason"]))
        .collect();
    assert_eq!(
        acted,
        [
            (&"owner".into(), &"park".into(), &"".into()),
            (&"overseer-2".into(), &"unpark".into(), &"it is time".into()),
        ]
    );
}

#[test]
fn claim_with_nothing_queued_waits_and_exits_zero() {
    let temp = tempfile::tempdir().unwrap();
    let human = wf(temp.path(), &["tracker", "claim", "--holder", "lane"]);
    assert_eq!(String::from_utf8(human.stdout).unwrap(), "nothing queued\n");
    let json = wf_json(temp.path(), &["tracker", "claim", "--holder", "lane"]);
    assert_eq!(json, serde_json::json!({"wait": "empty"}));
}

#[test]
fn a_stale_finish_fails_with_the_reason_on_stderr() {
    let temp = tempfile::tempdir().unwrap();
    wf(temp.path(), &["tracker", "add", "one"]);
    let output = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), temp.path())
        .args(["tracker", "finish", "1", "--attempt", "1"])
        .env("WF_STATE_DIR", temp.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("unit 1: attempt 1 no longer holds it (now at attempt 0, queued)"),
        "{stderr}"
    );
    let ended = wf_json(
        temp.path(),
        &[
            "log",
            "--sql",
            "SELECT ok, error FROM command WHERE command = 'tracker finish'",
        ],
    );
    assert_eq!(ended[0]["ok"], 0);
    assert!(
        ended[0]["error"]
            .as_str()
            .unwrap()
            .contains("no longer holds it")
    );
}

#[test]
fn log_unit_shows_that_units_transitions_and_no_others() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    wf(state_dir, &["tracker", "add", "one"]);
    wf(state_dir, &["tracker", "add", "two"]);
    wf(state_dir, &["tracker", "claim", "--holder", "lane"]);
    wf(state_dir, &["tracker", "park", "2"]);
    let logged = wf_json(state_dir, &["log", "--unit", "1"]);
    let seen: Vec<(String, i64)> = logged
        .as_array()
        .unwrap()
        .iter()
        .map(|event| {
            (
                event["name"].as_str().unwrap().to_owned(),
                event["fields"]["id"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        seen,
        vec![
            (String::from("unit.added"), 1),
            (String::from("transition"), 1)
        ]
    );
    let human =
        String::from_utf8(wf(state_dir, &["log", "--unit", "2", "--name", "transition"]).stdout)
            .unwrap();
    let lines: Vec<&str> = human.lines().collect();
    assert_eq!(lines.len(), 2, "{human}");
    assert!(lines[0].starts_with("TIME"), "{human}");
    assert!(
        lines[1].contains(r#"{"machine":"unit","id":2,"from":"queued","event":"park""#),
        "{human}"
    );
}

#[test]
fn log_sql_joins_the_state_to_the_transitions() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    wf(state_dir, &["tracker", "add", "joined"]);
    wf(state_dir, &["tracker", "claim", "--holder", "lane"]);
    let rows = wf_json(
        state_dir,
        &[
            "log",
            "--sql",
            "SELECT t.title, t.state, x.event, x.actor FROM state.unit t JOIN transition x ON x.machine = 'unit' AND x.subject = t.id",
        ],
    );
    assert_eq!(
        rows,
        serde_json::json!([{"title": "joined", "state": "claimed", "event": "claim", "actor": "lane"}])
    );
    let human = String::from_utf8(
        wf(
            state_dir,
            &["log", "--sql", "SELECT title, attempt FROM state.unit"],
        )
        .stdout,
    )
    .unwrap();
    assert_eq!(human, "title   attempt\njoined  1\n");
}

#[test]
fn log_tables_shows_the_columns_and_the_unit_of_each_time_in_both_databases() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    wf(state_dir, &["tracker", "add", "one"]);
    let shown = |name: &[&str]| {
        let words = [&["log", "--tables"], name].concat();
        String::from_utf8(wf(state_dir, &words).stdout).unwrap()
    };
    let all = shown(&[]);
    for line in [
        "event (table): one logged event",
        "command (view): one wf command",
        "state.unit (table): one piece of work",
    ] {
        assert!(
            all.lines().any(|shown| shown.starts_with(line)),
            "{line}: {all}"
        );
    }
    let unit = shown(&["state.unit"]);
    assert_eq!(unit.lines().count(), 2, "{unit}");
    assert!(unit.contains("created_at (time in milliseconds)"), "{unit}");
    assert_eq!(shown(&["unit"]), unit);
    let both = wf_json(state_dir, &["log", "--tables", "transition"]);
    let units: Vec<(&str, &str)> = both
        .as_array()
        .unwrap()
        .iter()
        .map(|table| {
            let columns = table["columns"].as_array().unwrap();
            let at = columns.iter().find(|column| column["name"] == "at");
            (
                table["name"].as_str().unwrap(),
                at.unwrap()["time_in"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        units,
        [
            ("transition", "microseconds"),
            ("state.transition", "milliseconds")
        ]
    );
    let refused = failing(state_dir, &["log", "--tables", "units"]);
    let stderr = String::from_utf8(refused.stderr).unwrap();
    assert!(
        stderr.contains("no table or view is called units: there are state.unit, "),
        "{stderr}"
    );
}

#[test]
fn log_sql_cannot_write() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    wf(state_dir, &["tracker", "add", "kept"]);
    let count = |sql: &str| {
        wf_json(state_dir, &["log", "--sql", sql])[0]["n"]
            .as_i64()
            .unwrap()
    };
    let before = count("SELECT count(*) AS n FROM event WHERE name = 'unit.added'");
    assert_eq!(before, 1);
    for statement in ["DELETE FROM event", "DELETE FROM state.unit"] {
        let refused = failing(state_dir, &["log", "--sql", statement]);
        let stderr = String::from_utf8(refused.stderr).unwrap();
        assert!(stderr.contains("readonly"), "{stderr}");
    }
    assert_eq!(
        count("SELECT count(*) AS n FROM event WHERE name = 'unit.added'"),
        1
    );
    assert_eq!(count("SELECT count(*) AS n FROM state.unit"), 1);
}

#[test]
fn tracker_verbs_live_under_tracker_only() {
    let temp = tempfile::tempdir().unwrap();
    for verb in ["add", "list", "claim", "finish", "park"] {
        let refused = failing(temp.path(), &[verb, "x"]);
        let stderr = String::from_utf8(refused.stderr).unwrap();
        assert!(
            stderr.contains("unrecognized subcommand"),
            "{verb}: {stderr}"
        );
    }
    let refused = failing(temp.path(), &["show", "1"]);
    let stderr = String::from_utf8(refused.stderr).unwrap();
    assert!(stderr.contains("`wf tracker show`"), "{stderr}");
    wf(temp.path(), &["tracker", "add", "x"]);
    let commands = wf_json(
        temp.path(),
        &["log", "--sql", "SELECT command FROM command ORDER BY id"],
    );
    assert_eq!(commands[0]["command"], "tracker add");
}

#[test]
fn a_unit_added_with_a_kind_shows_it_in_list_and_show() {
    let temp = tempfile::tempdir().unwrap();
    wf(temp.path(), &["tracker", "add", "plain"]);
    wf(temp.path(), &["tracker", "add", "look", "--kind", "review"]);
    let list = wf_json(temp.path(), &["tracker", "list"]);
    assert_eq!(list[0]["kind"], "unit");
    assert_eq!(list[1]["kind"], "review");
    let human = String::from_utf8(wf(temp.path(), &["tracker", "list"]).stdout).unwrap();
    assert!(human.lines().next().unwrap().contains("KIND"), "{human}");
    assert!(human.contains("review"), "{human}");
    let shown = String::from_utf8(wf(temp.path(), &["tracker", "show", "2"]).stdout).unwrap();
    assert!(shown.contains("kind: review"), "{shown}");
}

#[test]
fn recall_is_an_owner_verb_that_refuses_a_unit_not_being_landed() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    wf(state_dir, &["tracker", "add", "a"]);
    let refused = failing(state_dir, &["tracker", "recall", "1", "--note", "stop"]);
    let stderr = String::from_utf8(refused.stderr).unwrap();
    assert!(
        stderr.contains("unit: cannot recall while queued"),
        "{stderr}"
    );
}

#[test]
fn needs_and_questions_round_trip_through_the_binary() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    let text = |output: Output| String::from_utf8(output.stdout).unwrap();
    let added = text(wf(
        state_dir,
        &[
            "tracker",
            "question",
            "add",
            "The owner reviewed the API",
            "--name",
            "api-review",
        ],
    ));
    assert_eq!(
        added,
        "added question q:api-review: The owner reviewed the API; units name it as q:api-review in --needs\n"
    );
    wf(state_dir, &["tracker", "add", "Fold parameter copies"]);
    let second = text(wf(
        state_dir,
        &[
            "tracker",
            "add",
            "Use the folded copies",
            "--needs",
            "1",
            "--needs",
            "q:api-review",
        ],
    ));
    assert_eq!(
        second,
        "added unit 2: Use the folded copies\nwaits on \"Fold parameter copies\" (unit 1, queued)\nwaits on \"The owner reviewed the API\" (q:api-review, open)\n"
    );
    wf(state_dir, &["tracker", "add", "Rename the module"]);
    wf(
        state_dir,
        &["tracker", "drop", "1", "--note", "not worth it"],
    );
    let listed = text(wf(state_dir, &["tracker", "list"]));
    assert!(listed.contains("Rename the module\n2 "), "{listed}");
    assert!(
        listed.contains(
            "Use the folded copies\n    waits on \"Fold parameter copies\" (unit 1, dropped)\n    waits on \"The owner reviewed the API\" (q:api-review, open)\nnot shown: 1 dropped "
        ),
        "{listed}"
    );
    let listed = wf_json(state_dir, &["tracker", "list"]);
    assert_eq!(listed[1]["waits_on"][0]["state"], "dropped");
    assert_eq!(listed[1]["waits_on"][1]["name"], "api-review");
    assert_eq!(
        listed[1]["waits_on"][1]["title"],
        "The owner reviewed the API"
    );
    assert!(listed[2].get("waits_on").is_none());
    let shown = text(wf(state_dir, &["tracker", "show", "2"]));
    assert!(
        shown.contains("waits on \"Fold parameter copies\" (unit 1, dropped)"),
        "{shown}"
    );
    let claim = wf_json(state_dir, &["tracker", "claim", "--holder", "lane"]);
    assert_eq!(claim["unit"]["id"], 3);
    let blocked = wf_json(state_dir, &["tracker", "claim", "--holder", "lane"]);
    assert_eq!(
        blocked,
        serde_json::json!({"wait": {"blocked": {"in_flight": 1, "open_questions": [
            {"question": {"name": "api-review"}, "title": "The owner reviewed the API"}
        ]}}})
    );
    let looped = failing(state_dir, &["tracker", "need", "1", "2"]);
    assert!(
        String::from_utf8(looped.stderr).unwrap().contains(
            "unit 1 \"Fold parameter copies\" cannot need unit 2 \"Use the folded copies\""
        ),
    );
    let bad = failing(
        state_dir,
        &["tracker", "question", "add", "x", "--name", "API"],
    );
    assert!(
        String::from_utf8(bad.stderr)
            .unwrap()
            .contains("lowercase letters, digits and dashes")
    );
    let unneeded = text(wf(state_dir, &["tracker", "unneed", "2", "1"]));
    assert_eq!(
        unneeded,
        "unit 2: waits on \"The owner reviewed the API\" (q:api-review, open)\n"
    );
    let questions = text(wf(state_dir, &["tracker", "question", "list"]));
    assert!(
        questions.contains("q:api-review  open   1        The owner reviewed the API"),
        "{questions}"
    );
    let answered = text(wf(
        state_dir,
        &["tracker", "answer", "api-review", "--note", "read it"],
    ));
    assert!(
        answered.starts_with("q:api-review The owner reviewed the API: answered at ")
            && answered.ends_with(": read it\nreleased unit 2 \"Use the folded copies\"\n"),
        "{answered}"
    );
    let again = failing(
        state_dir,
        &["tracker", "answer", "q:api-review", "--note", "twice"],
    );
    let again = String::from_utf8(again.stderr).unwrap();
    assert!(
        again.contains("was already answered at")
            && again.contains(": read it; a question is answered or withdrawn once"),
        "{again}"
    );
    let questions = wf_json(state_dir, &["tracker", "question", "list"]);
    assert_eq!(questions[0]["resolution"]["note"], "read it");
    assert_eq!(questions[0]["waiting"], 0);
    let claim = wf_json(state_dir, &["tracker", "claim", "--holder", "lane"]);
    assert_eq!(claim["unit"]["id"], 2);
    let twice = failing(state_dir, &["tracker", "need", "2", "q:api-review"]);
    assert_eq!(
        String::from_utf8(twice.stderr).unwrap(),
        "error: unit 2 already needs q:api-review\n"
    );
}

#[test]
fn a_question_with_options_is_added_shown_and_answered_with_a_key_through_the_binary() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    let text = |output: Output| String::from_utf8(output.stdout).unwrap();
    wf(state_dir, &["tracker", "add", "Move the callers"]);
    let added = text(wf(
        state_dir,
        &[
            "tracker",
            "question",
            "add",
            "Keep the old API?",
            "--detail",
            "Two callers still use it.",
            "--option",
            "keep=Keep it::callers stay as they are",
            "--option",
            "cut=Cut it::every caller moves to the new API",
            "--default",
            "keep",
            "--blocks",
            "1",
        ],
    ));
    assert_eq!(
        added,
        "added question q:1: Keep the old API?; units name it as q:1 in --needs\n  keep \"Keep it\": callers stay as they are (default)\n  cut \"Cut it\": every caller moves to the new API\nunit 1 waits on it\n"
    );
    let bad = failing(
        state_dir,
        &["tracker", "question", "add", "x", "--option", "keep"],
    );
    assert!(
        String::from_utf8(bad.stderr)
            .unwrap()
            .contains("has no '='")
    );
    let no_key = failing(state_dir, &["tracker", "answer", "1", "--note", "hm"]);
    assert_eq!(
        String::from_utf8(no_key.stderr).unwrap(),
        "error: q:1 \"Keep the old API?\" offers options: answer it with one of its keys: keep, cut\n"
    );
    let answered = text(wf(
        state_dir,
        &[
            "tracker",
            "answer",
            "q:1",
            "cut",
            "--note",
            "nobody calls it",
        ],
    ));
    assert!(answered.contains("answered cut (\"Cut it\")"), "{answered}");
    let shown = text(wf(state_dir, &["tracker", "question", "show", "1"]));
    assert!(
        shown.starts_with("question q:1: Keep the old API?\nTwo callers still use it.\n  keep")
            && shown.contains("answered cut (\"Cut it\") at ")
            && shown.ends_with("needed by unit 1 \"Move the callers\" (queued)\n"),
        "{shown}"
    );
    let withdrawn = failing(state_dir, &["tracker", "withdraw", "1", "--note", "late"]);
    assert!(
        String::from_utf8(withdrawn.stderr)
            .unwrap()
            .contains("was already answered cut")
    );
    let claim = wf_json(state_dir, &["tracker", "claim", "--holder", "lane"]);
    assert_eq!(claim["unit"]["id"], 1);
}

fn wf_in(dir: &Path, state_dir: &Path, args: &[&str]) -> Output {
    command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), state_dir)
        .args(args)
        .current_dir(dir)
        .env("WF_STATE_DIR", state_dir)
        .env("GIT_CEILING_DIRECTORIES", state_dir.parent().unwrap())
        .output()
        .unwrap()
}

fn git_in(dir: &Path, args: &[&str]) -> String {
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
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn add_from_resolves_the_rev_in_the_checkout_pins_it_and_show_says_where_the_unit_starts() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path().join("state");
    let repo = temp.path().join("repo");
    let plain = temp.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    git_in(&repo, &["init", "-q"]);
    std::fs::write(repo.join("a.txt"), "a").unwrap();
    git_in(&repo, &["add", "-A"]);
    git_in(&repo, &["commit", "-q", "-m", "begun"]);
    let sha = git_in(&repo, &["rev-parse", "HEAD"]);
    let stderr = |output: Output| {
        assert!(!output.status.success(), "{output:?}");
        String::from_utf8(output.stderr).unwrap()
    };
    let unresolved = stderr(wf_in(
        &repo,
        &state_dir,
        &["tracker", "add", "t", "--from", "no-such-branch"],
    ));
    assert!(
        unresolved.contains("--from \"no-such-branch\" does not resolve to a commit"),
        "{unresolved}"
    );
    let outside = stderr(wf_in(
        &plain,
        &state_dir,
        &["tracker", "add", "t", "--from", "HEAD"],
    ));
    assert!(outside.contains("not in a git checkout"), "{outside}");
    assert!(!state_dir.join("state.db").exists());
    let added = wf_in(
        &repo,
        &state_dir,
        &["--json", "tracker", "add", "carry on", "--from", "HEAD"],
    );
    assert!(added.status.success(), "{added:?}");
    let added: Value = serde_json::from_slice(&added.stdout).unwrap();
    assert_eq!(added["starts_from"], sha.as_str());
    assert_eq!(git_in(&repo, &["rev-parse", "refs/wf/start/t1"]), sha);
    let shown = wf_in(&repo, &state_dir, &["tracker", "show", "1"]);
    assert!(
        String::from_utf8(shown.stdout)
            .unwrap()
            .contains(&format!("starts from: {sha}")),
    );
}

#[test]
fn a_unit_carries_its_payload_key_labels_and_priority_through_show_and_list() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    let added = wf_json(
        state_dir,
        &[
            "tracker",
            "add",
            "fireball",
            "--payload",
            r#"{"character":"mage","move":"fireball"}"#,
            "--key",
            "mage/fireball",
            "--label",
            "mage",
            "--label",
            "big",
            "--priority",
            "-2",
        ],
    );
    assert_eq!(
        (&added["id"], &added["added"]),
        (&Value::from(1), &Value::from(true))
    );
    let open = wf_json(
        state_dir,
        &["tracker", "add", "fireball again", "--key", "mage/fireball"],
    );
    assert_eq!(
        (&open["unit"]["id"], &open["added"]),
        (&Value::from(1), &Value::from(false))
    );
    let again = wf(
        state_dir,
        &["tracker", "add", "fireball again", "--key", "mage/fireball"],
    );
    let again = String::from_utf8(again.stdout).unwrap();
    assert!(again.contains("not added: unit 1"), "{again}");
    wf(state_dir, &["tracker", "add", "plain"]);
    wf(state_dir, &["tracker", "add", "later"]);
    wf(state_dir, &["tracker", "label", "1", "-big", "+gpu"]);
    wf(state_dir, &["tracker", "prioritize", "3", "-5"]);

    let shown = wf_json(state_dir, &["tracker", "show", "1"]);
    let unit = &shown["unit"];
    assert_eq!(unit["payload"]["move"], "fireball");
    assert_eq!(unit["key"], "mage/fireball");
    assert_eq!(unit["labels"], serde_json::json!(["gpu", "mage"]));
    assert_eq!(unit["priority"], -2);
    let human = String::from_utf8(wf(state_dir, &["tracker", "show", "1"]).stdout).unwrap();
    for line in [
        "key: mage/fireball",
        "labels: gpu mage",
        "priority: -2",
        r#"payload: {"character":"mage","move":"fireball"}"#,
    ] {
        assert!(human.contains(line), "{line} in {human}");
    }

    let list = wf_json(state_dir, &["tracker", "list"]);
    let ids: Vec<&Value> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|unit| &unit["id"])
        .collect();
    assert_eq!(ids, vec![&Value::from(2), &Value::from(1), &Value::from(3)]);
    assert_eq!(list[1]["payload"]["character"], "mage");
    assert_eq!(list[1]["key"], "mage/fireball");
    assert_eq!(list[1]["priority"], -2);
    let gpu = wf_json(state_dir, &["tracker", "list", "--label", "gpu"]);
    assert_eq!(gpu.as_array().unwrap().len(), 1);
    assert_eq!(gpu[0]["labels"], serde_json::json!(["gpu", "mage"]));

    failing(state_dir, &["tracker", "add", "x", "--label", "Big"]);
    failing(state_dir, &["tracker", "add", "x", "--payload", "{nope"]);
    failing(state_dir, &["tracker", "label", "1", "gpu"]);
    failing(state_dir, &["tracker", "add", "x", "--label=-weird"]);
    failing(state_dir, &["tracker", "label", "1", "+-odd"]);

    wf(state_dir, &["tracker", "label", "1", "+v"]);
    wf(state_dir, &["tracker", "label", "1", "--", "-v"]);
    let shown = wf_json(state_dir, &["tracker", "show", "1"]);
    assert_eq!(shown["unit"]["labels"], serde_json::json!(["gpu", "mage"]));
    let both = wf_json(
        state_dir,
        &["tracker", "list", "--state", "queued", "--label", "mage"],
    );
    assert_eq!(both.as_array().unwrap().len(), 1);
}

#[test]
fn show_lists_a_units_children_and_names_a_childs_parent_and_drop_names_the_children_it_leaves_open()
 {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    let text = |output: Output| String::from_utf8(output.stdout).unwrap();
    for title in ["the whole", "part a", "part b", "part c"] {
        wf(state_dir, &["tracker", "add", title]);
    }
    let claim = wf_json(state_dir, &["tracker", "claim", "--holder", "lane"]);
    assert_eq!(claim["unit"]["id"], 1);
    let db = rusqlite::Connection::open(state_dir.join("state.db")).unwrap();
    for (seq, key, child) in [(0, "a", 2), (1, "b", 3), (2, "c", 4)] {
        db.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             VALUES (1, 1, ?1, 'add_unit', json_object('key', ?2), 0)",
            rusqlite::params![seq, key],
        )
        .unwrap();
        db.execute(
            "UPDATE effect SET result = json_object('unit', ?1, 'filed', json('true')), ended_at = 0 WHERE seq = ?2",
            rusqlite::params![child, seq],
        )
        .unwrap();
    }
    let claim = wf_json(state_dir, &["tracker", "claim", "--holder", "lane"]);
    assert_eq!(claim["unit"]["id"], 2);
    wf(
        state_dir,
        &["tracker", "finish", "2", "--attempt", "1", "--note", "done"],
    );
    let shown = text(wf(state_dir, &["tracker", "show", "1"]));
    assert!(
        shown.contains(
            "children (3):\n  unit 2 \"part a\" (done), key a\n  unit 3 \"part b\" (queued), key b\n  unit 4 \"part c\" (queued), key c\n"
        ),
        "{shown}"
    );
    let shown = text(wf(state_dir, &["tracker", "show", "3"]));
    assert!(
        shown.contains("filed by unit 1 \"the whole\" (claimed) under key b\n"),
        "{shown}"
    );
    let shown = wf_json(state_dir, &["tracker", "show", "3"]);
    assert_eq!(shown["parent"]["unit"]["id"], 1);
    assert_eq!(shown["parent"]["key"], "b");
    wf(
        state_dir,
        &[
            "tracker",
            "escalate",
            "1",
            "--attempt",
            "1",
            "--reason",
            "can't",
        ],
    );
    let parked = text(wf(state_dir, &["tracker", "park", "1", "--note", "wait"]));
    assert_eq!(
        parked,
        "unit 1: parked (attempt 1)\n2 children are still open, left as they are:\n  unit 3 \"part b\" (queued), key b\n  unit 4 \"part c\" (queued), key c\n"
    );
    let dropped = text(wf(
        state_dir,
        &["tracker", "drop", "1", "--note", "not after all"],
    ));
    assert_eq!(
        dropped,
        "unit 1: dropped (attempt 1)\n2 children are still open, left as they are:\n  unit 3 \"part b\" (queued), key b\n  unit 4 \"part c\" (queued), key c\n"
    );
    let listed = wf_json(state_dir, &["tracker", "list"]);
    let states: Vec<(&Value, &Value)> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|unit| (&unit["id"], &unit["state"]))
        .collect();
    assert_eq!(
        states,
        [
            (&Value::from(1), &Value::from("dropped")),
            (&Value::from(2), &Value::from("done")),
            (&Value::from(3), &Value::from("queued")),
            (&Value::from(4), &Value::from("queued")),
        ],
        "nothing cascades: only the parent was dropped"
    );
    let parked = text(wf(state_dir, &["tracker", "park", "3", "--note", "later"]));
    assert_eq!(parked, "unit 3: parked (attempt 0)\n");
}

#[test]
fn plain_wf_refuses_a_need_on_a_probe_and_reads_a_need_on_a_time() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    let refused = failing(
        state_dir,
        &[
            "tracker",
            "add",
            "use foo 2",
            "--needs",
            "probe:crate-published:foo@2.0",
        ],
    );
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains(wf::PLAIN_WF_RUNS_NO_PROBES),
        "{refused:?}"
    );
    wf(
        state_dir,
        &[
            "tracker",
            "add",
            "score tonight",
            "--needs",
            "after:2999-01-01T00:00:00Z",
        ],
    );
    let shown = wf_json(state_dir, &["tracker", "show", "1"]);
    assert_eq!(
        shown["needs"][0]["on"],
        serde_json::json!({ "kind": "time", "at": "2999-01-01T00:00:00Z", "passed": false })
    );
    let claim = wf_json(state_dir, &["tracker", "claim", "--holder", "lane-1"]);
    assert!(claim.get("unit").is_none(), "{claim}");
    wf(
        state_dir,
        &["tracker", "unneed", "1", "after:2999-01-01T00:00:00Z"],
    );
    let claim = wf_json(state_dir, &["tracker", "claim", "--holder", "lane-1"]);
    assert_eq!(claim["unit"]["id"], 1, "{claim}");
}

#[test]
fn a_note_is_kept_with_the_unit_and_needs_words() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    wf(state_dir, &["tracker", "add", "Paint the shed"]);
    let noted = wf_json(state_dir, &["tracker", "note", "1", "bought paint"]);
    assert_eq!(noted["state"], "queued", "{noted}");
    failing(state_dir, &["tracker", "note", "1", ""]);
    let shown = wf_json(state_dir, &["tracker", "show", "1"]);
    let transitions = shown["transitions"].as_array().unwrap();
    assert_eq!(transitions.len(), 1, "{shown}");
    assert_eq!(transitions[0]["event"], "note", "{shown}");
    assert_eq!(transitions[0]["note"], "bought paint", "{shown}");
}

#[test]
fn answering_what_a_stuck_unit_asked_names_the_unit_to_requeue() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    wf(state_dir, &["tracker", "add", "Paint the shed"]);
    wf(state_dir, &["tracker", "claim", "--holder", "lane"]);
    rusqlite::Connection::open(state_dir.join("state.db"))
        .unwrap()
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 1, 'session', '{}', 0)",
            [],
        )
        .unwrap();
    let submitted = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), state_dir)
        .args(["submit", "--outcome", "needs", "--report", "Which colour?"])
        .env("WF_STATE_DIR", state_dir)
        .env("WF_UNIT", "1")
        .env("WF_ATTEMPT", "1")
        .env("WF_EFFECT", "1")
        .output()
        .unwrap();
    assert!(submitted.status.success(), "{submitted:?}");
    wf(
        state_dir,
        &[
            "tracker",
            "escalate",
            "1",
            "--attempt",
            "1",
            "--reason",
            "needs: Which colour?",
        ],
    );
    let answered =
        String::from_utf8(wf(state_dir, &["tracker", "answer", "q:1", "--note", "green"]).stdout)
            .unwrap();
    assert!(
        answered.ends_with(
            ": green\nunit 1 \"Paint the shed\" asked this and is stuck: requeue it with `tracker requeue 1`\n"
        ),
        "{answered}"
    );
}

fn wf_from(dir: &Path, args: &[&str]) -> Output {
    let output = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), dir)
        .args(args)
        .current_dir(dir)
        .env_remove("WF_STATE_DIR")
        .output()
        .unwrap();
    assert!(output.status.success(), "wf {args:?}: {output:?}");
    output
}

#[test]
fn a_worktree_of_the_checkout_finds_the_main_checkouts_state() {
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("main");
    std::fs::create_dir_all(&main).unwrap();
    git_in(&main, &["init", "-q", "-b", "main"]);
    git_in(&main, &["commit", "-q", "--allow-empty", "-m", "first"]);
    let elsewhere = temp.path().join("elsewhere");
    git_in(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "side",
            elsewhere.to_str().unwrap(),
        ],
    );
    wf_from(&main, &["tracker", "add", "added in the main checkout"]);
    let listed: Value =
        serde_json::from_slice(&wf_from(&elsewhere, &["--json", "tracker", "list"]).stdout)
            .unwrap();
    assert_eq!(listed[0]["title"], "added in the main checkout", "{listed}");
    assert!(!elsewhere.join(".wf").exists());
}

#[test]
fn find_says_where_a_word_is_and_what_it_searched_when_nothing_has_it() {
    let temp = tempfile::tempdir().unwrap();
    let state_dir = temp.path();
    wf(state_dir, &["tracker", "add", "Mend the gate"]);
    wf(state_dir, &["tracker", "note", "1", "the hinge is brass"]);
    let shown = |args: &[&str]| String::from_utf8(wf(state_dir, args).stdout).unwrap();
    assert_eq!(
        shown(&["find", "brass", "wombat"]),
        "FOUND   STATE   AGE                 WORDS   TEXTS  WHERE  TEXT\n\
         unit 1  queued  less than a minute  1 of 2  1      note   the hinge is brass\n"
    );
    assert_eq!(
        shown(&["find", "wombat"]),
        "Nothing found for wombat. Searched: titles, keys, bodies, reports, review findings, notes and reasons, questions (1 unit, 0 questions).\n"
    );
    assert_eq!(
        shown(&["find", "brass", "--in", "report"]),
        "Nothing found for brass. Searched: reports (1 unit).\n"
    );
    let json = wf_json(state_dir, &["find", "brass"]);
    assert_eq!(json["found"][0]["unit"], 1, "{json}");
    assert_eq!(json["found"][0]["in"], "note", "{json}");
}

#[test]
fn a_stuck_unit_is_done_on_a_persons_word_only_when_it_is_given_and_show_tells_whose() {
    let state = tempfile::tempdir().unwrap();
    let state = state.path();
    wf(state, &["tracker", "add", "Fold the map"]);
    wf(state, &["tracker", "claim", "--holder", "me"]);
    wf(
        state,
        &[
            "tracker",
            "escalate",
            "1",
            "--attempt",
            "1",
            "--reason",
            "w",
        ],
    );
    let refused = failing(state, &["tracker", "done", "1"]);
    let refused = String::from_utf8(refused.stderr).unwrap();
    assert!(refused.contains("--on-my-word"), "{refused}");
    wf(
        state,
        &[
            "tracker",
            "done",
            "1",
            "--on-my-word",
            "--note",
            "sent by mail",
        ],
    );
    let shown = String::from_utf8(wf(state, &["tracker", "show", "1"]).stdout).unwrap();
    assert!(shown.starts_with("unit 1: done"), "{shown}");
    let last = shown.lines().last().unwrap();
    assert!(last.contains("stuck --vouch--> done"), "{shown}");
    assert!(
        last.ends_with("done on the word of owner, with no proof that it landed: sent by mail"),
        "{shown}"
    );
}

#[test]
fn steps_lists_what_an_attempt_did_with_its_waits_and_refuses_an_attempt_that_never_was() {
    let temp = tempfile::tempdir().unwrap();
    let state = temp.path();
    let text = |output: Output| String::from_utf8(output.stdout).unwrap();
    wf(state, &["tracker", "add", "Paint the shed"]);
    assert_eq!(
        text(wf(state, &["tracker", "steps", "1"])),
        "Paint the shed (unit 1) took no step\n"
    );
    wf(state, &["tracker", "claim", "--holder", "lane"]);
    rusqlite::Connection::open(state.join("state.db"))
        .unwrap()
        .execute_batch(
            r#"UPDATE transition SET at = 1800000000000 WHERE event = 'claim';
               INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
               VALUES (1, 1, 0, 'check', '{"name":"full","commit":"c"}', 1800000000000);
               UPDATE effect SET result = '{"check":"full","verdict":"fail","exit":1,"why":"exit 1"}',
                 ended_at = 1800000900000;
               INSERT INTO lane_wait (holder, waits_on, unit, attempt, why, started_at, ended_at)
               VALUES ('lane', 'room', 1, 1, 'no room', 1800000000000, 1800000600000);
               INSERT INTO transition (machine, subject, at, from_state, event, to_state, actor, detail)
               VALUES ('unit', 1, 1800001000000, 'claimed', 'finish', 'done', 'lane', '{"attempt":1}');"#,
        )
        .unwrap();
    assert_eq!(
        text(wf(state, &["tracker", "steps", "1"])),
        "Paint the shed (unit 1), attempt 1\n\n\
         STEP  NAME        START                 TOOK  WAITED        ENDED\n\
         0     check full  2027-01-15T08:00:00Z  15m   10m for room  failed: exit 1\n"
    );
    let all = wf_json(state, &["tracker", "steps", "1", "--all"]);
    let step = &all["steps"][0];
    assert_eq!(
        (&step["ms"], &step["ended"]),
        (&900_000.into(), &"fail".into())
    );
    assert_eq!(
        step["waited"],
        serde_json::json!([{ "for": "room", "ms": 600_000 }])
    );
    assert_eq!(step["given"]["name"], "full");
    let refused = failing(state, &["tracker", "steps", "1", "--attempt", "2"]);
    let refused = String::from_utf8(refused.stderr).unwrap();
    assert!(
        refused.contains("has no attempt 2: its last is attempt 1"),
        "{refused}"
    );
}

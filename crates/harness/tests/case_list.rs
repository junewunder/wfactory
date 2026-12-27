#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::fs;

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use support::{World, git, succeeds};

const SEALED: &str = r#"
[sealed_check]
command = ["sh", "hidden.sh"]
files = ["hidden.sh"]
time_limit = "1m"
"#;

fn past(attempt: u32) -> String {
    format!(
        "unit = 'issue:7'\nattempt = {attempt}\nbase = '{}'\n",
        "1".repeat(40)
    )
}

fn manifest(world: &World, id: &str, title: &str, split: &str, fields: &str) {
    let cases = world.repo().join("cases");
    fs::create_dir_all(&cases).unwrap();
    fs::write(
        cases.join(format!("{id}.toml")),
        format!("title = {title:?}\ngoal = '{id}'\nsplit = '{split}'\n{fields}"),
    )
    .unwrap();
    git(&world.repo(), &["add", "cases"]);
}

fn journal(world: &World) -> store::Store {
    let mut store =
        store::Store::open(&world.at("state/state.db"), uuid::Uuid::from_u128(1)).unwrap();
    let new = tracker::NewUnit {
        title: "Fixture",
        body: "",
        kind: "issue",
        needs: &[],
        starts_from: None,
        payload: None,
        labels: &[],
        priority: Default::default(),
    };
    tracker::Tracker::new(&mut store)
        .ensure("issue:7", &new, jiff::Timestamp::UNIX_EPOCH)
        .unwrap();
    store
}

fn step(conn: &Connection, attempt: u32, kind: &str, input: Value, result: Value) -> i64 {
    conn.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
         SELECT 1, ?1, count(*), ?2, ?3, 0 FROM effect WHERE unit = 1 AND attempt = ?1",
        params![attempt, kind, input.to_string()],
    )
    .unwrap();
    let id = conn.last_insert_rowid();
    conn.execute(
        "UPDATE effect SET result = ?1, ended_at = 1 WHERE id = ?2",
        params![result.to_string(), id],
    )
    .unwrap();
    id
}

fn workspace(conn: &Connection, attempt: u32) {
    let base = "1".repeat(40);
    step(
        conn,
        attempt,
        "workspace",
        json!({}),
        json!({"base": base, "head": base}),
    );
}

fn session(conn: &Connection, attempt: u32, said: &str) -> i64 {
    step(
        conn,
        attempt,
        "session",
        json!({"prompt":"quartz"}),
        json!({"said":said}),
    )
}

fn gather(conn: &Connection, attempt: u32, issue: Value) {
    workspace(conn, attempt);
    step(
        conn,
        attempt,
        "gather",
        json!({"name": "assignment.json"}),
        json!({"gathered":"content","content":issue.to_string()}),
    );
}

fn listing(world: &World) -> (String, Vec<Value>) {
    let run = |args: &[&str]| {
        let output = succeeds(world.usual(args));
        for bytes in [&output.stdout, &output.stderr] {
            let text = String::from_utf8_lossy(bytes);
            for secret in ["hidden.sh", "quartz", "cobalt", "amethyst", "sapphire"] {
                assert!(
                    !text.contains(secret),
                    "keep assignments, questions and sealed file names out of case list: {text}"
                );
            }
        }
        String::from_utf8(output.stdout).unwrap()
    };
    let words = run(&["case", "list"]);
    let rows: Vec<Value> = serde_json::from_str(&run(&["--json", "case", "list"])).unwrap();
    assert_eq!(words.lines().count(), rows.len(), "{words}");
    for (line, row) in words.lines().zip(&rows) {
        let text = |field: &str| row[field].as_str().unwrap();
        let title = text("title");
        let id = text("id");
        let split = text("split");
        let origin = text("origin");
        let here = if row["materialized"].as_bool().unwrap() {
            "yes"
        } else {
            "no"
        };
        assert!(
            line.starts_with(&format!(
                "{title} ({id})  {split}  {origin}  materialized {here}"
            )),
            "{line}"
        );
        for (field, label) in [
            ("sealed_check", "sealed check"),
            ("owner_decision", "operator decision"),
            ("prerequisites", "prerequisites"),
        ] {
            let answer = row[field]["answer"].as_str().unwrap();
            let reason = row[field]["reason"].as_str().unwrap();
            assert!(!reason.is_empty());
            assert!(
                line.contains(&format!("{label} {answer} ({reason})")),
                "{line}"
            );
        }
    }
    (words, rows)
}

#[test]
fn the_cases_with_a_question_without_one_and_without_a_journaled_attempt_are_distinct() {
    let world = World::new();
    manifest(
        &world,
        "asked",
        "Pick a color",
        "held-out",
        &format!("{}{SEALED}", past(1)),
    );
    manifest(&world, "neither", "Count colors", "development", &past(2));
    manifest(&world, "unseen", "Sort colors", "development", &past(3));
    let store = journal(&world);
    let conn = store.sql().unwrap();
    gather(
        conn,
        1,
        json!({
            "body":"quartz",
            "linkedIssuesLeftOut":0,
            "blockedBy":{"nodes":[{"number":3,"title":"cobalt","state":"OPEN","url":"amethyst"}],"totalCount":2}
        }),
    );
    let asked = session(conn, 1, "done");
    conn.execute(
        "INSERT INTO question (title, created_at) VALUES ('sapphire', 0)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO asked (effect, question) VALUES (?1, 1)",
        [asked],
    )
    .unwrap();
    session(conn, 1, "done");
    gather(
        conn,
        2,
        json!({"blockedBy":{"nodes":[],"totalCount":0},"linkedIssuesLeftOut":0}),
    );
    session(conn, 2, "done");
    step(conn, 2, "review", json!({}), json!({"said":"needs"}));
    drop(store);
    let path = world.at("state/state.db");
    let before = fs::read(&path).unwrap();
    let (words, rows) = listing(&world);
    assert_eq!(
        before,
        fs::read(path).unwrap(),
        "list must leave the journal unchanged"
    );
    assert!(!world.at("state/cases").exists());
    assert_eq!(rows.len(), 3);
    let lines: Vec<_> = words.lines().collect();
    assert!(lines[0].starts_with("Pick a color (asked)  held-out  historical  materialized no"));
    assert!(
        lines[1].starts_with("Count colors (neither)  development  historical  materialized no")
    );
    assert!(lines[2].starts_with("Sort colors (unseen)  development  historical  materialized no"));
    let answers = |field: &str| {
        rows.iter()
            .map(|row| row[field]["answer"].as_str().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(answers("sealed_check"), ["yes", "no", "no"]);
    assert_eq!(answers("owner_decision"), ["yes", "no", "unknown"]);
    assert_eq!(answers("prerequisites"), ["yes", "no", "unknown"]);
    assert!(lines[0].contains("prerequisites yes (incomplete)"));
    assert!(lines[1].contains("prerequisites no (complete, empty)"));
    assert!(lines[2].contains("prerequisites unknown (list unavailable)"));
}

#[test]
fn a_complete_list_can_lack_a_prerequisite_when_linked_issues_were_left_out() {
    let world = World::new();
    manifest(&world, "empty", "Count colors", "held-out", &past(1));
    manifest(&world, "listed", "Pick a color", "held-out", &past(2));
    manifest(&world, "uncounted", "Sort colors", "held-out", &past(3));
    let store = journal(&world);
    let conn = store.sql().unwrap();
    gather(
        conn,
        1,
        json!({"blockedBy":{"nodes":[],"totalCount":0},"linkedIssuesLeftOut":1}),
    );
    gather(
        conn,
        2,
        json!({
            "blockedBy":{"nodes":[{"number":3,"title":"cobalt","state":"OPEN","url":"amethyst"}],"totalCount":1},
            "linkedIssuesLeftOut":2
        }),
    );
    gather(conn, 3, json!({"blockedBy":{"nodes":[],"totalCount":0}}));
    let (_, rows) = listing(&world);
    assert_eq!(
        rows[0]["prerequisites"],
        json!({"answer":"unknown","reason":"complete, empty, 1 linked issue left out may be a prerequisite"}),
        "report unknown when a linked issue could be the only prerequisite"
    );
    assert_eq!(
        rows[1]["prerequisites"],
        json!({"answer":"yes","reason":"complete, 2 linked issues left out may include prerequisites"}),
        "keep the count of linked issues left out beside a known prerequisite"
    );
    assert_eq!(
        rows[2]["prerequisites"],
        json!({"answer":"unknown","reason":"complete, empty, unknown how many linked issues were left out"}),
        "require an explicit zero before ruling out prerequisites"
    );
}

#[test]
fn a_missing_journal_cannot_rule_out_an_owner_decision_even_when_the_case_is_here() {
    let world = World::new();
    manifest(&world, "carried", "Mix colors", "held-out", &past(1));
    let case = world.at("state/cases/carried");
    fs::create_dir_all(case.join("assignment")).unwrap();
    fs::write(case.join("given.json"), "quartz").unwrap();
    fs::write(case.join("assignment/assignment.json"), json!({
        "body":"cobalt",
        "blockedBy":{"nodes":[{"number":4,"title":"sapphire","state":"CLOSED","url":"amethyst"}],"totalCount":1}
    }).to_string()).unwrap();
    let (words, rows) = listing(&world);
    assert!(
        !world.at("state/state.db").exists(),
        "list must not create a missing journal"
    );
    assert_eq!(rows[0]["materialized"], true);
    assert_eq!(
        rows[0]["owner_decision"]["answer"], "unknown",
        "without a journal report unknown, never no"
    );
    assert!(words.contains("operator decision unknown"), "{words}");
    assert!(
        words
            .contains("prerequisites yes (complete, unknown how many linked issues were left out)"),
        "{words}"
    );
}

#[test]
fn a_session_that_said_needs_counts_even_without_an_asked_row() {
    let world = World::new();
    manifest(&world, "needs", "Choose", "development", &past(1));
    let store = journal(&world);
    let conn = store.sql().unwrap();
    gather(
        conn,
        1,
        json!({"blockedBy":{"nodes":[],"totalCount":"quartz"}}),
    );
    step(
        conn,
        1,
        "session",
        json!({}),
        json!({"said":"needs","question":"sapphire"}),
    );
    session(conn, 1, "done");
    let (words, rows) = listing(&world);
    assert_eq!(rows[0]["owner_decision"]["answer"], "yes");
    assert!(words.contains("ended with needs"), "{words}");
    assert_eq!(rows[0]["prerequisites"]["answer"], "unknown");
}

#[test]
fn a_synthetic_case_has_its_own_gathered_issue_and_no_attempt() {
    let world = World::new();
    let dir = world.repo().join("cases/sample/assignment");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("assignment.json"),
        json!({
            "body":"amethyst",
            "linkedIssuesLeftOut":0,
            "blockedBy":{"nodes":[],"totalCount":1},
        })
        .to_string(),
    )
    .unwrap();
    manifest(
        &world,
        "sample",
        "Choose\na shade",
        "held-out",
        &format!("synthetic = true\n{SEALED}"),
    );
    let (words, rows) = listing(&world);
    assert_eq!(words.lines().count(), 1);
    assert!(
        words.starts_with("Choose a shade (sample)  held-out  synthetic  materialized no"),
        "{words}"
    );
    assert_eq!(rows[0]["origin"], "synthetic");
    assert_eq!(rows[0]["sealed_check"]["answer"], "yes");
    assert_eq!(rows[0]["owner_decision"]["answer"], "unknown");
    assert_eq!(rows[0]["prerequisites"]["answer"], "yes");
    assert!(words.contains("prerequisites yes (incomplete)"), "{words}");
}

#[test]
fn a_marked_choice_is_an_owner_decision_unless_delegated_and_its_options_stay_in_the_manifest() {
    let world = World::new();
    let kinds = [
        ("answered", "yes"),
        ("delegated", "no"),
        ("unresolved", "yes"),
    ];
    for (kind, _) in kinds {
        manifest(
            &world,
            kind,
            "Choose a shade",
            "held-out",
            &format!(
                "synthetic = true\n[owner_choice]\nkind = '{kind}'\noptions = ['cobalt', 'amethyst']\n"
            ),
        );
    }
    let (words, rows) = listing(&world);
    assert_eq!(rows.len(), kinds.len());
    for ((kind, answer), (line, row)) in kinds.into_iter().zip(words.lines().zip(&rows)) {
        let reason = format!("{kind} choice marked in manifest");
        assert_eq!(
            row["owner_decision"],
            json!({"answer": answer, "reason": reason})
        );
        assert!(
            line.contains(&format!("operator decision {answer} ({reason})")),
            "{line}"
        );
    }
}

#[test]
fn only_tracked_case_manifests_get_a_line() {
    let world = World::new();
    let cases = world.repo().join("cases");
    fs::create_dir_all(cases.join("draft/base")).unwrap();
    fs::write(cases.join("draft/base/Cargo.toml"), "").unwrap();
    git(&world.repo(), &["add", "cases"]);
    fs::write(cases.join("draft.toml"), "unfinished").unwrap();
    fs::create_dir_all(world.at("state/cases/left-over")).unwrap();
    let (words, rows) = listing(&world);
    assert!(words.is_empty(), "{words:?}");
    assert!(rows.is_empty());
}

#[test]
fn a_missing_gather_does_not_hide_a_decision_or_allow_a_different_base() {
    let world = World::new();
    manifest(&world, "chosen", "Choose a shade", "development", &past(1));
    manifest(
        &world,
        "different",
        "Choose a tint",
        "development",
        &past(1).replace(&"1".repeat(40), &"2".repeat(40)),
    );
    let store = journal(&world);
    let conn = store.sql().unwrap();
    workspace(conn, 1);
    session(conn, 1, "needs");
    let (_, rows) = listing(&world);
    assert_eq!(rows[0]["owner_decision"]["answer"], "yes");
    assert_eq!(rows[0]["prerequisites"]["answer"], "unknown");
    assert_eq!(rows[1]["owner_decision"]["answer"], "unknown");
}

#[test]
fn a_manifest_error_does_not_print_a_sealed_file_name() {
    let world = World::new();
    let broken = SEALED.replace("[\"hidden.sh\"]", "\"hidden.sh\"");
    manifest(
        &world,
        "broken",
        "Pick a color",
        "held-out",
        &format!("{}{broken}", past(1)),
    );
    let output = world.usual(&["case", "list"]).output().unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("cases/broken.toml"), "{error}");
    assert!(!error.contains("hidden.sh"), "{error}");
}

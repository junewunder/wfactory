#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Command;

use test_services::command_in_world;

#[test]
fn the_factory_has_the_case_command_and_refuses_a_case_with_no_journal_by_its_title_and_id() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let state_dir = root.join("state");
    std::fs::create_dir_all(root.join("cases")).unwrap();
    std::fs::create_dir(&state_dir).unwrap();
    let init = Command::new("git")
        .args(["init", "-q"])
        .current_dir(root)
        .status()
        .unwrap();
    assert!(init.success());
    let revision = "1".repeat(40);
    std::fs::write(
        root.join("cases/greet.toml"),
        format!("title = \"Greet the world\"\nunit = \"issue:7\"\ngoal = \"issue:7\"\nattempt = 1\nbase = \"{revision}\"\nlanded = \"{revision}\"\nsplit = \"held-out\"\n"),
    )
    .unwrap();
    let ran = command_in_world(env!("CARGO_BIN_EXE_wfactory"), root)
        .args(["case", "materialize", "greet", "--use", "evaluation"])
        .current_dir(root)
        .env("WF_STATE_DIR", &state_dir)
        .env_remove("WFACTORY_CODEX_MODEL")
        .env_remove("WFACTORY_CODEX_SHARE")
        .env_remove("WFACTORY_CODEX_REVIEWS")
        .env_remove("WFACTORY_CLAUDE_EFFORT")
        .env_remove("WFACTORY_CODEX_EFFORT")
        .env_remove("WFACTORY_RED_BASE")
        .env_remove("WFACTORY_CHOSEN_TESTS")
        .env_remove("WFACTORY_SECOND_ARM")
        .env_remove("WFACTORY_SECOND_ARM_SHARE")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&ran.stderr);
    assert!(!ran.status.success(), "{ran:?}");
    assert!(
        said.contains("Greet the world (greet)") && said.contains("holds no attempt 1"),
        "{said}"
    );
    assert!(!state_dir.join("cases").exists());
}

#[test]
fn case_show_prints_the_record_of_a_materialized_case() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let case = root.join("state/cases/greet");
    std::fs::create_dir_all(root.join("cases")).unwrap();
    std::fs::create_dir_all(&case).unwrap();
    let init = Command::new("git")
        .args(["init", "-q"])
        .current_dir(root)
        .status()
        .unwrap();
    assert!(init.success());
    let revision = "1".repeat(40);
    std::fs::write(
        root.join("cases/greet.toml"),
        format!("title = \"Greet the world\"\nunit = \"issue:7\"\ngoal = \"issue:7\"\nattempt = 1\nbase = \"{revision}\"\nlanded = \"{revision}\"\nsplit = \"held-out\"\n"),
    )
    .unwrap();
    let unknown = || cases::Field::Unknown(String::from("not in the fixture"));
    let given = cases::Given {
        prompt: cases::Field::Known(wf::json!("Say hello.\nLoudly.")),
        sent_prompt: unknown(),
        ground_rules: unknown(),
        read_first: unknown(),
        may_run: cases::Field::Known(wf::json!([])),
        may_start: unknown(),
        time_limit: unknown(),
        worker: unknown(),
        provider: unknown(),
        wf_build: unknown(),
    };
    let mut record = wf::json!(given);
    std::fs::write(case.join(cases::GIVEN_FILE), record.to_string()).unwrap();
    let assignment = case.join(cases::ASSIGNMENT_DIR);
    std::fs::create_dir(&assignment).unwrap();
    let gathered = assignment.join("assignment.json");
    std::fs::write(&gathered, "offline").unwrap();
    let shown = |args: &[&str]| {
        let ran = command_in_world(env!("CARGO_BIN_EXE_wfactory"), root)
            .args(args)
            .current_dir(root)
            .env("WF_STATE_DIR", root.join("state"))
            .env_remove("WFACTORY_CODEX_MODEL")
            .env_remove("WFACTORY_CODEX_SHARE")
            .env_remove("WFACTORY_CODEX_REVIEWS")
            .env_remove("WFACTORY_CLAUDE_EFFORT")
            .env_remove("WFACTORY_CODEX_EFFORT")
            .env_remove("WFACTORY_RED_BASE")
            .env_remove("WFACTORY_CHOSEN_TESTS")
            .env_remove("WFACTORY_SECOND_ARM")
            .env_remove("WFACTORY_SECOND_ARM_SHARE")
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    };
    let words = shown(&["case", "show", "greet", "--use", "evaluation"]);
    for part in [
        "Greet the world (greet)",
        "## prompt\nSay hello.\nLoudly.\n",
        "## checks offered\n[]\n",
        "## jobs offered\nunknown: not in the fixture\n",
        "## prerequisites\nunavailable: the gathered assignment.json is not a JSON object: ",
    ] {
        assert!(words.contains(part), "{part}: {words}");
    }
    let issue = wf::json!({
        "body": "Blocked by issue 12.",
        "parent": null,
        "blockedBy": {"nodes": [{
            "number": 5,
            "title": "Learn to speak",
            "state": "CLOSED",
            "url": "https://example.test/o/r/issues/5",
        }], "totalCount": 2},
    });
    std::fs::write(&gathered, issue.to_string()).unwrap();
    let words = shown(&["case", "show", "greet", "--use", "evaluation"]);
    for part in [
        "## prerequisites\nincomplete, 1 of 2 listed:\n- Learn to speak (#5, closed) https://example.test/o/r/issues/5\n",
        "## sub-issues\nunavailable: the gathered issue has no subIssues field\n",
        "## parent\nnone\n",
    ] {
        assert!(words.contains(part), "{part}: {words}");
    }
    let json: wf::Value = serde_json::from_str(&shown(&[
        "--json",
        "case",
        "show",
        "greet",
        "--use",
        "evaluation",
    ]))
    .unwrap();
    record["prerequisites"] =
        wf::json!({"incomplete": {"seen": issue["blockedBy"]["nodes"], "total": 2}});
    record["sub_issues"] = wf::json!({"unavailable": "the gathered issue has no subIssues field"});
    record["parent"] = wf::json!("none");
    record["linked_issues_left_out"] = wf::Value::Null;
    assert_eq!(json, record);
}

#[test]
fn a_case_is_not_materialized_shown_or_validated_without_saying_what_for() {
    let dir = tempfile::tempdir().unwrap();
    for verb in ["materialize", "show", "validate"] {
        let ran = command_in_world(env!("CARGO_BIN_EXE_wfactory"), dir.path())
            .args(["case", verb, "greet"])
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&ran.stderr);
        assert!(!ran.status.success(), "{ran:?}");
        assert!(said.contains("--use <use>"), "{said}");
    }
}

#[test]
fn case_cut_names_the_case_and_says_when_its_unit_has_not_landed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let state_dir = root.join("state");
    std::fs::create_dir(&state_dir).unwrap();
    let init = Command::new("git")
        .args(["init", "-q"])
        .current_dir(root)
        .status()
        .unwrap();
    assert!(init.success());
    let base = "1".repeat(40);
    let mut store =
        store::Store::open(&state_dir.join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
    let new = tracker::NewUnit {
        title: "Greet",
        body: "",
        kind: "issue",
        needs: &[],
        starts_from: None,
        payload: None,
        labels: &[],
        priority: Default::default(),
    };
    tracker::Tracker::new(&mut store)
        .ensure("github:o/r#7", &new, jiff::Timestamp::UNIX_EPOCH)
        .unwrap();
    store
        .sql()
        .unwrap()
        .execute_batch(&format!(
            r#"INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES
                 (1, 1, 0, 'workspace', '{{}}', 0),
                 (1, 1, 1, 'gather', '{{"name":"assignment.json"}}', 0),
                 (1, 1, 2, 'session', '{{"prompt":"Greet."}}', 0),
                 (1, 1, 3, 'gather', '{{"name":"updates.json"}}', 0);
               UPDATE effect SET result = '{{"gathered":"content","content":"later"}}', ended_at = 1 WHERE seq = 3;
               UPDATE effect SET result = '{{"base":"{base}","head":"{base}"}}', ended_at = 1 WHERE seq = 0;
               UPDATE effect SET result = '{{"gathered":"content","content":"{{\"title\":\"Greet the world\",\"parent\":null}}"}}', ended_at = 1 WHERE seq = 1;"#
        ))
        .unwrap();
    drop(store);
    let cut = |unit: &str, id: &str, attempt: &str| {
        command_in_world(env!("CARGO_BIN_EXE_wfactory"), root)
            .args(["case", "cut", unit, "--id", id, "--attempt", attempt])
            .args(["--split", "held-out"])
            .current_dir(root)
            .env("WF_STATE_DIR", &state_dir)
            .env_remove("WFACTORY_CODEX_MODEL")
            .env_remove("WFACTORY_CODEX_SHARE")
            .env_remove("WFACTORY_CODEX_REVIEWS")
            .env_remove("WFACTORY_CLAUDE_EFFORT")
            .env_remove("WFACTORY_CODEX_EFFORT")
            .env_remove("WFACTORY_RED_BASE")
            .env_remove("WFACTORY_CHOSEN_TESTS")
            .env_remove("WFACTORY_SECOND_ARM")
            .env_remove("WFACTORY_SECOND_ARM_SHARE")
            .output()
            .unwrap()
    };
    let ran = cut("o/r#7", "greet", "1");
    assert!(ran.status.success(), "{ran:?}");
    let said = String::from_utf8(ran.stdout).unwrap();
    assert!(
        said.starts_with("Greet the world (greet) ")
            && said.contains("has not landed")
            && said.contains("\nupdates.json was gathered only after the first session began"),
        "{said}"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("cases/greet.toml")).unwrap(),
        format!(
            "title = \"Greet the world\"\nunit = \"github:o/r#7\"\ngoal = \"github:o/r#7\"\nattempt = 1\nbase = \"{base}\"\nsplit = \"held-out\"\n"
        )
    );

    let mut store =
        store::Store::open(&state_dir.join("state.db"), uuid::Uuid::from_u128(1)).unwrap();
    store
        .sql()
        .unwrap()
        .execute_batch("UPDATE unit SET state = 'done'")
        .unwrap();
    tracker::Tracker::new(&mut store)
        .ensure("github:o/r#7", &new, jiff::Timestamp::UNIX_EPOCH)
        .unwrap();
    let newer = "2".repeat(40);
    store
        .sql()
        .unwrap()
        .execute_batch(&format!(
            r#"INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                 SELECT 2, tries.attempt, seq, kind, input, started_at
                 FROM effect, (SELECT 1 AS attempt UNION SELECT 2) AS tries WHERE unit = 1;
               UPDATE effect SET ended_at = 1, result = (
                   SELECT replace(older.result, '{base}', '{newer}') FROM effect AS older
                   WHERE older.unit = 1 AND older.seq = effect.seq)
                 WHERE unit = 2 AND kind != 'session';"#
        ))
        .unwrap();
    drop(store);
    let ran = cut("1", "older", "1");
    assert!(ran.status.success(), "{ran:?}");
    let older = std::fs::read_to_string(root.join("cases/older.toml")).unwrap();
    assert!(older.contains(&base), "{older}");
    let ran = cut("1", "second", "2");
    let said = String::from_utf8_lossy(&ran.stderr);
    assert!(
        !ran.status.success() && said.contains("no attempt 2 of unit 1"),
        "{said}"
    );
    assert!(!root.join("cases/second.toml").exists());
    let ran = cut("o/r#7", "either", "1");
    let said = String::from_utf8_lossy(&ran.stderr);
    assert!(
        !ran.status.success() && said.contains("choose one by its base"),
        "{said}"
    );
}

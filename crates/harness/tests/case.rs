#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Command;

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
    let ran = Command::new(env!("CARGO_BIN_EXE_wfactory"))
        .args(["case", "materialize", "greet", "--use", "evaluation"])
        .current_dir(root)
        .env("WF_STATE_DIR", &state_dir)
        .env_remove("WFACTORY_CODEX_MODEL")
        .env_remove("WFACTORY_CODEX_SHARE")
        .env_remove("WFACTORY_CODEX_REVIEWS")
        .env_remove("WFACTORY_RED_BASE")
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
    let record = wf::json!(given);
    std::fs::write(case.join(cases::GIVEN_FILE), record.to_string()).unwrap();
    let shown = |args: &[&str]| {
        let ran = Command::new(env!("CARGO_BIN_EXE_wfactory"))
            .args(args)
            .current_dir(root)
            .env("WF_STATE_DIR", root.join("state"))
            .env_remove("WFACTORY_CODEX_MODEL")
            .env_remove("WFACTORY_CODEX_SHARE")
            .env_remove("WFACTORY_CODEX_REVIEWS")
            .env_remove("WFACTORY_RED_BASE")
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
    assert_eq!(json, record);
}

#[test]
fn a_case_is_not_materialized_shown_or_validated_without_saying_what_for() {
    for verb in ["materialize", "show", "validate"] {
        let ran = Command::new(env!("CARGO_BIN_EXE_wfactory"))
            .args(["case", verb, "greet"])
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&ran.stderr);
        assert!(!ran.status.success(), "{ran:?}");
        assert!(said.contains("--use <use>"), "{said}");
    }
}

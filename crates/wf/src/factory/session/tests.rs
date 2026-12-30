use std::path::PathBuf;

use clap::Parser;
use jiff::{SignedDuration, Timestamp};
use lane::{Codex, Script, WorkerChoice};
use serde_json::{Value, json};
use tracker::Tracker;

use super::Factory;
use crate::cli::{FactoryCli, FactoryCommand};
use crate::commands::open_store;

const TEXT: &str = "I greet the reader.";

fn at(second: i64) -> Timestamp {
    Timestamp::from_second(1_800_000_000 + second).unwrap()
}

struct Unit {
    dir: tempfile::TempDir,
    root: Option<PathBuf>,
}

impl Unit {
    fn claimed() -> Unit {
        let dir = tempfile::tempdir().unwrap();
        let mut store = open_store(dir.path(), at(0)).unwrap();
        let mut tracker = Tracker::new(&mut store);
        tracker.add("print the greeting", "", "fix", at(0)).unwrap();
        let claimed = tracker
            .claim("lane-1", SignedDuration::from_mins(5), at(1))
            .unwrap();
        assert!(claimed.is_ok());
        Unit { dir, root: None }
    }

    fn step(&self, seq: u32, kind: &str, input: Value, result: Option<Value>) -> PathBuf {
        let store = open_store(self.dir.path(), at(2)).unwrap();
        let conn = store.sql().unwrap();
        conn.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, ?1, ?2, ?3, 0)",
            rusqlite::params![seq, kind, input.to_string()],
        )
        .unwrap();
        if let Some(result) = result {
            conn.execute(
                "UPDATE effect SET result = ?2, ended_at = 1 WHERE seq = ?1",
                rusqlite::params![seq, result.to_string()],
            )
            .unwrap();
        }
        let output = self.dir.path().join(format!("{seq}.out"));
        conn.execute(
            "INSERT INTO job (id, name, tag, state, spec, launched_at) VALUES (?1, ?2, ?3, 'running', ?4, 0)",
            rusqlite::params![seq, format!("job-{seq}"), format!("t1.a1.s{seq}"), json!({"output": output}).to_string()],
        )
        .unwrap();
        output
    }

    fn submits(&self, seq: u32, outcome: &str, report: &str) {
        let store = open_store(self.dir.path(), at(3)).unwrap();
        store
            .sql()
            .unwrap()
            .execute(
                "INSERT INTO submission (effect, outcome, report, at) SELECT id, ?2, ?3, 0 FROM effect WHERE seq = ?1",
                rusqlite::params![seq, outcome, report],
            )
            .unwrap();
    }

    fn shown_by(&self, factory: &Factory, words: &[&str]) -> anyhow::Result<String> {
        let cli = FactoryCli::try_parse_from(["f", "session", "1"].iter().chain(words))?;
        let FactoryCommand::Session(args) = &cli.command else {
            panic!("{words:?} asks for something else");
        };
        let mut to = Vec::new();
        factory.write_sessions(
            args,
            self.root.as_deref(),
            self.dir.path(),
            at(9),
            cli.global.json,
            &mut to,
        )?;
        Ok(String::from_utf8(to)?)
    }

    fn shown(&self, words: &[&str]) -> String {
        self.shown_by(&Factory::new("f"), words).unwrap()
    }
}

fn asked(worker: Option<&str>) -> Value {
    json!({
        "prompt": "fix it", "time_limit": "PT1H", "may_run": [],
        "worker": worker.map(WorkerChoice::named),
    })
}

fn claude_said(text: &str) -> String {
    let line =
        json!({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}});
    format!("{line}\n")
}

#[test]
fn a_running_session_is_shown_from_its_prompt_to_its_last_whole_line() {
    let unit = Unit::claimed();
    let output = unit.step(2, "session", asked(None), None);
    std::fs::write(&output, claude_said(TEXT) + "{\"type\":\"assis").unwrap();
    let prompt = lane::sent_prompt_path(unit.dir.path(), tracker::UnitId(1), 1, 2);
    std::fs::create_dir_all(prompt.parent().unwrap()).unwrap();
    let words: String = (1..=12).map(|line| format!("line {line}\n")).collect();
    std::fs::write(&prompt, words).unwrap();
    let first_lines: String = (1..=10).map(|line| format!("  line {line}\n")).collect();
    assert_eq!(
        unit.shown(&[]),
        format!(
            "=== Unit 1, attempt 1, step 2: session by claude, no end recorded yet\nprint the greeting\nOutput: {}\n\nPrompt: {}\n{first_lines}  …\n\n{TEXT}\n\n",
            output.display(),
            prompt.display()
        )
    );
}

#[test]
fn a_session_whose_output_was_removed_says_so_and_still_prints_its_report() {
    let unit = Unit::claimed();
    let said = json!({"said": "done", "commit": "c", "report": "The greeting is printed."});
    unit.step(2, "session", asked(None), Some(said));
    unit.submits(2, "done", "The greeting is printed.");
    let shown = unit.shown(&[]);
    assert!(shown.contains("(the output was removed"), "{shown}");
    assert!(
        shown.ends_with("Report, done:\nThe greeting is printed.\n\n"),
        "the report is told once: {shown}"
    );

    let lost = json!({"said": "lost", "how": "the time limit of 1h ended it"});
    unit.step(3, "session", asked(None), Some(lost));
    let shown = unit.shown(&[]);
    assert!(
        shown.ends_with("wf recorded: lost: the time limit of 1h ended it\n\n"),
        "{shown}"
    );
}

#[test]
fn reviews_are_shown_with_all_and_each_entry_names_its_step_as_json() {
    let unit = Unit::claimed();
    let output = unit.step(2, "session", asked(None), Some(json!({"said": "silent"})));
    std::fs::write(output, claude_said(TEXT)).unwrap();
    let review = json!({"prompt": "review it", "time_limit": "PT1H", "commit": "c"});
    let fix = json!({"reviewed": "fix", "findings": "It greets nobody."});
    let output = unit.step(4, "review", review, Some(fix));
    std::fs::write(output, claude_said("I read the change.")).unwrap();
    let shown = unit.shown(&["--all", "--json"]);
    let said: Vec<(Value, Value)> = shown
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|entry| entry["entry"] == "said" || entry["entry"] == "recorded")
        .map(|entry| (entry["step"].clone(), entry["text"].clone()))
        .collect();
    assert_eq!(
        said,
        [
            (json!(2), json!(TEXT)),
            (json!(4), json!("I read the change.")),
            (json!(4), json!("It greets nobody.")),
        ]
    );
    assert!(!unit.shown(&[]).contains("I read the change."));
    assert!(unit.shown(&["--step", "4"]).contains("I read the change."));
}

#[test]
fn an_output_is_read_by_a_worker_of_the_provider_that_wrote_it_also_after_the_factory_changed() {
    let unit = Unit::claimed();
    let mut input = asked(Some("gone"));
    input["provider"] = json!("codex");
    let output = unit.step(2, "session", input, None);
    let line = json!({"type": "item.completed", "item": {"id": "0", "type": "agent_message", "text": TEXT}});
    std::fs::write(output, format!("{line}\n")).unwrap();
    for factory in [
        Factory::new("f"),
        Factory::new("f").worker(Script { command: vec![] }),
        Factory::new("f").named_worker("gone", Codex::new("m")),
    ] {
        let shown = unit.shown_by(&factory, &[]).unwrap();
        assert!(shown.contains(TEXT), "{shown}");
    }
}

#[test]
fn a_step_an_owners_session_did_has_no_output_of_wfs_to_read() {
    let unit = Unit::claimed();
    let said = json!({
        "said": "done", "commit": "c", "report": "By hand.",
        "owner": {"provider": "the owner's session", "workspace": "/w"}
    });
    unit.step(2, "session", asked(None), Some(said));
    let store = open_store(unit.dir.path(), at(4)).unwrap();
    store.sql().unwrap().execute("DELETE FROM job", []).unwrap();
    drop(store);
    let shown = unit.shown(&[]);
    assert!(
        shown.contains("(a session someone opened did this step"),
        "{shown}"
    );
    assert!(!shown.contains("Prompt:"), "{shown}");
    assert!(shown.contains("wf recorded: done: By hand."), "{shown}");
}

#[test]
fn hide_checkout_secrets_after_the_attempt_tree_is_gone_with_external_state() {
    const CHILD: &str = "WF_TEST_EXTERNAL_SESSION";
    if std::env::var_os(CHILD).is_none() {
        let checkout = tempfile::tempdir().unwrap();
        let git = lane::Git::limited_to(lane::DEFAULT_GIT_LIMIT);
        git.run(checkout.path(), &["init", "-q", "-b", "main"])
            .unwrap();
        std::fs::write(checkout.path().join(".gitignore"), ".env\n").unwrap();
        std::fs::write(checkout.path().join(".env"), "TOKEN=synthetic-value-9137\n").unwrap();
        let ran = std::process::Command::new(os::executable().unwrap())
            .arg("hide_checkout_secrets_after_the_attempt_tree_is_gone_with_external_state")
            .env(CHILD, "1")
            .current_dir(checkout.path())
            .output()
            .unwrap();
        assert!(
            ran.status.success(),
            "hide the checkout's ignored values: {ran:?}"
        );
        return;
    }
    let unit = Unit {
        root: crate::logging::git_toplevel(),
        ..Unit::claimed()
    };
    let said = json!({"said":"done","commit":"c","report":"finished"});
    let output = unit.step(2, "session", asked(None), Some(said));
    std::fs::write(output, claude_said("read synthetic-value-9137")).unwrap();
    for words in [&[][..], &["--json"][..]] {
        let shown = unit.shown(words);
        assert!(
            shown.contains("read (hidden)") && !shown.contains("synthetic-value-9137"),
            "{shown}"
        );
    }
}

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::{Value, json};
use test_services::command_in_world;

const LIMITS: &str =
    "# the desk machine\nmerge_check_cpu_weight = 300 # measured\n\n[slots]\nheavy = 2 # two fit\n";

struct Machine {
    dir: tempfile::TempDir,
}

impl Machine {
    fn new() -> Machine {
        Machine {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("config/wf/machine.toml")
    }

    fn holding(text: &str) -> Machine {
        let machine = Machine::new();
        std::fs::create_dir_all(machine.file().parent().unwrap()).unwrap();
        std::fs::write(machine.file(), text).unwrap();
        machine
    }

    fn text(&self) -> String {
        std::fs::read_to_string(self.file()).unwrap()
    }

    fn wf(&self, factory: &str, args: &[&str]) -> Output {
        let state_dir: &Path = &self.dir.path().join(factory);
        command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), self.dir.path())
            .args(args)
            .env("WF_STATE_DIR", state_dir)
            .env("XDG_CONFIG_HOME", self.dir.path().join("config"))
            .output()
            .unwrap()
    }

    fn said(&self, factory: &str, args: &[&str]) -> String {
        let output = self.wf(factory, args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn refused(&self, args: &[&str]) -> String {
        let output = self.wf("a", args);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stderr).unwrap()
    }

    fn limits(&self) -> Value {
        let shown = self.said("b", &["--json", "machine", "show"]);
        serde_json::from_str::<Value>(&shown).unwrap()["limits"].take()
    }
}

#[test]
fn with_no_file_show_says_there_are_no_limits_and_set_makes_the_file() {
    let machine = Machine::new();
    let shown = machine.said("a", &["machine", "show"]);
    assert!(shown.starts_with("there are no limits"), "{shown}");
    assert!(!machine.file().exists());
    machine.said("a", &["machine", "set", "slots.heavy", "2"]);
    assert_eq!(machine.text(), "[slots]\nheavy = 2\n");
}

#[test]
fn a_change_keeps_comments_and_other_lines_and_another_factory_shows_who_made_it_and_why() {
    let machine = Machine::holding(LIMITS);
    let set = ["machine", "set", "slots.heavy", "1"];
    let who = ["--by", "overseer-2", "--note", "builds swap"];
    let said = machine.said("a", &[&set[..], &who].concat());
    assert!(said.contains("slots.heavy in "), "{said}");
    assert_eq!(machine.text(), LIMITS.replace("heavy = 2", "heavy = 1"));

    let limits = machine.limits();
    assert_eq!(limits.as_array().unwrap().len(), 1, "{limits}");
    let heavy = &limits[0];
    assert_eq!((&heavy["value"], &heavy["in_use"]), (&json!(1), &json!(0)));
    let last = &heavy["last_change"];
    assert_eq!(
        [&last["by"], &last["why"], &last["from"], &last["to"]],
        [
            &json!("overseer-2"),
            &json!("builds swap"),
            &json!(2),
            &json!(1)
        ]
    );
    let shown = machine.said("b", &["machine", "show"]);
    assert!(
        shown.contains("by overseer-2, 2 to 1: builds swap"),
        "{shown}"
    );

    std::fs::write(machine.file(), LIMITS).unwrap();
    assert_eq!(machine.limits()[0]["differs_from_last_change"], true);
    machine.said("a", &["machine", "unset", "slots.heavy"]);
    assert_eq!(machine.limits()[0]["value"], Value::Null);
}

#[test]
fn what_the_reader_would_refuse_leaves_the_file_untouched() {
    let machine = Machine::holding(LIMITS);
    for (args, names) in [
        (&["set", "slots.Heavy", "1"][..], "is not a slot name"),
        (&["set", "heavy", "1"], "slots.heavy"),
        (&["set", "slots.heavy", "4294967296"], "a whole number"),
        (&["set", "memory_reserve", "lots"], "is not a size"),
        (&["set", "memory_reserve", "0G"], "is not a positive size"),
        (&["unset", "memory_reserve"], "nothing to unset"),
        (&["set", "slots.heavy", "1", "--by", "overseer-2"], "--note"),
    ] {
        let refused = machine.refused(&[&["machine"], args].concat());
        assert!(refused.contains(names), "{args:?}: {refused}");
        assert_eq!(machine.text(), LIMITS);
    }
}

#[test]
fn a_limit_set_for_a_while_says_until_when_and_what_follows_until_a_plain_set_replaces_both() {
    let machine = Machine::holding(LIMITS);
    let set = ["machine", "set", "slots.heavy", "1"];
    let said = machine.said(
        "a",
        &[&set[..], &["--for", "2h", "--note", "a game"]].concat(),
    );
    assert!(
        said.contains(": 2 to 1 (until ") && said.contains(", 2h left, then 2)"),
        "{said}"
    );
    assert_eq!(machine.text(), LIMITS);

    let shown = machine.said("b", &["machine", "show"]);
    assert!(
        shown.contains(" left, then 2) ") && shown.contains("by the operator, for a while: a game"),
        "{shown}"
    );
    let heavy = machine.limits()[0].take();
    assert_eq!([&heavy["value"], &heavy["lasting"]], [&json!(1), &json!(2)]);
    assert_eq!(heavy["differs_from_last_change"], false);
    machine.said("b", &["tracker", "add", "say hello"]);
    let room = machine.said("b", &["job", "room"]);
    assert!(
        room.contains("heavy  1 (until ") && room.contains(" left, then 2) "),
        "{room}"
    );
    let decided = machine.said("a", &["log", "--name", "owner.acted"]);
    assert!(
        decided.contains("1 (until ") && decided.contains(", then 2)"),
        "{decided}"
    );

    let back = ["machine", "set", "slots.heavy", "2"];
    let who = ["--by", "overseer-2", "--note", "builds wait"];
    let said = machine.said("b", &[&back[..], &who].concat());
    assert!(said.contains(", then 2) to 2"), "{said}");
    assert_eq!(machine.text(), LIMITS);
    let heavy = machine.limits()[0].take();
    assert_eq!(
        (&heavy["value"], heavy.get("for_a_while")),
        (&json!(2), None)
    );
    let last = &heavy["last_change"];
    assert_eq!(
        [&last["by"], &last["why"], &last["ended_for_a_while"]],
        [&json!("overseer-2"), &json!("builds wait"), &json!(1)]
    );
    assert_eq!(heavy["differs_from_last_change"], false);
    let shown = machine.said("a", &["machine", "show"]);
    assert!(
        shown.contains("by overseer-2, 1 for a while back to 2: builds wait"),
        "{shown}"
    );

    for args in [
        &["set", "slots.heavy", "1", "--for", "2h"][..],
        &["set", "slots.heavy", "3"],
    ] {
        machine.said("a", &[&["machine"], args].concat());
    }
    let shown = machine.said("b", &["machine", "show"]);
    assert!(
        shown.contains("by the operator, 2 to 3, also ending 1 for a while"),
        "{shown}"
    );

    let unset_in_the_file = ["machine", "set", "slots.gpu", "1", "--for", "2h"];
    machine.said("a", &unset_in_the_file);
    machine.said("b", &["machine", "unset", "slots.gpu"]);
    let shown = machine.said("a", &["machine", "show"]);
    assert!(
        shown.contains("by the operator, 1 for a while back to not set"),
        "{shown}"
    );
}

#[test]
fn a_limit_holds_until_a_time_of_day_to_come_and_never_until_one_that_passed() {
    let machine = Machine::holding(LIMITS);
    let set = ["--json", "machine", "set", "slots.heavy", "1", "--until"];
    let said = machine.said("a", &[&set[..], &["18:00"]].concat());
    let said: Value = serde_json::from_str(&said).unwrap();
    assert_eq!((&said["to"], &said["then"]), (&json!(1), &json!(2)));
    assert!(said["until"].is_string(), "{said}");
    for (until, names) in [
        ("2020-01-01T00:00:00Z", "is not later than"),
        ("none", "leave --until out for a lasting limit"),
    ] {
        let refused = machine.refused(&[&set[1..], &[until]].concat());
        assert!(refused.contains(names), "{until}: {refused}");
    }
}

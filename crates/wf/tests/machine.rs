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
        command_in_world(env!("CARGO_BIN_EXE_wf"), self.dir.path())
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

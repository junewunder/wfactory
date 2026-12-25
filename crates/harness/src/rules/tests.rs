#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::path::Path;

use super::*;
use crate::arm;

const GIVEN: &str = include_str!("../../tests/support/ground_rules.txt");
const GATE: &str = "xtask/src/";
const WF: [&str; 2] = ["crates/wf/src/", "crates/lane/src/"];
const TESTS_BEGIN: &str = "#[cfg(test)]\nmod tests";

impl Rules {
    pub fn of(rules: &'static [Rule]) -> Rules {
        Rules(rules.iter().collect())
    }
}

fn problem(root: &Path, rule: &Rule) -> Option<String> {
    let id = rule.id;
    if !rule.is_stated() {
        return Some(format!("{id:?} has a blank part: fill it in"));
    }
    let (file, quoted) = match rule.held_by {
        HeldBy::Check { file, message } | HeldBy::PartlyByCheck { file, message, .. } => {
            if !file.starts_with(GATE) && ![SHELL_HOOK, MERGE_GUARD].contains(&file) {
                return Some(format!(
                    "{id} names {file}, which is no check: name a file of the gate under {GATE}, {SHELL_HOOK} or {MERGE_GUARD}"
                ));
            }
            (file, message)
        }
        HeldBy::WfWords { file, phrase } => {
            if !WF.iter().any(|dir| file.starts_with(dir)) {
                return Some(format!(
                    "{id} names {file}, which does not hold wf's words: name a file under {}",
                    WF.join(" or ")
                ));
            }
            (file, phrase)
        }
        HeldBy::Nothing { .. } => return None,
    };
    let source = match std::fs::read_to_string(root.join(file)) {
        Ok(source) => source,
        Err(error) => return Some(format!("{id} names {file}, which cannot be read: {error}")),
    };
    let shipped = source
        .split_once(TESTS_BEGIN)
        .map_or(source.as_str(), |(shipped, _)| shipped);
    (!shipped.contains(quoted)).then(|| {
        format!(
            "{id} is held by words {file} no longer says outside its tests: {quoted:?}. Quote what it says now, or say in LIST what else holds the rule"
        )
    })
}

fn rule(held_by: HeldBy) -> Rule {
    Rule {
        id: "greet",
        sentence: "Greet the reader.",
        held_by,
    }
}

#[test]
fn every_rule_is_held_by_words_its_file_still_says_or_by_a_reason() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let problems: Vec<String> = LIST
        .iter()
        .filter_map(|rule| problem(&root, rule))
        .collect();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    let ids: BTreeSet<&str> = LIST.iter().map(|rule| rule.id).collect();
    assert_eq!(ids.len(), LIST.len(), "Give each rule an id of its own");
}

#[test]
fn the_list_is_the_text_every_session_is_given() {
    assert_eq!(joined(LIST), GIVEN);
}

#[test]
fn the_current_arm_is_given_the_list() {
    let current = arm::named(None).unwrap();
    assert_eq!(current.name, arm::CURRENT);
    assert_eq!(
        current.rules.text(),
        joined(LIST),
        "Build the arm's rules from LIST: a list beside another text says nothing about what sessions are given"
    );
}

#[test]
fn a_rule_held_by_words_nobody_says_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let gate = "xtask/src/greeting.rs";
    let words = "crates/lane/src/greeting.rs";
    for file in [gate, words, "docs/greeting.rs"] {
        let path = root.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            path,
            "bail!(\"no greeting: add one\")\n\n#[cfg(test)]\nmod tests {\n    \"only tested\"\n}\n",
        )
        .unwrap();
    }
    let check = |file, message| problem(root.path(), &rule(HeldBy::Check { file, message }));
    let partly = |message| {
        let not_the_rest = "Nobody hears a nod.";
        let file = gate;
        problem(
            root.path(),
            &rule(HeldBy::PartlyByCheck {
                file,
                message,
                not_the_rest,
            }),
        )
    };
    let wf_words = |file, phrase| problem(root.path(), &rule(HeldBy::WfWords { file, phrase }));
    assert_eq!(check(gate, "no greeting: add one"), None);
    assert_eq!(wf_words(words, "add one"), None);
    assert_eq!(partly("no greeting: add one"), None);
    for (refused, why) in [
        (partly("never printed"), "no longer says"),
        (check(gate, "never printed"), "no longer says"),
        (check(gate, "only tested"), "no longer says"),
        (check("xtask/src/gone.rs", "add one"), "cannot be read"),
        (check("docs/greeting.rs", "add one"), "is no check"),
        (check(gate, " "), "blank part"),
        (wf_words(words, "never said"), "no longer says"),
        (wf_words(gate, "add one"), "does not hold wf's words"),
        (wf_words(words, ""), "blank part"),
    ] {
        let said = refused.unwrap_or_default();
        assert!(said.contains(why), "expected {why:?}, got {said:?}");
    }
}

#[test]
fn a_rule_with_no_reason_is_not_stated() {
    let nothing = |why| rule(HeldBy::Nothing { why });
    assert!(all_stated(&[nothing("Nobody can hear a greeting.")]));
    for why in ["", " \n"] {
        assert!(!all_stated(&[
            nothing("Nobody can hear a greeting."),
            nothing(why)
        ]));
    }
}

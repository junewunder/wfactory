use std::path::Path;

use super::{GuardsHere, HooksWrittenBy, LIST_STAYS_UNDER_BYTES, Rule};
use crate::hook::App;

fn with_rules(rules: impl IntoIterator<Item = (String, String)>) -> GuardsHere {
    GuardsHere {
        factory: String::from("folds"),
        hooks: HooksWrittenBy::NotSaid,
        declares_any: true,
        serves_since: jiff::Timestamp::UNIX_EPOCH,
        refusing: rules
            .into_iter()
            .map(|(guard, stops)| Rule { guard, stops })
            .collect(),
    }
}

#[test]
fn the_list_of_rules_stays_under_its_limit_and_counts_every_rule_it_leaves_out() {
    for count in [1, 9, 10, 11, 12, 40, 1000] {
        for words in [1, 7, 60, 2000] {
            let here =
                with_rules((0..count).map(|nth| (format!("guard-{nth}"), "é".repeat(words))));
            let list = here.list();
            assert!(list.len() < LIST_STAYS_UNDER_BYTES, "{}", list.len());
            let shown = list.matches("- guard-").count();
            let left_out = count - shown;
            assert_eq!(
                list.contains(&format!("- {left_out} more left out here")),
                left_out > 0,
                "{shown} of {count} shown: {list}"
            );
        }
    }
}

#[test]
fn a_rule_too_long_for_the_list_does_not_keep_out_the_ones_after_it() {
    let rule = |guard: &str, stops: String| (guard.to_owned(), stops);
    let here = with_rules([
        rule("long", "x".repeat(2000)),
        rule("short", String::from("It folds.")),
    ]);
    let list = here.list();
    assert!(
        list.starts_with("- short: It folds.\n- 1 more left out"),
        "{list}"
    );
}

#[test]
fn a_codex_session_is_told_that_a_person_must_trust_the_hooks_and_how() {
    let here = with_rules([]);
    let told = here.notice(Some(App::Codex), Path::new("/repo"));
    assert!(
        told.contains("reviewed") && told.contains("`/hooks`"),
        "{told}"
    );
    let told = here.notice(None, Path::new("/repo"));
    assert!(told.contains("`folds mcp --install`"), "{told}");
}

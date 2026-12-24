use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

const SHOWN_IN_FULL: usize = 3;
const BLOCKERS_SHOWN: usize = 5;

pub(super) struct HeldIssue<'a> {
    pub(super) line: String,
    pub(super) on: &'a [String],
}

pub(super) fn in_short(held: &[HeldIssue<'_>], rest_are: &str, all_in_json: &str) -> String {
    let mut text: String = held
        .iter()
        .take(SHOWN_IN_FULL)
        .map(|issue| format!("  {}\n", issue.line))
        .collect();
    if held.len() > SHOWN_IN_FULL {
        text.push_str(&format!(
            "  {rest_are}: {} more, each in {all_in_json} of `status --json`. Of all {}, {}\n",
            held.len() - SHOWN_IN_FULL,
            held.len(),
            by_blocker(held)
        ));
    }
    text
}

fn by_blocker(held: &[HeldIssue<'_>]) -> String {
    let mut waiting: BTreeMap<&str, usize> = BTreeMap::new();
    for issue in held {
        for blocker in issue.on.iter().collect::<BTreeSet<_>>() {
            *waiting.entry(blocker).or_default() += 1;
        }
    }
    let mut most_first: Vec<(&str, usize)> = waiting.into_iter().collect();
    most_first.sort_by_key(|(_, issues)| Reverse(*issues));
    let mut said: Vec<String> = most_first
        .iter()
        .take(BLOCKERS_SHOWN)
        .map(|(blocker, issues)| match issues {
            1 => format!("1 waits on {blocker}"),
            issues => format!("{issues} wait on {blocker}"),
        })
        .collect();
    let others = most_first.len().saturating_sub(BLOCKERS_SHOWN);
    if others > 0 {
        said.push(format!("other blockers: {others}"));
    }
    said.join("; ")
}

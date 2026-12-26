pub mod issue;
pub mod rules;
pub mod show;
pub mod start;
pub mod wait;

use serde_json::{Value, json};

use crate::verb::Entry;

pub const VERBS: &[Entry] = &[
    Entry::of::<show::Show>(),
    Entry::of::<rules::OfRepository>(),
    Entry::of::<issue::BehindIssue>(),
    Entry::of::<start::Start>(),
    Entry::of::<wait::UntilItNeedsYou>(),
];

pub fn issue_property() -> Value {
    json!({
        "type": ["integer", "string"],
        "description": "The issue's number. The verb issue also takes a link to it",
    })
}

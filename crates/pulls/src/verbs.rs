pub mod answer;
pub mod issue;
pub mod left;
pub mod open;
pub mod remarks;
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
    Entry::of::<open::Open>(),
    Entry::of::<remarks::List>(),
    Entry::of::<answer::Settle>(),
    Entry::of::<left::Halfway>(),
    Entry::of::<wait::UntilItNeedsYou>(),
];

pub fn issue_property() -> Value {
    json!({
        "type": ["integer", "string"],
        "description": "The issue's number. The verb issue also takes a link to it",
    })
}

pub fn title_property() -> Value {
    json!({
        "type": "string",
        "minLength": 1,
        "description": format!("{}. For start: {}", open::TITLE, start::TITLE),
    })
}

pub mod answer;
pub mod base;
pub mod behind;
pub mod change;
pub mod done;
pub mod failed;
pub mod issue;
pub mod later;
pub mod left;
pub mod merge;
pub mod open;
pub mod remarks;
pub mod resume;
pub mod rules;
pub mod show;
pub mod start;
pub mod wait;

use serde_json::{Value, json};

use crate::branch::NUMBER;
use crate::verb::Entry;

pub const VERBS: &[Entry] = &[
    Entry::of::<show::Show>(),
    Entry::of::<rules::OfRepository>(),
    Entry::of::<issue::BehindIssue>(),
    Entry::of::<start::Start>(),
    Entry::of::<resume::Resume>(),
    Entry::of::<change::OfBranch>(),
    Entry::of::<behind::BehindBase>(),
    Entry::of::<open::Open>(),
    Entry::of::<later::Later>(),
    Entry::of::<base::Base>(),
    Entry::of::<remarks::List>(),
    Entry::of::<answer::Settle>(),
    Entry::of::<failed::Failed>(),
    Entry::of::<left::Halfway>(),
    Entry::of::<wait::UntilItNeedsYou>(),
    Entry::of::<merge::Merge>(),
    Entry::of::<done::Finish>(),
];

pub fn number_property() -> Value {
    json!({
        "type": "integer",
        "minimum": 1,
        "description": format!("{NUMBER}. For done: {}", done::NUMBER),
    })
}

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
        "description": format!("{}. For start: {}. {}", open::TITLE, start::TITLE, later::TITLE),
    })
}

pub fn branch_property() -> Value {
    json!({
        "type": "string",
        "minLength": 1,
        "description": format!("For base: {}. For resume: {}", base::BRANCH, resume::BRANCH),
    })
}

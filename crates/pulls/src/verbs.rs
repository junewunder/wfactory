pub mod issue;
pub mod rules;
pub mod show;
pub mod wait;

use crate::verb::Entry;

pub const VERBS: &[Entry] = &[
    Entry::of::<show::Show>(),
    Entry::of::<rules::OfRepository>(),
    Entry::of::<issue::BehindIssue>(),
    Entry::of::<wait::UntilItNeedsYou>(),
];

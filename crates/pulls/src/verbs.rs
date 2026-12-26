pub mod answer;
pub mod remarks;
pub mod rules;
pub mod show;

use crate::verb::Entry;

pub const VERBS: &[Entry] = &[
    Entry::of::<show::Show>(),
    Entry::of::<rules::OfRepository>(),
    Entry::of::<remarks::List>(),
    Entry::of::<answer::Settle>(),
];

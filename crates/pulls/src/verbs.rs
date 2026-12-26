pub mod base;
pub mod rules;
pub mod show;

use crate::verb::Entry;

pub const VERBS: &[Entry] = &[
    Entry::of::<show::Show>(),
    Entry::of::<rules::OfRepository>(),
    Entry::of::<base::Base>(),
];

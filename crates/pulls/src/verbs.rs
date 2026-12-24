pub mod show;

use crate::verb::Entry;

pub const VERBS: &[Entry] = &[Entry::of::<show::Show>()];

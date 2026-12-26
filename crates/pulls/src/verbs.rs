pub mod change;
pub mod rules;
pub mod show;

use crate::change::OwnChecks;
use crate::verb::Entry;

pub const fn verbs<C: OwnChecks>() -> [Entry; 3] {
    [
        Entry::of::<show::Show, C>(),
        Entry::of::<rules::OfRepository, C>(),
        Entry::of::<change::OfBranch, C>(),
    ]
}

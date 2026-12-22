#![deny(clippy::print_stdout, clippy::print_stderr)]

mod grouped;
mod listing;
mod owner_view;
mod work;

pub use crate::grouped::{Goal, GoalIssue, Goals};
pub use crate::listing::{LISTING_FILE, Listed, Listing, Parent};
pub use crate::owner_view::{Correction, Remark, Seen, ViewError, correct, record_changes, see};
pub use crate::work::{PullRequest, UnitWork, Work};

#![deny(clippy::print_stdout, clippy::print_stderr)]

mod collect;
mod command;
mod held;
mod kept;
mod label;
mod pile;
mod rule;
mod transcript;

pub use crate::collect::{Collected, collect};
pub use crate::command::register;
pub use crate::held::HeldUnit;
pub use crate::kept::{FOLDER, FOLLOW_UPS, LABELS_FILE, RECORDS_FILE};
pub use crate::transcript::{Call, FollowUp, MAX_CALLS};

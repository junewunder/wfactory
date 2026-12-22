#![deny(clippy::print_stdout, clippy::print_stderr)]

mod goal;
mod id;
mod record;
mod records;

pub use crate::goal::{BadGoal, Goal};
pub use crate::id::{BadId, Id};
pub use crate::record::{Arms, Outcome, Parent, Record, Relation};
pub use crate::records::{DIRECTORY, Error, New, Records};
pub use machines::experiment::{Event, State};

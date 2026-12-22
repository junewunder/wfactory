#![deny(clippy::print_stdout, clippy::print_stderr)]

mod goal;
mod id;
mod problem;
mod record;
mod records;
mod rules;

pub use crate::goal::{BadGoal, Goal};
pub use crate::id::{BadId, Id};
pub use crate::problem::{Problem, Problems};
pub use crate::record::{Arms, Outcome, Parent, Record, Relation};
pub use crate::records::{DIRECTORY, Error, New, Records};
pub use machines::experiment::{Event, State};

#![deny(clippy::print_stdout, clippy::print_stderr)]

mod content;
mod each;
mod harness;
mod results;
mod talk;
pub mod wire;

pub use crate::content::{Unread, content_of};
pub use crate::each::{AFew, Each, FIRST_BATCH, Failed, Problem, Shelf, Turn, each};
pub use crate::harness::Harness;
pub use crate::results::{Error, Results};

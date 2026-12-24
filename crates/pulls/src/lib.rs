#![deny(clippy::print_stdout, clippy::print_stderr)]

mod branch;
mod judged;
mod reading;
mod verb;
mod verbs;

pub use crate::judged::{LeftOut, Line, Shown, Turn, Way};
pub use crate::reading::MOST_PAGES;
pub use crate::verb::{NAME, register, tool};
pub use crate::verbs::show::shown;

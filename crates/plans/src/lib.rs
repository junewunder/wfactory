#![deny(clippy::print_stdout, clippy::print_stderr)]

mod check_history;
mod command;
mod file;
mod on_github;
mod plan;
mod shown;
mod tip;

pub use crate::command::{NAME, register};
pub use crate::file::FOLDER;
pub use crate::plan::{DoneWhen, Judged, Mistake, Plan, Said, Step};
pub use crate::shown::{Shown, ShownStep, Stands};

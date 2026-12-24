#![deny(clippy::print_stdout, clippy::print_stderr)]

mod check;
mod event;
mod facts;
pub mod line;
mod logged;
mod read;
mod reading;
mod sessions;
mod view;
mod views;

pub use crate::check::{Checks, NamedChecks};
pub use crate::event::{Event, What};
pub use crate::facts::{Ended, Facts, Source, StartedBy};
pub use crate::line::{Sender, Usage};
pub use crate::read::{LINE_LIMIT_BYTES, read};
pub use crate::reading::{Reading, facts_of};
pub use crate::sessions::Sessions;
pub use crate::view::{View, register, register_with};

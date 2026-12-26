#![deny(clippy::print_stdout, clippy::print_stderr)]

mod body;
mod branch;
mod headings;
mod judged;
mod machine_paths;
mod opened;
mod reading;
mod rules;
mod text;
mod verb;
mod verbs;

pub use crate::body::{CHECKED_ENDS, CHECKED_STARTS};
pub use crate::judged::{LeftOut, Line, Shown, Turn, Way};
pub use crate::opened::{Draft, Opened, Section};
pub use crate::reading::MOST_PAGES;
pub use crate::rules::files::{Contributing, Template};
pub use crate::rules::release_notes::{AlsoTouched, ReleaseNotes};
pub use crate::rules::titles::{TitleForm, Titles, WithForm};
pub use crate::rules::{Known, MergeMethod, Requires, Rules, RulesLine, Share, SignOff};
pub use crate::verb::{NAME, register, tool};
pub use crate::verbs::open::opened;
pub use crate::verbs::rules::rules;
pub use crate::verbs::show::shown;

#![deny(clippy::print_stdout, clippy::print_stderr)]

mod branch;
mod change;
mod judged;
mod reading;
mod rules;
mod text;
mod verb;
mod verbs;

pub use crate::change::{
    AddedCommit, Branch, Change, ChangeCheck, ChangedFile, Check, Finding, HowChanged, Named,
    NoneOfItsOwn, OwnChecks,
};
pub use crate::judged::{LeftOut, Line, Shown, Turn, Way};
pub use crate::reading::MOST_PAGES;
pub use crate::rules::files::{Contributing, Template};
pub use crate::rules::release_notes::{AlsoTouched, ReleaseNotes};
pub use crate::rules::titles::{TitleForm, Titles, WithForm};
pub use crate::rules::{Known, MergeMethod, Requires, Rules, RulesLine, Share, SignOff};
pub use crate::verb::{NAME, register, register_with, tool, tool_with};
pub use crate::verbs::change::change;
pub use crate::verbs::rules::rules;
pub use crate::verbs::show::shown;

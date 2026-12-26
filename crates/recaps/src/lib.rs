#![deny(clippy::print_stdout, clippy::print_stderr)]

mod after_compaction;
mod answers;
mod command;
mod evidence;
mod hook;
mod kept;
mod left;
mod listed;
mod make;
mod mentions;
mod pointed;
mod recap;
mod work;

pub use crate::after_compaction::{
    AFTER_COMPACTION, FEWEST_WORDS, MOST_WORDS, register_after_compaction,
    register_after_compaction_within,
};
pub use crate::command::register;
pub use crate::evidence::{CheckRun, Evidence, Verdict};
pub use crate::hook::{HANDLER, NAME, register_hook};
pub use crate::kept::{RECAPS, kept_of};
pub use crate::make::{Asked, checks_to_know, recap_of};
pub use crate::pointed::{LONGEST_TOLD, POINTED_AT, register_pointed_at};
pub use crate::recap::{Cut, MOST_LINES, Made, Recap};

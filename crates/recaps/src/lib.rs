#![deny(clippy::print_stdout, clippy::print_stderr)]

mod answers;
mod command;
mod evidence;
mod hand_over;
mod hook;
mod kept;
mod left;
mod listed;
mod make;
mod mentions;
mod pointed;
mod recap;
mod work;

pub use crate::command::register;
pub use crate::evidence::{CheckRun, Evidence, Verdict};
pub use crate::hand_over::{MOST_WORDS, MOST_WORDS_OF_A_NOTE};
pub use crate::hook::{HANDLER, NAME, register_hook};
pub use crate::kept::{RECAPS, kept_of};
pub use crate::left::{EveryKind, Kind, LEAVING, ToldOf, tells_a_session_what_it_leaves};
pub use crate::make::{Asked, checks_to_know, recap_of};
pub use crate::pointed::{LONGEST_TOLD, POINTED_AT, register_pointed_at};
pub use crate::recap::{Cut, MOST_LINES, Made, Recap};

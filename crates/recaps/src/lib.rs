#![deny(clippy::print_stdout, clippy::print_stderr)]

mod after_compaction;
mod answers;
mod checked;
mod command;
mod evidence;
mod exchanges;
mod hand_over;
mod hook;
mod kept;
mod left;
mod listed;
mod make;
mod of_commit;
mod past_answers;
mod pointed;
mod recap;
mod subagents;
mod told_whole;
mod why;
mod word;
mod work;

pub use crate::after_compaction::{
    AFTER_COMPACTION, FEWEST_WORDS, MOST_WORDS, register_after_compaction,
    register_after_compaction_within,
};
pub use crate::checked::{CHECKS, LeftWork, left_by};
pub use crate::command::register;
pub use crate::evidence::{CheckRun, Evidence, Verdict};
pub use crate::exchanges::{
    Exchanges, OfferedOption, Part, Question, RefusedCall, Reply, Unanswered, WithThePerson,
};
pub use crate::hand_over::{MOST_WORDS_OF_A_HAND_OVER, MOST_WORDS_OF_A_NOTE};
pub use crate::hook::{HANDLER, NAME, register_hook};
pub use crate::kept::{RECAPS, kept_of};
pub use crate::left::{EveryKind, Kind, LEAVING, ToldOf, tells_a_session_what_it_leaves};
pub use crate::make::{Asked, checks_to_know, recap_of};
pub use crate::pointed::{LONGEST_TOLD, POINTED_AT, register_pointed_at};
pub use crate::recap::{Cut, MOST_LINES, Made, Recap, Report, Stands, Subagent};
pub use crate::word::{KEPT_FOR, WORD_LEFT, WORDS};

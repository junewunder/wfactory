#![deny(clippy::print_stdout, clippy::print_stderr)]

mod by_session;
mod changes;
mod check;
mod checkouts;
pub mod codex;
mod compactions;
mod event;
mod export;
mod facts;
mod for_the_person;
mod formats;
mod guards;
pub mod harness;
mod kept;
mod kept_facts;
pub mod line;
mod logged;
mod mentions;
pub mod past;
mod picked_up;
mod read;
mod reading;
mod rework;
mod search;
mod sessions;
mod start;
mod time;
mod tip;
mod view;
mod views;
mod week;
mod worked;

pub use crate::changes::{Changes, Landed, LedToNothing, Link, LinkedBy, changes};
pub use crate::check::{Checks, InShell, NamedChecks, Outcome};
pub use crate::checkouts::{Checkouts, without_dots};
pub use crate::event::{Event, RepliesMade, What};
pub use crate::export::{About, Counts, Figures, Here, Seen, SharedFigure};
pub use crate::facts::{DerivedAs, Ended, Facts, Source, StartedBy};
pub use crate::formats::{Fact, Format, NAME_LIMIT_CHARS};
pub use crate::harness::{Harness, INSTRUCTION_FILES, Kind, Part};
pub use crate::kept::{
    COPIED_CALLS, COPIED_EVENTS, Goes, Held, JOB_OUTPUT, Keeping, LANE_OUTPUT, LOGGED_WORDS,
    PRINTED, PROMPTS, Place, REFUSALS, REFUSED_CALLS, SharedRow, Threads, WORDS_IN_EVENTS,
    WORDS_IN_SPANS, unit_a_lanes_session_ran_for, units_sessions_took,
};
pub use crate::kept_facts::SESSION_FACTS;
pub use crate::line::{
    ASKED_FOR_ANOTHER_ROUND, CLOSED_BY_A_CHAT_MESSAGE, FROM_THE_APP, PersonsAnswers,
    RefusedByAPerson, Sender, ToldOf, Usage, WANTS_TO_CLARIFY, skill_called_for_in,
    was_stopped_while_it_ran,
};
pub use crate::logged::{GUIDES, GUIDES_AFTER_SHELL, GUIDES_NOTES_IN_A_LANE};
pub use crate::mentions::{Mention, in_a_launched_chat, mentions_in};
pub use crate::read::{
    LINE_LIMIT_BYTES, Told, read, read_side_by_side, read_with_the_apps_totals,
    read_with_what_it_was_told_of,
};
pub use crate::reading::{Reading, facts_of};
pub use crate::search::{SEARCH_INDEX, find_tool};
pub use crate::sessions::{
    FoundSession, Listed, NotRead, OpenedTranscripts, OwnTime, Sessions, TranscriptsRead,
};
pub use crate::view::{View, register, register_with};
pub use crate::views::{
    and_more, folders, grouped, limit, limit_arg, since, since_arg, transcripts_arg,
};
pub use crate::week::{
    Counted, Figure, Group, MOST_LINES_OF_A_SECTION, Section, SectionTold, Standing, Weeks,
    week_page,
};
pub use crate::worked::Worked;

#![deny(clippy::print_stdout, clippy::print_stderr)]

mod answer;
mod ask;
mod seen;
pub mod voice;

pub use crate::answer::{
    Answer, Comment, LinkedIssue, LinkedIssues, NOT_COMPLETE, Part, Said, parse,
};
pub use crate::ask::{
    ASSOCIATION_QUERY, PARENT_FIELDS, RAW_FIELDS, seen, seen_even_without_its_links,
};
pub use crate::seen::{ParentAnswer, Reason, Seen};

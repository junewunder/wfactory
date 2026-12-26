use super::{Counted, Section, SectionTold, Weeks};
use crate::facts::Facts;

pub const SECTION: Section = Section {
    name: "edits",
    tell,
};
pub const EDITED: &str = "sessions with an edit";

pub fn edited(sessions: &[Facts]) -> Counted {
    Counted::known(sessions, |facts| facts.edits, |edits| *edits > 0)
}

fn tell(weeks: &Weeks<'_>) -> anyhow::Result<SectionTold> {
    SectionTold::changes_in(&[weeks.opened.figure(EDITED, edited)])
}

pub fn in_words(sessions: &[Facts]) -> String {
    format!("{} edited a file", edited(sessions))
}

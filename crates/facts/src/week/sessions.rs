use super::{Counted, Section, SectionTold, Weeks};
use crate::facts::{Facts, StartedBy};

pub const SECTION: Section = Section {
    name: "sessions",
    tell,
};

pub fn started_by(sessions: &[Facts], whom: StartedBy) -> Counted {
    Counted::known(
        sessions,
        |facts| facts.started_by,
        |started_by| *started_by == whom,
    )
}

fn tell(weeks: &Weeks<'_>) -> anyhow::Result<SectionTold> {
    let opened = &weeks.opened;
    SectionTold::changes_in(&[
        opened.figure("sessions", |week| Counted::all(week.len())),
        opened.figure("sessions a program started", |week| {
            started_by(week, StartedBy::Program)
        }),
    ])
}

pub fn in_words(sessions: &[Facts]) -> String {
    let by = |whom| started_by(sessions, whom).count;
    let (person, program) = (by(StartedBy::Person), by(StartedBy::Program));
    let mut words = format!(
        "{}: {person} by a person, {program} by a program",
        match sessions.len() {
            1 => String::from("1 session"),
            count => format!("{count} sessions"),
        }
    );
    let unknown = sessions.len().saturating_sub(person + program);
    if unknown > 0 {
        words.push_str(&format!(", {unknown} by an unknown starter"));
    }
    words
}

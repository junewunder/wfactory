use super::{Counted, Figure, Group, Section, SectionTold, Weeks};
use crate::facts::{Ended, Facts};

pub const SECTION: Section = Section {
    name: "endings",
    tell,
};
const SEE_WHICH: &str = "see which sessions ended this way, under ENDED in facts list --since 7d";

fn ended(sessions: &[Facts], how: Ended) -> Counted {
    Counted::known(
        sessions,
        |facts| facts.ended.filter(|ended| *ended != Ended::StillOpen),
        |ended| *ended == how,
    )
}

pub fn figures(group: &Group) -> [Figure; 2] {
    [
        group
            .figure("sessions that ended interrupted", |week| {
                ended(week, Ended::Interrupted)
            })
            .to_do_if_up(SEE_WHICH),
        group
            .figure("sessions that ended on a provider error", |week| {
                ended(week, Ended::OnAProviderError)
            })
            .to_do_if_up(SEE_WHICH),
    ]
}

fn tell(weeks: &Weeks<'_>) -> anyhow::Result<SectionTold> {
    SectionTold::changes_in(&figures(&weeks.opened))
}

pub fn in_words(sessions: &[Facts]) -> String {
    let interrupted = ended(sessions, Ended::Interrupted);
    if interrupted.of == Some(0) {
        return String::from("no ending is known");
    }
    format!(
        "{interrupted} sessions ended interrupted, {} on a provider error",
        ended(sessions, Ended::OnAProviderError)
    )
}

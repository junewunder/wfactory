use std::collections::BTreeSet;

use super::{Counted, Section, SectionTold, Standing, Weeks, checks, edited, ended};
use crate::facts::{Facts, StartedBy};

pub const SECTION: Section = Section {
    name: "lanes",
    tell,
};

fn units(sessions: &[Facts]) -> usize {
    let units: BTreeSet<i64> = sessions
        .iter()
        .filter_map(|facts| match facts.started_by {
            Some(StartedBy::Lane { unit, .. }) => Some(unit),
            _ => None,
        })
        .collect();
    units.len()
}

fn tell(weeks: &Weeks<'_>) -> anyhow::Result<SectionTold> {
    let lanes = &weeks.of_lanes;
    if lanes.this.is_empty() && lanes.before.is_empty() {
        return Ok(SectionTold::default());
    }
    let mut figures = vec![
        lanes.figure("sessions", |week| Counted::all(week.len())),
        lanes.figure(edited::EDITED, edited::edited),
    ];
    figures.extend(checks::figures(lanes));
    figures.extend(ended::figures(lanes));
    let changed = figures.iter().any(super::Figure::changed);
    let this = &lanes.this;
    let mut words = format!(
        "lanes: {} sessions for {} units; {}; {}; {}",
        this.len(),
        units(this),
        edited::in_words(this),
        checks::in_words(this),
        ended::in_words(this),
    );
    words.push_str(match lanes.standing() {
        Standing::TooFewSessions => "; too few sessions to compare",
        Standing::TooFewEarlierWeeks => "; too few earlier weeks to compare with",
        Standing::Compared if changed => "",
        Standing::Compared => "; nothing unusual",
    });
    SectionTold::with_changes_in(&figures, vec![words])
}

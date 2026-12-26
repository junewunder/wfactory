mod checks;
mod coverage;
mod edited;
mod ended;
mod figure;
mod lanes;
mod page;
mod sessions;

use std::path::Path;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use wf::Hand;

pub use self::figure::{Counted, Figure, Group, Standing};
pub(crate) use self::page::Page;
use crate::facts::{Facts, StartedBy};
use crate::kept::Keeping;
use crate::sessions::{Listed, Sessions};

pub(crate) const WEEK: SignedDuration = SignedDuration::from_hours(7 * 24);
const WEEKS_BEFORE: usize = 4;
pub const MOST_LINES_OF_A_SECTION: usize = 3;

const OWN: &[Section] = &[
    sessions::SECTION,
    edited::SECTION,
    checks::SECTION,
    ended::SECTION,
    lanes::SECTION,
    coverage::SECTION,
];

#[derive(Clone, Copy)]
pub struct Section {
    pub name: &'static str,
    pub tell: fn(&Weeks<'_>) -> anyhow::Result<SectionTold>,
}

#[derive(Debug, Clone, Default)]
pub struct SectionTold {
    pub lines: [Option<String>; MOST_LINES_OF_A_SECTION],
    pub is_a_change: bool,
    pub to_do: Option<String>,
    pub whole: serde_json::Value,
}

pub struct Weeks<'s> {
    pub state_dir: &'s Path,
    pub sessions: &'s Sessions,
    pub now: Timestamp,
    pub opened: Group,
    pub of_lanes: Group,
    pub without_a_time: usize,
    pub derived_another_way: usize,
}

impl SectionTold {
    pub fn changes_in(figures: &[Figure]) -> anyhow::Result<SectionTold> {
        SectionTold::with_changes_in(figures, Vec::new())
    }

    pub fn with_changes_in(
        figures: &[Figure],
        before_them: Vec<String>,
    ) -> anyhow::Result<SectionTold> {
        let changed: Vec<&Figure> = figures.iter().filter(|figure| figure.changed()).collect();
        let lines = before_them
            .into_iter()
            .chain(changed.iter().map(|figure| figure.in_words()));
        Ok(SectionTold {
            lines: at_most_three(lines.collect()),
            is_a_change: !changed.is_empty(),
            to_do: changed.iter().find_map(|figure| figure.to_do()),
            whole: serde_json::to_value(figures)?,
        })
    }

    fn lines(&self) -> impl Iterator<Item = &str> {
        self.lines.iter().flatten().flat_map(|line| line.lines())
    }
}

fn at_most_three(mut lines: Vec<String>) -> [Option<String>; MOST_LINES_OF_A_SECTION] {
    if lines.len() > MOST_LINES_OF_A_SECTION {
        let more = lines.split_off(MOST_LINES_OF_A_SECTION - 1).len();
        lines.push(format!("and {more} more: --json has them"));
    }
    let mut lines = lines.into_iter();
    std::array::from_fn(|_| lines.next())
}

fn weeks_ago(now: Timestamp, at: Timestamp) -> Option<usize> {
    let ago = now.duration_since(at).max(SignedDuration::ZERO);
    let weeks = usize::try_from(ago.as_secs() / WEEK.as_secs()).ok()?;
    (weeks <= WEEKS_BEFORE).then_some(weeks)
}

impl<'s> Weeks<'s> {
    fn read(sessions: &'s Sessions, state_dir: &'s Path, now: Timestamp) -> anyhow::Result<Self> {
        let looks_back = WEEK * i32::try_from(WEEKS_BEFORE + 1)?;
        let since = now
            .checked_sub(looks_back)
            .context("the clock is before any time wf can name")?;
        Ok(Weeks::of(
            sessions,
            state_dir,
            now,
            sessions.since(Some(since))?,
        ))
    }

    fn of(sessions: &'s Sessions, state_dir: &'s Path, now: Timestamp, listed: Listed) -> Self {
        let mut opened = vec![Vec::new(); WEEKS_BEFORE + 1];
        let mut of_lanes = opened.clone();
        let mut without_a_time = 0;
        for facts in listed.sessions {
            let Some(at) = facts.first_event.or(facts.last_event) else {
                without_a_time += 1;
                continue;
            };
            let weeks: &mut Vec<Vec<Facts>> = match facts.started_by {
                Some(StartedBy::Lane { .. }) => &mut of_lanes,
                Some(StartedBy::Person | StartedBy::Program) | None => &mut opened,
            };
            if let Some(week) = weeks_ago(now, at).and_then(|ago| weeks.get_mut(ago)) {
                week.push(facts);
            }
        }
        Weeks {
            state_dir,
            sessions,
            now,
            opened: Group::of("", opened),
            of_lanes: Group::of("lanes: ", of_lanes),
            without_a_time,
            derived_another_way: listed.derived_another_way,
        }
    }

    pub fn sessions_this_week(&self) -> impl Iterator<Item = &Facts> {
        self.opened.this.iter().chain(&self.of_lanes.this)
    }
}

pub(crate) fn page_of<K: Keeping, S>(
    hand: &Hand<'_, S>,
    sessions: &Sessions,
) -> anyhow::Result<Page> {
    let weeks = Weeks::read(sessions, hand.state_dir(), hand.now())?;
    Page::of(&weeks, OWN.iter().chain(K::WEEK))
}

pub fn week_page<K: Keeping, S>(hand: &Hand<'_, S>) -> anyhow::Result<String> {
    let sessions = Sessions::find(hand, &[])?;
    Ok(page_of::<K, S>(hand, &sessions)?.in_words())
}

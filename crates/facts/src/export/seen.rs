use std::collections::{BTreeMap, BTreeSet, HashMap};

use jiff::Timestamp;
use jiff::tz::Offset;

use super::public::{About, Public};
use super::{Figures, SharedFigure};
use crate::facts::Facts;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Week {
    year: i16,
    week: i8,
}

impl Week {
    fn of(at: Timestamp) -> Week {
        let date = Offset::UTC.to_datetime(at).date().iso_week_date();
        Week {
            year: date.year(),
            week: date.week(),
        }
    }
}

impl std::fmt::Display for Week {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:04}-W{:02}", self.year, self.week)
    }
}

pub(super) type Group = (Week, Option<String>);

pub struct Seen<'a> {
    public: &'a Public,
    weeks: HashMap<&'a str, Week>,
    pub(super) figures: Vec<&'static SharedFigure>,
    pub(super) groups: BTreeMap<&'static str, BTreeMap<Group, BTreeMap<String, u64>>>,
    pub(super) not_public: BTreeMap<&'static str, BTreeSet<About>>,
    pub(super) sessions_without_a_time: usize,
    pub(super) lacking: Vec<&'static str>,
}

impl<'a> Seen<'a> {
    pub(super) fn new(public: &'a Public, listed: &[Figures], facts: &'a [Facts]) -> Seen<'a> {
        let weeks: HashMap<&str, Week> = facts
            .iter()
            .filter_map(|facts| {
                let at = facts.first_event.or(facts.last_event)?;
                Some((facts.session.as_str(), Week::of(at)))
            })
            .collect();
        Seen {
            public,
            sessions_without_a_time: facts.len() - weeks.len(),
            weeks,
            figures: listed.iter().flat_map(|listed| listed.figures).collect(),
            groups: BTreeMap::new(),
            not_public: BTreeMap::new(),
            lacking: Vec::new(),
        }
    }

    pub fn lacks(&mut self, what: &'static str) {
        self.lacking.push(what);
    }

    pub fn count(
        &mut self,
        figure: &SharedFigure,
        session: &str,
        value: u64,
    ) -> anyhow::Result<()> {
        self.add(figure, session, None, value)
    }

    pub fn count_of(
        &mut self,
        figure: &SharedFigure,
        session: &str,
        about: About,
        value: u64,
    ) -> anyhow::Result<()> {
        self.add(figure, session, Some(about), value)
    }

    fn add(
        &mut self,
        figure: &SharedFigure,
        session: &str,
        about: Option<About>,
        value: u64,
    ) -> anyhow::Result<()> {
        let Some(name) = self
            .figures
            .iter()
            .find(|listed| **listed == figure)
            .map(|listed| listed.name)
        else {
            anyhow::bail!(
                "the figure {} is in no list, so it is not exported: add it to the figures of its facts::Figures, and that to facts::Keeping::FIGURES",
                figure.name
            );
        };
        let Some(week) = self.weeks.get(session) else {
            return Ok(());
        };
        let shown = match about {
            None => None,
            Some(about) => match self.public.shown(&about) {
                Some(shown) => Some(shown),
                None => {
                    self.not_public.entry(name).or_default().insert(about);
                    return Ok(());
                }
            },
        };
        *self
            .groups
            .entry(name)
            .or_default()
            .entry((*week, shown))
            .or_default()
            .entry(session.to_owned())
            .or_default() += value;
        Ok(())
    }
}

mod known;
mod named;
mod reads;
mod search;
mod session;

use std::collections::BTreeMap;

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use wf::report::nearest_rank;

use self::known::Known;
use self::reads::Way;
use self::session::{Began, Picked, Started};
use crate::formats::Format;
use crate::sessions::Sessions;

pub(crate) const CALLS_JUDGED_WITHOUT_AN_EDIT: usize = 30;
pub(crate) const MOST_READ_TO_PICK_UP: usize = 10;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Counted {
    pub sessions: usize,
    pub picked_up: usize,
    pub by_way: BTreeMap<Way, usize>,
    pub median_calls: Option<u64>,
    pub median_seconds: Option<u64>,
    pub read_transcripts_as_the_task: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct FirstMessages {
    pub typed: usize,
    pub pointed_at_an_earlier_session: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Week {
    pub from: Date,
    pub before_the_first_edit: Counted,
    pub without_an_edit: Counted,
    pub first_messages: FirstMessages,
}

fn median(figures: impl Iterator<Item = u64>) -> Option<u64> {
    let mut figures: Vec<f64> = figures.map(|figure| figure as f64).collect();
    figures.sort_by(f64::total_cmp);
    (!figures.is_empty()).then(|| nearest_rank(&figures, 0.5) as u64)
}

impl Counted {
    fn of(started: &[&Started]) -> Counted {
        let (many, few): (Vec<&Began>, Vec<&Began>) = started
            .iter()
            .filter_map(|started| started.began.as_ref())
            .partition(|began| began.sessions_read > MOST_READ_TO_PICK_UP);
        let by_way = Way::ALL
            .into_iter()
            .map(|way| {
                let sessions = few.iter().filter(|began| began.ways.contains(&way));
                (way, sessions.count())
            })
            .collect();
        Counted {
            sessions: started.len(),
            picked_up: few.len(),
            by_way,
            median_calls: median(few.iter().map(|began| began.calls)),
            median_seconds: median(few.iter().map(|began| began.took.as_secs().unsigned_abs())),
            read_transcripts_as_the_task: many.len(),
        }
    }
}

impl Week {
    fn of(from: Date, started: &[Started]) -> Week {
        let (edited, without): (Vec<&Started>, Vec<&Started>) =
            started.iter().partition(|started| started.edited);
        let pointed = started.iter().filter_map(|started| started.pointed);
        Week {
            from,
            before_the_first_edit: Counted::of(&edited),
            without_an_edit: Counted::of(&without),
            first_messages: FirstMessages {
                typed: pointed.clone().count(),
                pointed_at_an_earlier_session: pointed.filter(|pointed| *pointed).count(),
            },
        }
    }
}

fn monday_of(at: Timestamp) -> anyhow::Result<Date> {
    let day = TimeZone::UTC.to_datetime(at).date();
    let since_monday = i64::from(day.weekday().to_monday_zero_offset());
    Ok(day.checked_sub(SignedDuration::from_hours(24 * since_monday))?)
}

pub(crate) struct PickedUp {
    pub weeks: Vec<Week>,
    pub sessions_not_understood: usize,
    pub formats_not_understood: Vec<Format>,
}

pub(crate) fn weeks_since(sessions: &Sessions, since: Timestamp) -> anyhow::Result<PickedUp> {
    let first = monday_of(since)?;
    let from = TimeZone::UTC.to_timestamp(first.at(0, 0, 0, 0))?;
    let known = Known::on_this_machine();
    let mut by_week: BTreeMap<Date, Vec<Started>> = BTreeMap::new();
    let mut sessions_not_understood = 0;
    let mut formats_not_understood = Vec::new();
    for opened in sessions.opened(Some(from))? {
        let started = match session::read(&opened, &known)? {
            Picked::Started(started) => started,
            Picked::NotAPersons => continue,
            Picked::NotUnderstood { at, formats } => {
                if at.is_none_or(|at| at >= from) {
                    sessions_not_understood += 1;
                    formats_not_understood.extend(formats);
                }
                continue;
            }
        };
        if started.at >= from {
            by_week
                .entry(monday_of(started.at)?)
                .or_default()
                .push(started);
        }
    }
    Ok(PickedUp {
        weeks: by_week
            .into_iter()
            .rev()
            .map(|(from, started)| Week::of(from, &started))
            .collect(),
        sessions_not_understood,
        formats_not_understood,
    })
}

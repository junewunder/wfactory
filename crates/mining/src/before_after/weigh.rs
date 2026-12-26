use std::collections::BTreeMap;

use facts::harness::Side;
use serde::Serialize;
use strum::{EnumIter, IntoEnumIterator};
use wf::report::nearest_rank;

use super::chance::{Chance, Dealt};

pub const FEWEST_ON_EACH_SIDE: usize = 8;
const UNKNOWN: &str = "unknown";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, EnumIter)]
#[serde(rename_all = "snake_case")]
pub enum Other {
    Model,
    App,
    AppVersion,
    StartedBy,
    Place,
    Size,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    pub session: String,
    pub side: Side,
    pub model: Option<String>,
    pub app: Option<String>,
    pub app_version: Option<String>,
    pub started_by: Option<String>,
    pub place: Option<String>,
    pub edits: Option<u64>,
}

pub type Measured = Result<f64, String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Counts {
    SessionsWithIt,
    MedianOfASession,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Value {
    pub value: Option<f64>,
    pub sessions: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum CannotTell {
    TooFewSessions { before: usize, after: usize },
    TooFewOfOneModel { before: usize, after: usize },
    ChangedToo { what: Vec<Other> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Better,
    Worse,
    NoClearDifference,
    CannotTell(CannotTell),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Alike {
    pub what: BTreeMap<&'static str, String>,
    pub before: Value,
    pub after: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Differs {
    pub what: Other,
    pub before: BTreeMap<String, usize>,
    pub after: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotCounted {
    pub why: String,
    pub before: usize,
    pub after: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotKnown {
    pub what: Other,
    pub sessions: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Weighed {
    pub counts: Counts,
    pub verdict: Verdict,
    pub before: Value,
    pub after: Value,
    pub chance_if_unchanged: Option<f64>,
    pub sessions_that_would_show_it: Option<usize>,
    pub compared_within_each: Vec<Other>,
    pub alike: Vec<Alike>,
    pub differs: Vec<Differs>,
    pub not_counted: Vec<NotCounted>,
    pub not_known: Vec<NotKnown>,
}

struct Counted<'a> {
    ran: &'a Ran,
    value: f64,
}

type Group<'a> = Vec<&'a Counted<'a>>;

impl Other {
    pub fn in_words(self) -> &'static str {
        match self {
            Other::Model => "the model",
            Other::App => "the app",
            Other::AppVersion => "the app's version",
            Other::StartedBy => "who started the sessions",
            Other::Place => "the place of the work",
            Other::Size => "the size of the work",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Other::Model => "model",
            Other::App => "app",
            Other::AppVersion => "app version",
            Other::StartedBy => "starter",
            Other::Place => "place",
            Other::Size => "edits",
        }
    }

    fn of(self, ran: &Ran) -> Option<String> {
        match self {
            Other::Model => ran.model.clone(),
            Other::App => ran.app.clone(),
            Other::AppVersion => ran.app_version.clone(),
            Other::StartedBy => ran.started_by.clone(),
            Other::Place => ran.place.clone(),
            Other::Size => ran.edits.map(|edits| edits.to_string()),
        }
    }

    fn differs(self, alike: &[Group<'_>]) -> bool {
        let chance = if self == Other::Size {
            Chance::of_values(&dealt(alike, |one| Some(one.ran.edits? as f64)))
        } else {
            let kind = |one: &Counted<'_>| self.of(one.ran).unwrap_or_else(|| UNKNOWN.to_owned());
            Chance::of_kinds(&dealt(alike, |one| Some(kind(one))))
        };
        chance.is_unlikely()
    }

    fn counted(self, side: Side, ran: &[&Counted<'_>]) -> BTreeMap<String, usize> {
        let mut counted = BTreeMap::new();
        for one in on(side, ran) {
            let kind = self.of(one.ran).unwrap_or_else(|| UNKNOWN.to_owned());
            *counted.entry(kind).or_default() += 1;
        }
        counted
    }
}

fn dealt<T>(alike: &[Group<'_>], value: impl Fn(&Counted<'_>) -> Option<T>) -> Vec<Vec<Dealt<T>>> {
    let deal = |one: &&Counted<'_>| {
        Some(Dealt {
            is_after: one.ran.side == Side::After,
            value: value(one)?,
        })
    };
    alike
        .iter()
        .map(|group| group.iter().filter_map(deal).collect())
        .collect()
}

fn on<'g, 'a>(
    side: Side,
    group: &'g [&'a Counted<'a>],
) -> impl Iterator<Item = &'a Counted<'a>> + 'g {
    group
        .iter()
        .copied()
        .filter(move |one| one.ran.side == side)
}

fn sizes(group: &[&Counted<'_>]) -> (usize, usize) {
    let before = on(Side::Before, group).count();
    (before, group.len() - before)
}

fn can_be_compared(alike: &[Group<'_>]) -> bool {
    let of_each = alike.iter().map(|group| {
        let (before, after) = sizes(group);
        before.min(after)
    });
    of_each.sum::<usize>() >= FEWEST_ON_EACH_SIDE
}

fn split<'a>(alike: &[Group<'a>], other: Other) -> (Vec<Group<'a>>, Group<'a>) {
    let mut kept = Vec::new();
    let mut left_out = Vec::new();
    for group in alike {
        let mut by_kind: BTreeMap<Option<String>, Group<'a>> = BTreeMap::new();
        for one in group {
            by_kind.entry(other.of(one.ran)).or_default().push(one);
        }
        for (kind, of_it) in by_kind {
            let (before, after) = sizes(&of_it);
            if kind.is_some() && before > 0 && after > 0 {
                kept.push(of_it);
            } else {
                left_out.extend(of_it);
            }
        }
    }
    (kept, left_out)
}

impl Counts {
    fn over<'a>(self, ran: impl Iterator<Item = &'a Counted<'a>>) -> Value {
        let mut values: Vec<f64> = ran.map(|one| one.value).collect();
        values.sort_by(f64::total_cmp);
        let value = match self {
            Counts::SessionsWithIt => values.iter().sum(),
            Counts::MedianOfASession => nearest_rank(&values, 0.5),
        };
        Value {
            value: (!values.is_empty()).then_some(value),
            sessions: values.len(),
        }
    }
}

fn add(not_counted: &mut Vec<NotCounted>, why: &str, side: Side) {
    let at = match not_counted.iter().position(|one| one.why == why) {
        Some(at) => at,
        None => {
            not_counted.push(NotCounted {
                why: why.to_owned(),
                before: 0,
                after: 0,
            });
            not_counted.len() - 1
        }
    };
    match side {
        Side::Before => not_counted[at].before += 1,
        Side::After => not_counted[at].after += 1,
    }
}

pub fn weigh(ran: &[Ran], measured: &BTreeMap<String, Measured>, counts: Counts) -> Weighed {
    let mut not_counted = Vec::new();
    let mut counted = Vec::new();
    for one in ran {
        match measured.get(&one.session) {
            Some(Ok(value)) => counted.push(Counted {
                ran: one,
                value: *value,
            }),
            Some(Err(why)) => add(&mut not_counted, why, one.side),
            None => add(&mut not_counted, "nothing is known of it", one.side),
        }
    }
    let all: Group<'_> = counted.iter().collect();
    let (before, after) = sizes(&all);
    let mut alike = vec![all.clone()];
    let mut within = Vec::new();
    let mut changed = Vec::new();
    let mut cannot_tell = None;
    if before.min(after) < FEWEST_ON_EACH_SIDE {
        cannot_tell = Some(CannotTell::TooFewSessions { before, after });
    } else {
        for other in Other::iter() {
            let differs = other.differs(&alike);
            let model_varies = other == Other::Model
                && all
                    .iter()
                    .any(|one| one.ran.model.is_none() || one.ran.model != all[0].ran.model);
            if !differs && !model_varies {
                continue;
            }
            let (split, left_out) = split(&alike, other);
            if other != Other::Size && can_be_compared(&split) {
                for one in left_out {
                    let why = match other.of(one.ran) {
                        None => format!("its {} is unknown", other.as_str()),
                        Some(_) => {
                            format!("no session like it on the other side by {}", other.as_str())
                        }
                    };
                    add(&mut not_counted, &why, one.ran.side);
                }
                alike = split;
                within.push(other);
            } else if !differs {
                let (before, after) = sizes(&split.concat());
                cannot_tell = Some(CannotTell::TooFewOfOneModel { before, after });
            } else if !(other == Other::AppVersion && changed.contains(&Other::App)) {
                changed.push(other);
            }
        }
        if !changed.is_empty() {
            cannot_tell = Some(CannotTell::ChangedToo {
                what: changed.clone(),
            });
        }
    }
    let kept: Group<'_> = alike.concat();
    let chance = Chance::of_values(&dealt(&alike, |one| Some(one.value)));
    let is_told = cannot_tell.is_none();
    let verdict = match cannot_tell {
        Some(why) => Verdict::CannotTell(why),
        None if !chance.is_unlikely() => Verdict::NoClearDifference,
        None if chance.difference < 0.0 => Verdict::Better,
        None => Verdict::Worse,
    };
    Weighed {
        counts,
        before: counts.over(on(Side::Before, &kept)),
        after: counts.over(on(Side::After, &kept)),
        chance_if_unchanged: is_told.then_some(chance.of_so_much),
        sessions_that_would_show_it: (verdict == Verdict::NoClearDifference)
            .then(|| chance.sessions_that_would_show_it(kept.len()))
            .flatten(),
        alike: if within.is_empty() {
            Vec::new()
        } else {
            alike
                .iter()
                .map(|group| Alike {
                    what: within
                        .iter()
                        .filter_map(|other| Some((other.as_str(), other.of(group.first()?.ran)?)))
                        .collect(),
                    before: counts.over(on(Side::Before, group)),
                    after: counts.over(on(Side::After, group)),
                })
                .collect()
        },
        compared_within_each: within,
        differs: changed
            .into_iter()
            .map(|what| Differs {
                what,
                before: what.counted(Side::Before, &kept),
                after: what.counted(Side::After, &kept),
            })
            .collect(),
        not_counted,
        not_known: Other::iter()
            .map(|what| NotKnown {
                what,
                sessions: kept.iter().filter(|one| what.of(one.ran).is_none()).count(),
            })
            .filter(|not| not.sessions > 0)
            .collect(),
        verdict,
    }
}

#[cfg(test)]
mod tests;

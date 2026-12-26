use std::collections::BTreeMap;

use anyhow::Context;
use facts::harness::{Around, Side};
use facts::{Facts, Sessions};
use wf::Hand;

use super::measure::{IfNoneHasIt, Measure};
use super::weigh::{Measured, Value, Verdict};
use super::words::after;
use super::{Compared, Looked, compare};
use crate::assignment::AssignmentFiles;
use crate::change::{self, Change, HadIt};
use crate::comparison::counts_no_sessions;
use crate::cost::CountedIn;
use crate::past::Past;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effected {
    Better,
    Worse,
    StoppedBefore,
    NoClearDifference,
    CannotTell(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Effect {
    pub effected: Effected,
    pub counted_in: CountedIn,
    pub before: HadIt,
    pub after: HadIt,
}

pub fn effect(
    hand: &Hand<'_>,
    sessions: &Sessions,
    around: &Around,
    id: &str,
    files: AssignmentFiles,
) -> anyhow::Result<Effect> {
    let counted_in = if counts_no_sessions(id) {
        CountedIn::Units
    } else {
        CountedIn::Sessions
    };
    let measure = match counted_in {
        CountedIn::Sessions => Measure::Friction(id.parse()?),
        CountedIn::Units => Measure::InUnits {
            name: id.to_owned(),
            had_it: Past::since(around.since, files.clone(), hand)?
                .costliest_first()?
                .into_iter()
                .find(|pattern| pattern.id() == id)
                .map(|pattern| pattern.units)
                .unwrap_or_default(),
        },
    };
    let how = (files, IfNoneHasIt::CountNone);
    let Compared { looked, values, .. } = compare(hand, sessions, around, &[measure], how)?;
    let (Looked { weighed, .. }, values) = looked
        .into_iter()
        .zip(values)
        .next()
        .context("one measure gives one comparison")?;
    let (before, after_it) = (had_it(weighed.before), had_it(weighed.after));
    let effected = match weighed.verdict {
        Verdict::Worse => Effected::Worse,
        _ if had_stopped_for_good(&before_it(around, &values), after_it) => Effected::StoppedBefore,
        Verdict::Better => Effected::Better,
        Verdict::NoClearDifference => Effected::NoClearDifference,
        Verdict::CannotTell(why) => Effected::CannotTell(why.in_words(after(around.change))),
    };
    Ok(Effect {
        effected,
        counted_in,
        before,
        after: after_it,
    })
}

fn had_it(value: Value) -> HadIt {
    HadIt {
        sessions: value.value.unwrap_or_default() as usize,
        judged: value.sessions,
    }
}

fn before_it(around: &Around, values: &BTreeMap<String, Measured>) -> Vec<bool> {
    let mut ran: Vec<(&Facts, bool)> = around
        .sessions
        .iter()
        .filter(|(_, side)| *side == Ok(Side::Before))
        .filter_map(|(facts, _)| {
            let value = values.get(&facts.session)?.as_ref().ok()?;
            Some((facts, *value > 0.0))
        })
        .collect();
    ran.sort_by_key(|(facts, _)| facts.first_event);
    ran.into_iter().map(|(_, had_it)| had_it).collect()
}

fn had_stopped_for_good(before: &[bool], after: HadIt) -> bool {
    after.sessions == 0 && had_stopped(before)
}

fn had_stopped(in_order: &[bool]) -> bool {
    let Some(last) = in_order.iter().rposition(|had_it| *had_it) else {
        return false;
    };
    let (until_the_last, since) = in_order.split_at(last + 1);
    let until_the_last = HadIt {
        sessions: until_the_last.iter().filter(|had_it| **had_it).count(),
        judged: until_the_last.len(),
    };
    Change::between(until_the_last, HadIt::clean(since.len()), 1).verdict == change::Verdict::Gone
}

#[cfg(test)]
mod tests {
    use super::{HadIt, had_stopped, had_stopped_for_good};

    #[test]
    fn a_pattern_had_stopped_when_so_long_a_clean_run_is_unlikely_at_its_rate() {
        let ran = |written: &str| -> Vec<bool> { written.chars().map(|it| it == 'x').collect() };
        for (written, stopped) in [
            ("xxxxxxxx........", true),
            ("x.xx.x.x........", true),
            ("x.xx.x.x..", false),
            ("x...............", false),
            ("........xxxxxxxx", false),
            ("................", false),
            ("", false),
        ] {
            assert_eq!(had_stopped(&ran(written)), stopped, "{written}");
        }
    }

    #[test]
    fn a_pattern_that_paused_and_came_back_with_the_piece_had_not_stopped() {
        let paused = [[true; 12], [false; 12]].concat();
        for (sessions, stopped) in [(0, true), (12, false)] {
            let after = HadIt {
                sessions,
                judged: 20,
            };
            assert_eq!(had_stopped_for_good(&paused, after), stopped, "{sessions}");
        }
    }
}

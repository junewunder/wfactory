use std::collections::{BTreeMap, BTreeSet};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use wf::report::one_line;

use crate::calls::{Call, Calls, Session};
use crate::detectors::DETECTORS;
use crate::everyday::is_everyday;
use crate::fix::names_of_the_draft;
use crate::friction::{Kind, hashed_name_of, name_of, title_of};
use crate::given::MICROS_IN_A_MILLI;
use crate::judged::Findings;
use crate::past::Past;
use crate::review_findings::review_findings;
use crate::sent_back::sent_back;
use crate::waited::waited_for_it_alone;

pub const EACH_CALL: SignedDuration = SignedDuration::from_secs(10);
pub const LONGEST_CALL: SignedDuration = SignedDuration::from_mins(10);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CountedIn {
    #[default]
    Sessions,
    Units,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cost {
    pub counted_in: CountedIn,
    pub seen_in: usize,
    pub calls: usize,
    pub calls_not_timed: usize,
    pub waited_seconds: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OnceInUnit {
    pub unit: i64,
    pub at_micros: i64,
    pub waited_ms: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct Pattern<'a> {
    pub name: String,
    pub kind: Kind,
    pub title: String,
    pub cost: Cost,
    pub behind: Vec<&'a Call>,
    pub units: BTreeSet<i64>,
    pub failed_check: Option<FailedCheck>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedCheck {
    pub check: String,
    pub printed: Vec<String>,
}

impl Cost {
    pub fn lost(&self) -> SignedDuration {
        let calls = i64::try_from(self.calls).unwrap_or(i64::MAX);
        SignedDuration::from_secs(
            self.waited_seconds
                .saturating_add(calls.saturating_mul(EACH_CALL.as_secs())),
        )
    }

    fn of(behind: &[&Call], waited_for_it_alone: impl Fn(&Call) -> bool) -> Cost {
        let mut waited: BTreeMap<Session, Vec<(i64, i64)>> = BTreeMap::new();
        let mut calls_not_timed = 0;
        for call in behind {
            let of_session = waited.entry(call.session).or_default();
            let ended = call.result.as_ref().map(|result| result.at_micros);
            let span = call
                .logged
                .at_micros
                .zip(ended)
                .filter(|_| waited_for_it_alone(call));
            match span {
                Some((from, to)) => {
                    let longest = i64::try_from(LONGEST_CALL.as_micros()).unwrap_or(i64::MAX);
                    of_session.push((from, to.clamp(from, from.saturating_add(longest))));
                }
                None => calls_not_timed += 1,
            }
        }
        let micros: i64 = waited.values_mut().map(|spans| at_once(spans)).sum();
        Cost {
            counted_in: CountedIn::Sessions,
            seen_in: waited.len(),
            calls: behind.len(),
            calls_not_timed,
            waited_seconds: micros / 1_000_000,
        }
    }

    fn of_units(times: &[OnceInUnit]) -> Cost {
        let units: BTreeSet<i64> = times.iter().map(|once| once.unit).collect();
        let waited = || times.iter().filter_map(|once| once.waited_ms);
        Cost {
            counted_in: CountedIn::Units,
            seen_in: units.len(),
            calls: times.len(),
            calls_not_timed: times.len() - waited().count(),
            waited_seconds: waited().sum::<i64>() / 1000,
        }
    }
}

fn at_once(spans: &mut [(i64, i64)]) -> i64 {
    spans.sort_unstable();
    let mut until = i64::MIN;
    let mut waited = 0;
    for (from, to) in spans {
        waited += (*to - (*from).max(until)).max(0);
        until = until.max(*to);
    }
    waited
}

impl Pattern<'_> {
    pub fn id(&self) -> String {
        if self.kind == Kind::EmptyInput {
            hashed_name_of(self.kind, &self.title)
        } else {
            self.name.clone()
        }
    }

    pub fn names_of_its_draft(&self) -> [String; 2] {
        names_of_the_draft(&self.name)
    }

    pub fn one_call_of_each_session(&self, most: usize) -> Vec<&Call> {
        let mut seen = BTreeSet::new();
        self.behind
            .iter()
            .filter(|call| seen.insert(call.session))
            .take(most)
            .copied()
            .collect()
    }

    fn of_units(name: &str, kind: Kind, title: &str, times: &[OnceInUnit]) -> Pattern<'static> {
        Pattern {
            name: name.to_owned(),
            kind,
            title: one_line(title),
            cost: Cost::of_units(times),
            behind: Vec::new(),
            units: times.iter().map(|once| once.unit).collect(),
            failed_check: None,
        }
    }
}

impl Past {
    pub fn costliest_first(&self) -> anyhow::Result<Vec<Pattern<'_>>> {
        let mut patterns = self.patterns_before(None)?;
        patterns.sort_by(|one, other| {
            let ranked = |of: &Pattern<'_>| (of.cost.lost(), of.cost.seen_in);
            ranked(other)
                .cmp(&ranked(one))
                .then_with(|| one.name.cmp(&other.name))
        });
        Ok(patterns)
    }

    pub fn lost_before(
        &self,
        until: Timestamp,
    ) -> anyhow::Result<BTreeMap<String, SignedDuration>> {
        Ok(self
            .patterns_before(Some(until))?
            .iter()
            .map(|pattern| (pattern.id(), pattern.cost.lost()))
            .collect())
    }

    fn patterns_before(&self, until: Option<Timestamp>) -> anyhow::Result<Vec<Pattern<'_>>> {
        let until = until.map(Timestamp::as_microsecond);
        let mut patterns = in_calls(&self.calls, until);
        patterns.extend(self.in_units(until)?);
        patterns.retain(|pattern| pattern.cost.calls > 0);
        Ok(patterns)
    }

    fn in_units(&self, until_micros: Option<i64>) -> anyhow::Result<Vec<Pattern<'static>>> {
        let since = Some(self.since);
        let counted = |times: &[OnceInUnit]| -> Vec<OnceInUnit> {
            times
                .iter()
                .filter(|once| until_micros.is_none_or(|until| once.at_micros < until))
                .copied()
                .collect()
        };
        let mut patterns = Vec::new();
        for found in review_findings(&self.reviews, since)?.friction {
            patterns.push(Pattern::of_units(
                &found.name,
                found.kind,
                &found.title,
                &counted(&found.times),
            ));
        }
        for found in sent_back(&self.failed_checks, since)?.friction {
            patterns.push(Pattern {
                failed_check: Some(FailedCheck {
                    check: found.check,
                    printed: found
                        .examples
                        .into_iter()
                        .filter_map(|example| example.line)
                        .collect(),
                }),
                ..Pattern::of_units(
                    &found.name,
                    found.kind,
                    &found.title,
                    &counted(&found.times),
                )
            });
        }
        for found in &self.calls.empty_inputs {
            patterns.push(Pattern::of_units(
                &found.name,
                found.kind,
                &found.title,
                &counted(&found.times),
            ));
        }
        let again = &self.calls.check_reruns;
        let reruns: Vec<OnceInUnit> = again
            .reruns
            .iter()
            .map(|rerun| OnceInUnit {
                unit: rerun.unit,
                at_micros: rerun.launched_at_ms.saturating_mul(MICROS_IN_A_MILLI),
                waited_ms: rerun.took_ms,
            })
            .collect();
        patterns.push(Pattern::of_units(
            &again.name,
            Kind::Detour,
            "a check runs again on files that did not change",
            &counted(&reruns),
        ));
        Ok(patterns)
    }
}

fn in_calls(calls: &Calls, until_micros: Option<i64>) -> Vec<Pattern<'_>> {
    DETECTORS
        .iter()
        .flat_map(|detector| {
            let found = Findings::of(detector, calls);
            let kind = found.kind;
            found
                .by_shape
                .into_iter()
                .filter(move |(shape, _)| !is_everyday(kind, shape))
                .map(move |(shape, mut behind)| {
                    behind.retain(|call| {
                        let made_at = call.logged.at_micros;
                        until_micros
                            .zip(made_at)
                            .is_none_or(|(until, made_at)| made_at < until)
                    });
                    (shape, behind)
                })
                .map(move |(shape, behind)| Pattern {
                    name: name_of(kind, &shape),
                    kind,
                    cost: Cost::of(&behind, |call| {
                        waited_for_it_alone(kind, &shape, calls, call)
                    }),
                    title: one_line(&title_of(kind, shape)),
                    behind,
                    units: BTreeSet::new(),
                    failed_check: None,
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::at_once;

    #[test]
    fn time_waited_on_several_calls_at_once_counts_once() {
        assert_eq!(at_once(&mut [(0, 10), (2, 5), (8, 14), (20, 21)]), 15);
        assert_eq!(at_once(&mut [(5, 6), (0, 1)]), 2);
        assert_eq!(at_once(&mut []), 0);
    }
}

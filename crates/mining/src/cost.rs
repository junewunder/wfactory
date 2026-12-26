use std::collections::{BTreeMap, BTreeSet, HashMap};

use jiff::SignedDuration;
use serde::{Deserialize, Serialize};
use wf::report::shell::{Variables, everything_ran};
use wf::report::{BASH_TOOL, one_line};

use crate::calls::{Call, Calls, Session, SessionCalls};
use crate::detectors::DETECTORS;
use crate::everyday::is_everyday;
use crate::fix::names_of_the_draft;
use crate::friction::{Kind, hashed_name_of, name_of, title_of};
use crate::judged::Findings;
use crate::past::Past;
use crate::review_findings::review_findings;
use crate::sample::{public_call, words};
use crate::sent_back::sent_back;

pub const EACH_CALL: SignedDuration = SignedDuration::from_secs(10);
const MOST_CALLS_FOR_PHRASES: usize = 50;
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

#[derive(Debug, Clone)]
pub struct Pattern<'a> {
    pub name: String,
    pub kind: Kind,
    pub title: String,
    pub cost: Cost,
    pub behind: Vec<&'a Call>,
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

    fn of(behind: &[&Call]) -> Cost {
        let mut waited: BTreeMap<Session, Vec<(i64, i64)>> = BTreeMap::new();
        let mut calls_not_timed = 0;
        for call in behind {
            let of_session = waited.entry(call.session).or_default();
            let ended = call.result.as_ref().map(|result| result.at_micros);
            match call.logged.at_micros.zip(ended) {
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

    fn of_units(units: usize, times: usize) -> Cost {
        Cost {
            counted_in: CountedIn::Units,
            seen_in: units,
            calls: times,
            calls_not_timed: times,
            waited_seconds: 0,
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

    pub fn phrases_of_sessions(&self, calls: &Calls) -> BTreeSet<String> {
        let sessions: HashMap<Session, &SessionCalls> = calls
            .sessions
            .iter()
            .map(|session| (session.session, session))
            .collect();
        let mut phrases = BTreeSet::new();
        if matches!(self.kind, Kind::Command | Kind::Read | Kind::EmptyInput) {
            phrases.insert(self.title.clone());
        }
        if self.kind == Kind::Read {
            phrases.extend(self.title.rsplit('/').next().map(String::from));
        }
        for call in self.one_call_of_each_session(MOST_CALLS_FOR_PHRASES) {
            if call.logged.tool != BASH_TOOL {
                continue;
            }
            phrases.insert(one_line(&call.logged.input));
            let shown = sessions
                .get(&call.session)
                .map(|session| public_call(calls, session, call).text)
                .unwrap_or_default();
            let public: BTreeSet<&str> = words(&shown).collect();
            for ran in everything_ran(&call.pipelines_besides_submit, Variables::new()) {
                if let Some(first) = ran.args.first() {
                    phrases.insert(format!("{} {first}", ran.program));
                }
                if !public.contains(ran.program.as_str()) {
                    phrases.insert(ran.program);
                }
            }
        }
        phrases.retain(|phrase| !phrase.trim().is_empty());
        phrases
    }

    fn of_units(name: &str, kind: Kind, title: &str, cost: Cost) -> Pattern<'static> {
        Pattern {
            name: name.to_owned(),
            kind,
            title: one_line(title),
            cost,
            behind: Vec::new(),
            failed_check: None,
        }
    }
}

impl Past {
    pub fn costliest_first(&self) -> anyhow::Result<Vec<Pattern<'_>>> {
        let mut patterns = in_calls(&self.calls);
        patterns.extend(self.in_units()?);
        patterns.sort_by(|one, other| {
            let ranked = |of: &Pattern<'_>| (of.cost.lost(), of.cost.seen_in);
            ranked(other)
                .cmp(&ranked(one))
                .then_with(|| one.name.cmp(&other.name))
        });
        Ok(patterns)
    }

    fn in_units(&self) -> anyhow::Result<Vec<Pattern<'static>>> {
        let since = Some(self.since);
        let mut patterns = Vec::new();
        for found in review_findings(&self.reviews, since)?.friction {
            let cost = Cost::of_units(found.units, found.findings);
            patterns.push(Pattern::of_units(
                &found.name,
                found.kind,
                &found.title,
                cost,
            ));
        }
        for found in sent_back(&self.failed_checks, since)?.friction {
            let cost = Cost::of_units(found.units, found.failures);
            patterns.push(Pattern {
                failed_check: Some(FailedCheck {
                    check: found.check,
                    printed: found
                        .examples
                        .into_iter()
                        .filter_map(|example| example.line)
                        .collect(),
                }),
                ..Pattern::of_units(&found.name, found.kind, &found.title, cost)
            });
        }
        for found in &self.calls.empty_inputs {
            let units = found.units.iter().filter(|unit| unit.empty > 0).count();
            let cost = Cost::of_units(units, found.empty);
            patterns.push(Pattern::of_units(
                &found.name,
                found.kind,
                &found.title,
                cost,
            ));
        }
        let again = &self.calls.check_reruns;
        let units: BTreeSet<i64> = again.reruns.iter().map(|rerun| rerun.unit).collect();
        let timed = || again.reruns.iter().filter_map(|rerun| rerun.took_ms);
        let cost = Cost {
            calls_not_timed: again.reruns.len() - timed().count(),
            waited_seconds: timed().sum::<i64>() / 1000,
            ..Cost::of_units(units.len(), again.reruns.len())
        };
        patterns.push(Pattern::of_units(
            &again.name,
            Kind::Detour,
            "a check runs again on files that did not change",
            cost,
        ));
        patterns.retain(|pattern| pattern.cost.calls > 0);
        Ok(patterns)
    }
}

fn in_calls(calls: &Calls) -> Vec<Pattern<'_>> {
    DETECTORS
        .iter()
        .flat_map(|detector| {
            let found = Findings::of(detector, calls);
            let kind = found.kind;
            found
                .by_shape
                .into_iter()
                .filter(move |(shape, _)| !is_everyday(kind, shape))
                .map(move |(shape, behind)| Pattern {
                    name: name_of(kind, &shape),
                    kind,
                    title: one_line(&title_of(kind, shape)),
                    cost: Cost::of(&behind),
                    behind,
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

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use lane::FailedCheckStep;
use serde::Serialize;
use wf::report::one_line;
use wf::{Timestamp, UnitId};

use crate::cost::OnceInUnit;
use crate::friction::{Kind, MAX_EXAMPLES, name_of};
use crate::judged::session_in_words;
use crate::telling::{Rules, Telling};

const UNRECOGNIZED: &str = "unrecognized";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SentBackExample {
    pub unit_title: String,
    pub unit: i64,
    pub attempt: i64,
    pub step: i64,
    pub ended_at: Timestamp,
    pub line: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GateFailure {
    pub title: String,
    pub name: String,
    pub kind: Kind,
    pub check: String,
    pub recognized: bool,
    pub units: usize,
    pub failures: usize,
    pub examples: Vec<SentBackExample>,
    #[serde(skip)]
    pub(crate) times: Vec<OnceInUnit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SentBack {
    pub units: usize,
    pub failures: usize,
    pub unrecognized: usize,
    pub friction: Vec<GateFailure>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Group {
    check: String,
    failed: Option<String>,
}

struct Behind<'a> {
    step: &'a FailedCheckStep,
    line: Option<String>,
}

pub fn sent_back(failed: &[FailedCheckStep], since: Option<Timestamp>) -> anyhow::Result<SentBack> {
    let rules = Rules::new()?;
    let told: Vec<(&FailedCheckStep, Vec<Telling>)> = failed
        .iter()
        .map(|step| (step, rules.telling(step)))
        .collect();
    let lints = lints_by_message(&told);
    let mut groups: BTreeMap<Group, Vec<Behind<'_>>> = BTreeMap::new();
    let mut units = BTreeSet::new();
    let mut failures = 0;
    let mut unrecognized = 0;
    for (step, told) in &told {
        if since.is_some_and(|since| step.ended_at < since) {
            continue;
        }
        units.insert(step.unit);
        failures += 1;
        let mut in_step: BTreeMap<Option<String>, Option<String>> = BTreeMap::new();
        for telling in told {
            let lint = telling
                .lint
                .as_deref()
                .or_else(|| lints.get(telling.text.as_str()).copied());
            let failed = lint.map_or_else(|| telling.text.clone(), |lint| format!("lint {lint}"));
            in_step
                .entry(Some(failed))
                .or_insert_with(|| Some(telling.line.clone()));
        }
        if in_step.is_empty() {
            unrecognized += 1;
            in_step.insert(None, None);
        }
        for (failed, line) in in_step {
            let group = Group {
                check: step.check.clone(),
                failed,
            };
            groups.entry(group).or_default().push(Behind { step, line });
        }
    }
    let mut friction: Vec<GateFailure> = groups
        .into_iter()
        .map(|(group, behind)| GateFailure::of(group, behind))
        .collect();
    friction.sort_by_key(|group| (Reverse(group.units), Reverse(group.failures)));
    Ok(SentBack {
        units: units.len(),
        failures,
        unrecognized,
        friction,
    })
}

fn lints_by_message<'t>(told: &'t [(&FailedCheckStep, Vec<Telling>)]) -> HashMap<&'t str, &'t str> {
    let mut lints = HashMap::new();
    for telling in told.iter().flat_map(|(_, told)| told) {
        if let Some(lint) = &telling.lint {
            lints.entry(telling.text.as_str()).or_insert(lint.as_str());
        }
    }
    lints
}

pub(crate) fn one_per_unit_first<T>(behind: &[T], unit: impl Fn(&T) -> UnitId) -> Vec<&T> {
    let mut seen: BTreeMap<UnitId, usize> = BTreeMap::new();
    let mut in_turns: Vec<(usize, &T)> = behind
        .iter()
        .map(|behind| {
            let turn = seen.entry(unit(behind)).or_default();
            *turn += 1;
            (*turn, behind)
        })
        .collect();
    in_turns.sort_by_key(|(turn, _)| *turn);
    in_turns
        .into_iter()
        .take(MAX_EXAMPLES)
        .map(|(_, behind)| behind)
        .collect()
}

impl GateFailure {
    fn of(group: Group, behind: Vec<Behind<'_>>) -> GateFailure {
        let units: BTreeSet<UnitId> = behind.iter().map(|behind| behind.step.unit).collect();
        let title = format!(
            "{}: {}",
            group.check,
            group.failed.as_deref().unwrap_or(UNRECOGNIZED)
        );
        GateFailure {
            name: name_of(Kind::GateFailure, &title),
            title,
            kind: Kind::GateFailure,
            check: group.check,
            recognized: group.failed.is_some(),
            examples: one_per_unit_first(&behind, |behind| behind.step.unit)
                .into_iter()
                .map(SentBackExample::of)
                .collect(),
            units: units.len(),
            failures: behind.len(),
            times: behind
                .iter()
                .map(|behind| OnceInUnit {
                    unit: behind.step.unit.0,
                    at_micros: behind.step.ended_at.as_microsecond(),
                    waited_ms: None,
                })
                .collect(),
        }
    }

    pub fn human(&self) -> String {
        let mut lines = vec![
            format!("{} ({})", self.title, self.name),
            format!("units: {}, failures: {}", self.units, self.failures),
            String::from("examples:"),
        ];
        lines.extend(self.examples.iter().map(SentBackExample::human));
        lines.join("\n")
    }
}

impl SentBackExample {
    fn of(behind: &Behind<'_>) -> SentBackExample {
        SentBackExample {
            unit_title: behind.step.unit_title.clone(),
            unit: behind.step.unit.0,
            attempt: behind.step.attempt,
            step: behind.step.step,
            ended_at: behind.step.ended_at,
            line: behind.line.clone(),
        }
    }

    pub(crate) fn human(&self) -> String {
        let unit = session_in_words(
            None,
            Some(&self.unit_title),
            Some(self.unit),
            Some(self.attempt),
            None,
        );
        format!(
            "  {unit}, step {}, {}\n    {}",
            self.step,
            self.ended_at,
            self.line
                .as_deref()
                .map_or_else(|| String::from("no telling line"), one_line)
        )
    }
}

impl SentBack {
    pub fn named(&self, name: &str) -> Option<&GateFailure> {
        self.friction.iter().find(|group| group.name == name)
    }

    pub fn human(&self) -> String {
        if self.failures == 0 {
            return String::from("no check step failed in this period");
        }
        let mut rows = vec![["UNITS", "FAILURES", "TITLE", "NAME"].map(String::from)];
        rows.extend(self.friction.iter().map(|group| {
            [
                group.units.to_string(),
                group.failures.to_string(),
                one_line(&group.title),
                group.name.clone(),
            ]
        }));
        format!(
            "failed check steps: {}, units: {}, unrecognized: {}\n{}",
            self.failures,
            self.units,
            self.unrecognized,
            wf::table(&rows)
        )
    }
}

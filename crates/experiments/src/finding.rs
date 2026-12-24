use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::{
    ASK_AGAIN, Answer, Arms, CompareError, ComparedCost, ComparedFriction, Comparison,
    FEWEST_CLEAN_CASES, FrictionCount, Id, Reading, Record, Side, Summary, TooEasy, Trial, Verdict,
};

const FEWEST_IMPROVED_TO_KEEP: usize = 3;
const WORSENED_TO_KEEP: usize = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, strum::Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum Recommendation {
    Keep,
    Revise,
    Discard,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    id: Id,
    pub counts: BTreeMap<Answer, usize>,
    pub recommendation: Option<Recommendation>,
    pub too_easy: Option<TooEasy>,
    pub draft: String,
}

impl Record {
    pub fn finding(&self, trials: &[Trial]) -> Result<Finding, CompareError> {
        let comparison = self.compare(trials)?;
        let counts = comparison.counts();
        let summary = comparison.summary();
        let mut lines = vec![
            format!("Draft finding for {}", self.title()),
            self.question.clone(),
            String::new(),
        ];
        comparison.describe_cases(&counts, &mut lines);
        lines.push(String::new());
        let too_easy = comparison.too_easy();
        lines.extend(comparison.cost.iter().flat_map(ComparedCost::lines));
        let compares = |what: fn(&Arms) -> bool| self.arms.as_ref().is_some_and(what);
        let across = |what, clean| {
            format!(
                "This experiment compares {what} across {clean} clean {}.",
                case_word(clean)
            )
        };
        if matches!(summary, Summary::NoDifference { .. }) {
            lines.push(format!("{summary}."));
        }
        let recommendation = if let Summary::TooEasy(too_easy) = summary {
            lines.push(format!("{too_easy}."));
            lines.push(format!(
                "Such a finding cannot be adopted and settles no question. {ASK_AGAIN}."
            ));
            None
        } else if compares(|arms| arms.compare_whole_arms) {
            lines.push(across("whole arms", comparison.clean()));
            None
        } else if compares(|arms| arms.compare_cost_and_time) {
            lines.push(across("cost and time", comparison.clean()));
            None
        } else {
            let clean = comparison.clean();
            let (improved, worsened) = comparison.changes(&counts);
            let recommendation = recommend(summary, improved, worsened);
            lines.push(format!(
                "Of {clean} clean {}, {improved} improved and {worsened} worsened.",
                case_word(clean)
            ));
            lines.push(String::from(
                "A case improves if it flips to pass and worsens if it flips to fail.",
            ));
            if let Some(friction) = &self.friction {
                lines.push(format!(
                    "When both arms pass, the case improves if the changed arm made fewer calls matching {friction} and worsens if it made more. Both totals must be known across all repeats."
                ));
            }
            lines.push(format!(
                "With fewer than {FEWEST_CLEAN_CASES} clean cases, always revise.\n\
                 With enough cases, keep if at least {FEWEST_IMPROVED_TO_KEEP} improved and {WORSENED_TO_KEEP} worsened. \
                 Discard if none improved or more worsened than improved. Otherwise revise."
            ));
            lines.push(format!(
                "The recommendation is to {recommendation} the change."
            ));
            Some(recommendation)
        };
        Ok(Finding {
            id: self.id(),
            counts,
            recommendation,
            too_easy,
            draft: lines.join("\n") + "\n",
        })
    }
}

fn case_word(count: usize) -> &'static str {
    if count == 1 { "case" } else { "cases" }
}

fn list(lines: &mut Vec<String>, heading: &str, items: &[impl std::fmt::Display]) {
    lines.push(format!("{heading} ({})", items.len()));
    lines.extend(items.iter().map(|item| format!("  {item}")));
}

impl Comparison {
    fn describe_cases(&self, counts: &BTreeMap<Answer, usize>, lines: &mut Vec<String>) {
        let mut ran = Vec::new();
        let mut unjudged = Vec::new();
        let mut missing = Vec::new();
        for case in &self.cases {
            if case
                .baseline
                .iter()
                .chain(&case.changed)
                .any(Option::is_some)
            {
                ran.push(case.case.as_str());
            }
            for (side, verdicts) in [
                (Side::Baseline, &case.baseline),
                (Side::Changed, &case.changed),
            ] {
                for (verdict, repeat) in verdicts.iter().zip(1..) {
                    let trial = || format!("{}, {side} arm, repeat {repeat}", case.case);
                    match verdict {
                        Some(Verdict::NoVerdict { .. }) => unjudged.push(trial()),
                        None if side == Side::Changed && case.reading() == Reading::SetAside => {}
                        None => missing.push(trial()),
                        Some(Verdict::Pass | Verdict::Fail) => {}
                    }
                }
            }
        }
        let planned = self.cases.len();
        lines.push(format!(
            "The plan covered {planned} {}. Trials ran on {}.",
            case_word(planned),
            ran.len()
        ));
        if !ran.is_empty() {
            lines.push(format!("  {}", ran.join(", ")));
        }
        lines.push(format!(
            "Both arms passed on {} and both failed on {}.",
            counts[&Answer::BothPass],
            counts[&Answer::BothFail]
        ));
        lines.push(format!(
            "{} flipped to pass, {} flipped to fail and {} had no verdict.",
            counts[&Answer::FlippedToPass],
            counts[&Answer::FlippedToFail],
            counts[&Answer::NoVerdict]
        ));
        lines.extend(self.matching_calls());
        let noisy = self
            .read_as(Reading::Noisy)
            .map(|case| case.case.as_str())
            .collect::<Vec<_>>();
        list(lines, "Noisy cases excluded from the five counts", &noisy);
        let too_easy = self
            .cases
            .iter()
            .filter(|case| case.is_too_easy())
            .map(|case| case.case.as_str())
            .collect::<Vec<_>>();
        list(
            lines,
            "Cases too easy to tell, since the baseline arm passed them every time",
            &too_easy,
        );
        list(lines, "Recorded trials with no verdict", &unjudged);
        list(lines, "Missing trials", &missing);
    }

    fn matching_calls(&self) -> Option<String> {
        let compared: Vec<&ComparedFriction> = self
            .read_as(Reading::Answered(Answer::BothPass))
            .filter_map(|case| case.friction.as_ref())
            .collect();
        let friction = &compared.first()?.name;
        let known: Vec<Matching> = compared.iter().filter_map(|it| it.totals()).collect();
        if known.is_empty() {
            return Some(format!(
                "No case that both arms passed has every count of calls matching {friction}, so the arms are not compared by them."
            ));
        }
        let baseline: u128 = known.iter().map(|total| total.baseline).sum();
        let changed: u128 = known.iter().map(|total| total.changed).sum();
        Some(format!(
            "Calls matching {friction}: {baseline} under the baseline arm and {changed} under the changed arm, over the {} {} that both arms passed with every count known.",
            known.len(),
            case_word(known.len())
        ))
    }

    fn changes(&self, counts: &BTreeMap<Answer, usize>) -> (usize, usize) {
        let mut improved = counts[&Answer::FlippedToPass];
        let mut worsened = counts[&Answer::FlippedToFail];
        for case in self.read_as(Reading::Answered(Answer::BothPass)) {
            match case.friction.as_ref().and_then(ComparedFriction::change) {
                Some(Ordering::Less) => improved += 1,
                Some(Ordering::Greater) => worsened += 1,
                Some(Ordering::Equal) | None => {}
            }
        }
        (improved, worsened)
    }
}

struct Matching {
    baseline: u128,
    changed: u128,
}

impl ComparedFriction {
    fn totals(&self) -> Option<Matching> {
        Some(Matching {
            baseline: total(&self.baseline)?,
            changed: total(&self.changed)?,
        })
    }

    pub(crate) fn under_the_baseline(&self) -> Option<u128> {
        total(&self.baseline)
    }

    pub(crate) fn change(&self) -> Option<Ordering> {
        let Matching { baseline, changed } = self.totals()?;
        Some(changed.cmp(&baseline))
    }
}

fn total(repeats: &[Option<FrictionCount>]) -> Option<u128> {
    repeats
        .iter()
        .map(|count| count.as_ref()?.matching.map(u128::from))
        .sum()
}

fn recommend(summary: Summary, improved: usize, worsened: usize) -> Recommendation {
    if matches!(summary, Summary::TooFewCases { .. }) {
        Recommendation::Revise
    } else if improved >= FEWEST_IMPROVED_TO_KEEP && worsened == WORSENED_TO_KEEP {
        Recommendation::Keep
    } else if improved == 0 || worsened > improved {
        Recommendation::Discard
    } else {
        Recommendation::Revise
    }
}

impl Finding {
    pub fn write(&self, state_dir: &Path) -> std::io::Result<PathBuf> {
        let folder = state_dir.join("findings");
        std::fs::create_dir_all(&folder)?;
        let path = folder.join(format!("{}.txt", self.id));
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        file.write_all(self.draft.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(&path)?;
        tracing::info!(
            name: "experiment.finding_drafted",
            experiment = %self.id,
            path = %path.display(),
            recommendation = self.recommendation.map(tracing::field::display),
            "experiment.finding_drafted"
        );
        Ok(path)
    }
}

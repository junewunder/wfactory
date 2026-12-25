use std::collections::BTreeMap;

use wf::anyhow;
use wf::{Hand, UnitId, Value, json};

use super::finished_readings;
use super::grading::titled;
use super::kept::{FORGOTTEN, Graded, Kept, KeptGrade};
use crate::intake::reading::{Grade, PARTS, Verdict};

pub const NAME: &str = "show";

struct Summary<'a> {
    readings: usize,
    invalid: BTreeMap<u32, &'a str>,
    grades: Vec<&'a Grade>,
    invalid_grades: BTreeMap<u32, &'a str>,
}

struct Counts {
    part: &'static str,
    agreed: usize,
    contradicted: usize,
    added: usize,
}

pub fn show(of: UnitId, hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let (readings, issue) = finished_readings(of, hand)?;
    let reference = readings.reference().map_err(anyhow::Error::msg)?;
    let kept = readings.kept().map_err(anyhow::Error::msg)?;
    let grades = readings.grades().map_err(anyhow::Error::msg)?;
    let summary = Summary::of(&kept, &grades);
    let title = titled(&reference, issue.number)?;
    hand.show(
        &format!("{title}\n{}", summary.human()),
        &summary.json(&title),
    )
}

impl<'a> Summary<'a> {
    fn of(kept: &'a [Kept], grades: &'a [KeptGrade]) -> Summary<'a> {
        Summary {
            readings: kept.len(),
            invalid: kept
                .iter()
                .filter_map(|kept| Some((kept.reader, kept.result.why_invalid()?)))
                .collect(),
            grades: grades
                .iter()
                .filter_map(|kept| match &kept.result {
                    Graded::Grade(grade) => Some(grade),
                    Graded::Invalid(_) => None,
                })
                .collect(),
            invalid_grades: grades
                .iter()
                .filter_map(|kept| Some((kept.reader, kept.result.why_invalid()?)))
                .collect(),
        }
    }

    fn counts(&self) -> [Counts; PARTS.len()] {
        PARTS.map(|part| {
            let count = |verdict| {
                self.grades
                    .iter()
                    .filter(|grade| grade.verdict(part) == Some(verdict))
                    .count()
            };
            Counts {
                part,
                agreed: count(Verdict::Agrees),
                contradicted: count(Verdict::Contradicts),
                added: count(Verdict::Adds),
            }
        })
    }

    fn not_graded(&self) -> usize {
        self.readings
            .saturating_sub(self.invalid.len() + self.grades.len() + self.invalid_grades.len())
    }

    fn human(&self) -> String {
        let mut lines: Vec<String> = self
            .counts()
            .iter()
            .map(|counts| {
                format!(
                    "{}: {} agreed, {} contradicted, {} added",
                    counts.part, counts.agreed, counts.contradicted, counts.added
                )
            })
            .collect();
        let mut readings = format!(
            "readings: {} graded, {} invalid",
            self.grades.len(),
            self.invalid.len()
        );
        for (count, what) in [
            (self.invalid_grades.len(), "with an invalid grade"),
            (self.not_graded(), "not graded"),
        ] {
            if count > 0 {
                readings.push_str(&format!(", {count} {what}"));
            }
        }
        let forgotten = self
            .invalid
            .values()
            .filter(|why| **why == FORGOTTEN)
            .count();
        if forgotten > 0 {
            readings.push_str(&format!(
                ". Of the invalid, {forgotten} forgotten on request"
            ));
        }
        lines.push(readings);
        lines.join("\n")
    }

    fn json(&self, title: &str) -> Value {
        let parts: Vec<Value> = self
            .counts()
            .iter()
            .map(|counts| {
                json!({
                    "part": counts.part,
                    "agreed": counts.agreed,
                    "contradicted": counts.contradicted,
                    "added": counts.added
                })
            })
            .collect();
        json!({
            "issue": title,
            "parts": parts,
            "graded": self.grades.len(),
            "invalid": self.invalid,
            "invalid_grades": self.invalid_grades,
            "not_graded": self.not_graded()
        })
    }
}

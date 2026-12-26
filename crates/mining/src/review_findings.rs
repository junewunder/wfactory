use std::cmp::Reverse;
use std::collections::BTreeSet;

use lane::FixAsked;
use serde::Serialize;
use wf::Timestamp;
use wf::report::one_line;

use crate::cost::OnceInUnit;
use crate::finding_text::{Claim, Reader};
use crate::friction::{Kind, name_of};
use crate::sent_back::{SentBackExample, one_per_unit_first};

pub const MIN_SHARE_OF_WORDS_IN_COMMON: f64 = 0.5;
pub const MIN_UNITS_TO_RECUR: usize = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReviewFinding {
    pub title: String,
    pub name: String,
    pub kind: Kind,
    pub units: usize,
    pub findings: usize,
    pub examples: Vec<SentBackExample>,
    #[serde(skip)]
    pub(crate) times: Vec<OnceInUnit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReviewFindings {
    pub units: usize,
    pub reviews: usize,
    pub findings: usize,
    pub matched_no_other_unit: usize,
    pub friction: Vec<ReviewFinding>,
}

struct Found<'a> {
    review: &'a FixAsked,
    claim: Claim,
}

struct Group<'a> {
    first: Claim,
    behind: Vec<Found<'a>>,
}

pub fn review_findings(
    asked: &[FixAsked],
    since: Option<Timestamp>,
) -> anyhow::Result<ReviewFindings> {
    let reader = Reader::new()?;
    let mut groups: Vec<Group<'_>> = Vec::new();
    for review in asked {
        for claim in reader.claims(&review.findings) {
            join(&mut groups, Found { review, claim });
        }
    }
    let in_period = |review: &FixAsked| since.is_none_or(|since| review.ended_at >= since);
    for group in &mut groups {
        group.behind.retain(|found| in_period(found.review));
    }
    let findings = groups.iter().map(|group| group.behind.len()).sum();
    let mut friction: Vec<ReviewFinding> = groups
        .iter()
        .map(ReviewFinding::of)
        .filter(|group| group.units >= MIN_UNITS_TO_RECUR)
        .collect();
    friction.sort_by_key(|group| (Reverse(group.units), Reverse(group.findings)));
    let matched: usize = friction.iter().map(|group| group.findings).sum();
    let reviews: Vec<&FixAsked> = asked.iter().filter(|review| in_period(review)).collect();
    let units: BTreeSet<_> = reviews.iter().map(|review| review.unit).collect();
    Ok(ReviewFindings {
        units: units.len(),
        reviews: reviews
            .iter()
            .filter(|review| !review.when_asked_what_else)
            .count(),
        findings,
        matched_no_other_unit: findings - matched,
        friction,
    })
}

fn join<'a>(groups: &mut Vec<Group<'a>>, found: Found<'a>) {
    let mut closest: Option<(f64, &mut Group<'a>)> = None;
    for group in groups.iter_mut() {
        let share = share_in_common(&group.first.words, &found.claim.words);
        let is_closer = closest.as_ref().is_none_or(|(most, _)| share > *most);
        if share >= MIN_SHARE_OF_WORDS_IN_COMMON && is_closer {
            closest = Some((share, group));
        }
    }
    match closest {
        Some((_, group)) => group.behind.push(found),
        None => groups.push(Group {
            first: found.claim.clone(),
            behind: vec![found],
        }),
    }
}

fn share_in_common(one: &BTreeSet<String>, other: &BTreeSet<String>) -> f64 {
    let all = one.union(other).count();
    if all == 0 {
        return 0.0;
    }
    one.intersection(other).count() as f64 / all as f64
}

impl ReviewFinding {
    fn of(group: &Group<'_>) -> ReviewFinding {
        let units: BTreeSet<_> = group.behind.iter().map(|found| found.review.unit).collect();
        ReviewFinding {
            name: name_of(Kind::ReviewFinding, &group.first.text),
            title: group.first.text.clone(),
            kind: Kind::ReviewFinding,
            units: units.len(),
            findings: group.behind.len(),
            times: group
                .behind
                .iter()
                .map(|found| OnceInUnit {
                    unit: found.review.unit.0,
                    at_micros: found.review.ended_at.as_microsecond(),
                    waited_ms: None,
                })
                .collect(),
            examples: one_per_unit_first(&group.behind, |found| found.review.unit)
                .into_iter()
                .map(|found| SentBackExample {
                    unit_title: found.review.unit_title.clone(),
                    unit: found.review.unit.0,
                    attempt: found.review.attempt,
                    step: found.review.step,
                    ended_at: found.review.ended_at,
                    line: Some(found.claim.line.clone()),
                })
                .collect(),
        }
    }

    pub fn human(&self) -> String {
        let mut lines = vec![
            format!("{} ({})", self.title, self.name),
            format!("units: {}, findings: {}", self.units, self.findings),
            String::from("examples:"),
        ];
        lines.extend(self.examples.iter().map(SentBackExample::human));
        lines.join("\n")
    }
}

impl ReviewFindings {
    pub fn named(&self, name: &str) -> Option<&ReviewFinding> {
        self.friction.iter().find(|group| group.name == name)
    }

    pub fn human(&self) -> String {
        if self.reviews == 0 {
            return String::from("no review asked for a fix in this period");
        }
        let recurring = if self.friction.is_empty() {
            String::from("no finding recurs across units")
        } else {
            let mut rows = vec![["UNITS", "FINDINGS", "TITLE", "NAME"].map(String::from)];
            rows.extend(self.friction.iter().map(|group| {
                [
                    group.units.to_string(),
                    group.findings.to_string(),
                    one_line(&group.title),
                    group.name.clone(),
                ]
            }));
            wf::table(&rows)
        };
        format!(
            "reviews that asked for a fix: {}, units: {}\n{}\n{} of {} findings matched no other unit's",
            self.reviews,
            self.units,
            recurring.trim_end(),
            self.matched_no_other_unit,
            self.findings
        )
    }
}

use std::sync::Arc;

use crate::findings::{Finding, FindingKind, Sorted, as_one_list, sorted_in_a_later_review};
use crate::journal::InFlight;
use crate::review::{ReviewRecord, Reviewed};
use crate::session::Worked;
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop};

pub(crate) const FIRST_ROUND: u32 = 1;
const NOTHING_HOLDS_IT_BACK: &str = "Nothing this review found holds the change back. It set aside what was there already when an earlier review looked:";

pub enum FurtherFindings {
    Filed(String),
    KeptLocal(String),
}

type FileFn = dyn Fn(&[String], &Workspace) -> Result<FurtherFindings, String> + Send + Sync;

#[derive(Clone)]
pub(crate) struct FilesFurther {
    name: &'static str,
    file: Arc<FileFn>,
}

#[derive(Debug, Default)]
struct SetAside {
    filed: usize,
    with_the_last_pass: Vec<String>,
}

impl Cx<'_> {
    pub fn file_further_findings(
        &mut self,
        name: &'static str,
        file: impl Fn(&[String], &Workspace) -> Result<String, String> + Send + Sync + 'static,
    ) {
        self.file_or_keep_further_findings(name, move |findings, tree| {
            file(findings, tree).map(FurtherFindings::Filed)
        });
    }

    pub fn file_or_keep_further_findings(
        &mut self,
        name: &'static str,
        file: impl Fn(&[String], &Workspace) -> Result<FurtherFindings, String> + Send + Sync + 'static,
    ) {
        self.files_further = Some(FilesFurther {
            name,
            file: Arc::new(file),
        });
    }

    pub(crate) fn sorted_review(
        &self,
        reviewed: Reviewed,
        worked: &Worked,
        round: Option<u32>,
        in_flight: InFlight,
    ) -> Result<ReviewRecord, Error> {
        let round = match round {
            Some(round) => round,
            None => self.review_round(in_flight.seq)?,
        };
        let findings = worked
            .submitted
            .as_ref()
            .map_or(&[][..], |submitted| &submitted.findings);
        let (reviewed, set_aside) = match reviewed {
            Reviewed::Fix { findings: whole } if !findings.is_empty() => {
                let sorted = self.sorted(findings, round, in_flight.seq)?;
                self.log_sorted(findings, &sorted, round, in_flight.effect);
                let reviewed = if sorted.set_aside.is_empty() {
                    Reviewed::Fix { findings: whole }
                } else if sorted.held_back_for.is_empty() {
                    Reviewed::Pass {
                        report: format!("{NOTHING_HOLDS_IT_BACK}\n\n{whole}"),
                    }
                } else {
                    Reviewed::Fix {
                        findings: as_one_list(sorted.held_back_for.iter().map(String::as_str)),
                    }
                };
                (reviewed, sorted.set_aside)
            }
            reviewed => (reviewed, Vec::new()),
        };
        Ok(ReviewRecord {
            round: Some(round),
            set_aside,
            ..ReviewRecord::of_a_reviewer(reviewed, worked)
        })
    }

    fn review_round(&self, seq: u32) -> Result<u32, Error> {
        let looked = self
            .reviews_of_this_try(seq)?
            .iter()
            .filter(|review| {
                review.record.what_else.is_none()
                    && !matches!(review.record.reviewed, Reviewed::NoVerdict { .. })
            })
            .count();
        Ok(FIRST_ROUND + looked as u32)
    }

    fn sorted(&self, findings: &[Finding], round: u32, seq: u32) -> Result<Sorted, Error> {
        if self.files_further.is_none() || round == FIRST_ROUND {
            return Ok(Sorted {
                held_back_for: findings.iter().map(|one| one.finding.clone()).collect(),
                set_aside: Vec::new(),
            });
        }
        let asked_earlier: Vec<String> = self
            .reviews_of_this_try(seq)?
            .into_iter()
            .filter_map(|review| match review.record.reviewed {
                Reviewed::Fix { findings } => Some(findings),
                Reviewed::Pass { .. }
                | Reviewed::AnotherApproach { .. }
                | Reviewed::NoVerdict { .. } => None,
            })
            .collect();
        Ok(sorted_in_a_later_review(findings, &asked_earlier))
    }

    fn log_sorted(&self, findings: &[Finding], sorted: &Sorted, round: u32, effect: i64) {
        let of = |kind| findings.iter().filter(|one| one.kind == kind).count();
        tracing::info!(
            name: "review.sorted",
            unit = self.unit.id.0,
            attempt = self.attempt,
            effect,
            round,
            new = of(FindingKind::New),
            asked_for = of(FindingKind::AskedFor),
            further = of(FindingKind::Further),
            asked_before = findings.iter().filter(|one| one.asked_before).count(),
            held_back_for = sorted.held_back_for.len(),
            set_aside = sorted.set_aside.len(),
            "review.sorted"
        );
    }

    fn set_aside(&self) -> Result<SetAside, Error> {
        let mut found = SetAside::default();
        let mut waiting: Vec<String> = Vec::new();
        for review in self.ended_reviews(self.next_seq)? {
            for finding in review.record.set_aside {
                if !waiting.contains(&finding) {
                    waiting.push(finding);
                }
            }
            match review.record.reviewed {
                Reviewed::Pass { .. } => {
                    found.filed += waiting.len();
                    found.with_the_last_pass = std::mem::take(&mut waiting);
                }
                Reviewed::AnotherApproach { .. } => waiting.clear(),
                Reviewed::Fix { .. } | Reviewed::NoVerdict { .. } => {}
            }
        }
        Ok(found)
    }

    pub(crate) fn further_findings_filed(&self) -> Result<usize, Error> {
        Ok(self.set_aside()?.filed)
    }

    pub(crate) fn file_what_was_set_aside(&mut self, workspace: &Workspace) -> Result<(), Stop> {
        let Some(FilesFurther { name, file }) = self.files_further.clone() else {
            return Ok(());
        };
        let findings = self.set_aside()?.with_the_last_pass;
        if findings.is_empty() {
            return Ok(());
        }
        let (unit, attempt) = (self.unit.id.0, self.attempt);
        self.gather(workspace, name, |tree| {
            let filed = match file(&findings, tree)? {
                FurtherFindings::Filed(filed) => filed,
                FurtherFindings::KeptLocal(why) => return Ok(why),
            };
            tracing::info!(
                name: "review.further_filed",
                unit,
                attempt,
                findings = findings.len(),
                filed,
                "review.further_filed"
            );
            Ok::<_, String>(filed)
        })?;
        Ok(())
    }
}

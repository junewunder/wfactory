use serde::{Deserialize, Serialize};
use tracker::{CheckVerdict, Tracker};

use crate::check::{Check, Findings, Judged, RunCheck};
use crate::land::Refusal;
use crate::session::Candidate;
use crate::{Cx, Error, Stop};

#[derive(Serialize)]
struct AtBaseInput<'a> {
    check: &'a str,
    command: &'a [String],
    commit: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "at_base", rename_all = "snake_case")]
enum AtBase {
    Pass,
    Fail,
    Unknown,
}

impl Cx<'_> {
    pub(crate) fn blame(
        &mut self,
        findings: Findings,
        checks: &[Check],
        base: &str,
    ) -> Result<Refusal, Stop> {
        let Some(run) = run_check_named(checks, &findings.check) else {
            return Ok(Refusal::Failed(findings));
        };
        let input = AtBaseInput {
            check: &run.name,
            command: &run.command,
            commit: base,
        };
        let known: AtBase = self.step("at_base", &input, |cx, _| Ok(cx.verdict_at(run, base)?))?;
        let judged = match known {
            AtBase::Pass => Judged::Pass,
            AtBase::Fail => Judged::Fail {
                exit: None,
                why: String::new(),
            },
            AtBase::Unknown => {
                let workspace = self.base_workspace(base)?;
                self.check_by_running(&workspace, &Candidate::of(base.to_owned()), run)?
                    .judged
            }
        };
        Ok(match judged {
            Judged::Pass => Refusal::Failed(findings),
            Judged::Fail { .. } => Refusal::BranchBroken {
                base: base.to_owned(),
                findings,
            },
            Judged::NoVerdict { why } => Refusal::NoVerdict {
                check: findings.check,
                why: format!(
                    "it failed on the work, and at the branch's tip {base} it gave no verdict: {why}"
                ),
            },
        })
    }

    fn verdict_at(&mut self, run: &RunCheck, commit: &str) -> Result<AtBase, Error> {
        let verdict = Tracker::new(&mut *self.store).verdict_at(&run.name, &run.command, commit)?;
        Ok(match verdict {
            Some(CheckVerdict::Pass) => AtBase::Pass,
            Some(CheckVerdict::Fail) => AtBase::Fail,
            None => AtBase::Unknown,
        })
    }
}

fn run_check_named<'c>(checks: &'c [Check], name: &str) -> Option<&'c RunCheck> {
    checks.iter().find_map(|check| match check {
        Check::Run(run) if run.name == name => Some(run),
        _ => None,
    })
}

use serde::{Deserialize, Serialize};
use tracker::{AT_BASE_STEP, CheckVerdict, CommitTree, Tracker};

use crate::check::{Check, Findings, Judged, RunCheck};
use crate::keyed::Keyed;
use crate::land::Refusal;
use crate::session::Candidate;
use crate::workspace::{hold_trees, remove_work_tree};
use crate::{Cx, Error, Stop};

#[derive(Serialize)]
struct AtBaseInput<'a> {
    check: &'a str,
    command: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    reads: Option<&'a [String]>,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    sees: &'a [String],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    uses: Vec<String>,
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
            reads: run.keyed.as_ref().map(Keyed::patterns),
            sees: run.keyed.as_ref().map_or(&[], Keyed::seen),
            uses: run.keyed.as_ref().map_or_else(Vec::new, Keyed::used_names),
            commit: base,
        };
        let known: AtBase =
            self.step(AT_BASE_STEP, &input, |cx, _| Ok(cx.verdict_at(run, base)?))?;
        let judged = match known {
            AtBase::Pass => Judged::Pass,
            AtBase::Fail => Judged::Fail {
                exit: None,
                why: String::new(),
            },
            AtBase::Unknown if let Some(keyed) = &run.keyed => {
                self.check_in_own_tree(&Candidate::of(base.to_owned()), run, keyed)?
                    .judged
            }
            AtBase::Unknown => {
                let workspace = self.base_workspace(base)?;
                let judged = self
                    .check_by_running(&workspace, &Candidate::of(base.to_owned()), run)?
                    .judged;
                self.remove_base_tree(&workspace.path);
                judged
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
        let verdict = match &run.keyed {
            Some(keyed) => {
                let key = self
                    .key_at(crate::keyed::KeyOf::Check, &run.command, keyed, commit)?
                    .key;
                Tracker::new(&mut *self.store).verdict_under(&key)?
            }
            None => {
                let tree = self.tree_of(commit)?;
                let at = CommitTree {
                    commit,
                    tree: &tree,
                };
                Tracker::new(&mut *self.store).verdict_at(
                    &run.name,
                    &run.command,
                    at,
                    Some(self.unit.id),
                )?
            }
        };
        Ok(match verdict {
            Some(CheckVerdict::Pass) => AtBase::Pass,
            Some(CheckVerdict::Fail) => AtBase::Fail,
            None => AtBase::Unknown,
        })
    }
}

impl Cx<'_> {
    pub(crate) fn remove_base_tree(&self, path: &std::path::Path) {
        if self.previewing {
            return;
        }
        let removed = hold_trees(self.state_dir)
            .and_then(|trees| remove_work_tree(&trees, &self.git(), &self.repo.root, path));
        if let Err(error) = removed {
            tracing::warn!(
                name: "landing.work_tree_kept",
                unit = self.unit.id.0,
                path = %path.display(),
                why = %error,
                "landing.work_tree_kept"
            );
        }
    }
}

fn run_check_named<'c>(checks: &'c [Check], name: &str) -> Option<&'c RunCheck> {
    checks.iter().find_map(|check| match check {
        Check::Run(run) if run.name == name => Some(run),
        _ => None,
    })
}

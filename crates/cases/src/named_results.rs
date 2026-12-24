use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufReader, Seek};

use anyhow::{Context, ensure};
use lane::NamePattern;
use serde::{Deserialize, Serialize};
use wf::Judged;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NamedResults {
    names: BTreeSet<String>,
    passed: NamePattern,
    failed: NamePattern,
}

#[derive(Debug)]
pub(crate) struct ReportedAtBase {
    pub(crate) failed: Vec<String>,
    pub(crate) never: Vec<String>,
}

impl NamedResults {
    pub(crate) fn none_named_yet(passed: NamePattern, failed: NamePattern) -> NamedResults {
        NamedResults {
            names: BTreeSet::new(),
            passed,
            failed,
        }
    }

    pub(crate) fn name_all_passed_in(&mut self, output: &mut File) -> anyhow::Result<()> {
        self.names = reported(&self.passed, output)?;
        Ok(())
    }

    pub(crate) fn passed(&self) -> &NamePattern {
        &self.passed
    }

    pub(crate) fn names(&self) -> &BTreeSet<String> {
        &self.names
    }

    pub(crate) fn failed(&self) -> &NamePattern {
        &self.failed
    }

    pub(crate) fn keep_only_reported_in(
        &mut self,
        output: &mut File,
    ) -> anyhow::Result<ReportedAtBase> {
        let passed = reported(&self.passed, output)?;
        let failed = reported(&self.failed, output)?;
        let (kept, never): (BTreeSet<_>, BTreeSet<_>) = std::mem::take(&mut self.names)
            .into_iter()
            .partition(|name| passed.contains(name) || failed.contains(name));
        let failed = kept.intersection(&failed).cloned().collect();
        self.names = kept;
        Ok(ReportedAtBase {
            failed,
            never: never.into_iter().collect(),
        })
    }

    pub(crate) fn refuse_no_names(&self) -> anyhow::Result<()> {
        ensure!(
            !self.names.is_empty(),
            "its sealed_check.results has no names, so exit 0 would pass whatever ran: name the results a pass must show, or remove the table"
        );
        Ok(())
    }

    pub(crate) fn judge_exit_0(&self, output: &mut File) -> anyhow::Result<Judged> {
        let failed = reported(&self.failed, output)?;
        let failed = listed(self.names.intersection(&failed));
        if !failed.is_empty() {
            return Ok(Judged::Fail {
                exit: Some(0),
                why: format!("exit 0, but its output reports as failed: {failed}"),
            });
        }
        let passed = reported(&self.passed, output)?;
        let missing = listed(self.names.difference(&passed));
        if !missing.is_empty() {
            return Ok(Judged::NoVerdict {
                why: format!(
                    "exit 0, but its output never reports as passed: {missing}. Either the candidate kept them from running, or sealed_check.results.passed does not match how the command reports them"
                ),
            });
        }
        Ok(Judged::Pass)
    }
}

fn reported(pattern: &NamePattern, output: &mut File) -> anyhow::Result<BTreeSet<String>> {
    output
        .rewind()
        .and_then(|()| pattern.named_in(BufReader::new(output)))
        .context("cannot read the command's output back")
}

fn listed<'a>(names: impl Iterator<Item = &'a String>) -> String {
    names.map(String::as_str).collect::<Vec<_>>().join(", ")
}

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Deserialize;
use wf::anyhow::Result;
use wf::{Gh, UnitId};

use super::CheckedSplit;
use crate::intake::issues::{Filed, Issues};
use crate::intake::voice::Named;

#[derive(Deserialize)]
struct Linked {
    id: u64,
}

impl CheckedSplit {
    pub fn file(&self, gh: &Gh, root: &Path, unit: UnitId) -> Result<Vec<String>> {
        let split = self.split.issue.number;
        let issues = Issues {
            gh,
            root,
            repo: &self.split.issue.repo,
        };
        let mut already = issues.pieces_of(split)?;
        let mut filed = BTreeMap::new();
        for piece in self.render() {
            let issue = match already.remove(&mark_of(&piece.key, split)) {
                Some(issue) => issue,
                None => issues.propose(
                    &piece.title,
                    &piece.body,
                    &[],
                    unit,
                    Named::Piece(&mark_of(&piece.key, split)),
                )?,
            };
            filed.insert(piece.key, issue);
        }
        let mut under = issues.linked(&sub_issues(split))?;
        for piece in &self.split.pieces {
            let issue = &filed[&piece.key];
            if under.insert(issue.id) {
                issues.link(&sub_issues(split), "sub_issue_id", issue)?;
            }
        }
        for piece in &self.split.pieces {
            if piece.needs.is_empty() {
                continue;
            }
            let blockers = blocked_by(filed[&piece.key].number);
            let mut blocking = issues.linked(&blockers)?;
            for need in &piece.needs {
                let needed = &filed[need];
                if blocking.insert(needed.id) {
                    issues.link(&blockers, "issue_id", needed)?;
                }
            }
        }
        Ok(self
            .split
            .pieces
            .iter()
            .map(|piece| filed[&piece.key].shown())
            .collect())
    }
}

impl Issues<'_> {
    fn pieces_of(&self, split: u64) -> Result<BTreeMap<String, Filed>> {
        let of_the_split = mark_of("", split);
        let mut pieces = BTreeMap::new();
        for (mark, issue) in
            self.filed_as("issues?state=all&per_page=100", |named| match named {
                Named::Piece(mark) if mark.ends_with(&of_the_split) => Some(mark.to_owned()),
                _ => None,
            })?
        {
            pieces.entry(mark).or_insert(issue);
        }
        Ok(pieces)
    }

    fn linked(&self, links: &str) -> Result<BTreeSet<u64>> {
        Ok(self
            .listed::<Linked>(&format!("{links}?per_page=100"))?
            .into_iter()
            .map(|issue| issue.id)
            .collect())
    }

    fn link(&self, links: &str, field: &str, issue: &Filed) -> Result<()> {
        self.gh.run(
            self.root,
            &[
                "api",
                "--silent",
                "-X",
                "POST",
                &self.path(links),
                "-F",
                &format!("{field}={}", issue.id),
            ],
        )?;
        tracing::info!(
            name: "issue.linked",
            repo = self.repo,
            links,
            number = issue.number,
            "issue.linked"
        );
        Ok(())
    }
}

fn mark_of(key: &str, split: u64) -> String {
    format!("{key} of #{split}")
}

fn sub_issues(number: u64) -> String {
    format!("issues/{number}/sub_issues")
}

fn blocked_by(number: u64) -> String {
    format!("issues/{number}/dependencies/blocked_by")
}

#[cfg(test)]
mod tests;

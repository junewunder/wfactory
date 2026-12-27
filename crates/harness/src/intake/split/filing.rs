use std::collections::BTreeMap;
use std::path::Path;

use wf::anyhow::Result;
use wf::{Gh, UnitId};

use super::CheckedSplit;
use crate::READY;
use crate::intake::issues::{Filed, Issues, Writer};
use crate::intake::voice::Named;

impl CheckedSplit {
    pub fn file(
        &self,
        gh: &Gh,
        root: &Path,
        state_dir: &Path,
        unit: UnitId,
    ) -> Result<Vec<String>> {
        let split = self.split.issue.number;
        let issues = Issues {
            gh,
            root,
            repo: &self.split.issue.repo,
        }
        .writing(
            lane::issue_comments::Filing::Automatic,
            state_dir,
            &self.split,
        )?;
        let mut already = pieces_of(&issues, split)?;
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
        let mut under = issues.under(split)?;
        for piece in &self.split.pieces {
            let issue = &filed[&piece.key];
            if under.insert(issue.id) {
                issues.link_under(split, issue)?;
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
        self.approve_what_can_start(&issues, &filed)?;
        Ok(self
            .split
            .pieces
            .iter()
            .map(|piece| filed[&piece.key].shown())
            .collect())
    }

    fn approve_what_can_start(
        &self,
        issues: &Writer<'_>,
        filed: &BTreeMap<String, Filed>,
    ) -> Result<()> {
        let mut never_approved = Vec::new();
        for piece in &self.split.pieces {
            let issue = &filed[&piece.key];
            if piece.question.is_none() && !issues.ever_labelled(issue, READY)? {
                never_approved.push(issue);
            }
        }
        if never_approved.is_empty() || !is_approved_now(issues, self.split.issue.number)? {
            return Ok(());
        }
        for issue in never_approved {
            issues.label(issue, READY)?;
        }
        Ok(())
    }
}

fn is_approved_now(issues: &Issues<'_>, number: u64) -> Result<bool> {
    match wf::Issues::new(issues.gh, issues.root, issues.repo).view(number) {
        Ok(issue) => Ok(crate::QUEUE.admits(&issue)),
        Err(lane::Error::IssueByOthers { .. }) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn pieces_of(issues: &Issues<'_>, split: u64) -> Result<BTreeMap<String, Filed>> {
    let of_the_split = mark_of("", split);
    let mut pieces = BTreeMap::new();
    for (mark, issue) in issues.filed_as("issues?state=all&per_page=100", |named| match named {
        Named::Piece(mark) if mark.ends_with(&of_the_split) => Some(mark.to_owned()),
        _ => None,
    })? {
        pieces.entry(mark).or_insert(issue);
    }
    Ok(pieces)
}

fn mark_of(key: &str, split: u64) -> String {
    format!("{key} of #{split}")
}

fn blocked_by(number: u64) -> String {
    format!("issues/{number}/dependencies/blocked_by")
}

#[cfg(test)]
mod tests;

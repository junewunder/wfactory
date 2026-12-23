use std::collections::BTreeMap;
use std::path::Path;

use wf::anyhow::Result;
use wf::{Gh, UnitId};

use super::{CheckedSplit, PieceIssue};
use crate::intake::voice::{marked_as_piece, piece_marked};
use crate::propose::PROPOSED;
use crate::repo_issues::{Filed, RepoIssues};

impl CheckedSplit {
    pub fn file(&self, gh: &Gh, root: &Path, unit: UnitId) -> Result<Vec<String>> {
        let split = self.split.issue.number;
        let issues = RepoIssues {
            gh,
            root,
            repo: &self.split.issue.repo,
        };
        let mut already = pieces_of(&issues, split)?;
        let mut filed = BTreeMap::new();
        for piece in self.render() {
            let issue = match already.remove(&mark_of(&piece.key, split)) {
                Some(issue) => issue,
                None => create(&issues, &piece, split, unit)?,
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
        Ok(self
            .split
            .pieces
            .iter()
            .map(|piece| filed[&piece.key].named())
            .collect())
    }
}

fn pieces_of(issues: &RepoIssues<'_>, split: u64) -> Result<BTreeMap<String, Filed>> {
    let of_the_split = mark_of("", split);
    let claimed: Vec<(String, Filed)> = issues
        .listed::<Filed>("issues?state=all&per_page=100")?
        .into_iter()
        .filter(|issue| issue.pull_request.is_none())
        .filter_map(|issue| {
            let mark = piece_marked(issue.body.as_deref()?)?.to_owned();
            mark.ends_with(&of_the_split).then_some((mark, issue))
        })
        .collect();
    let ids: Vec<&str> = claimed
        .iter()
        .map(|(_, issue)| issue.node_id.as_str())
        .collect();
    let trusted = issues.gh.trusted(issues.root, &ids)?;
    let mut pieces: BTreeMap<String, Filed> = BTreeMap::new();
    for (mark, issue) in claimed {
        let first = pieces
            .get(&mark)
            .is_none_or(|other| issue.number < other.number);
        if first && trusted.text(&issue.node_id) {
            pieces.insert(mark, issue);
        }
    }
    Ok(pieces)
}

fn create(issues: &RepoIssues<'_>, piece: &PieceIssue, split: u64, unit: UnitId) -> Result<Filed> {
    let body = marked_as_piece(&piece.body, unit, &mark_of(&piece.key, split));
    let issue = issues.create(&piece.title, &body, &[PROPOSED])?;
    tracing::info!(
        name: "issue.proposed",
        repo = issues.repo,
        number = issue.number,
        piece = piece.key,
        split,
        unit = unit.0,
        "issue.proposed"
    );
    Ok(issue)
}

fn mark_of(key: &str, split: u64) -> String {
    format!("{key} of #{split}")
}

fn blocked_by(number: u64) -> String {
    format!("issues/{number}/dependencies/blocked_by")
}

#[cfg(test)]
mod tests;

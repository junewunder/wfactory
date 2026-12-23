use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Deserialize;
use serde::de::{DeserializeOwned, IgnoredAny};
use wf::anyhow::{Context, Result};
use wf::{Gh, UnitId};

use super::{CheckedSplit, PieceIssue};
use crate::intake::voice::{marked_as_piece, piece_marked};
use crate::propose::PROPOSED;

#[derive(Debug, Deserialize)]
struct Filed {
    id: u64,
    node_id: String,
    number: u64,
    title: String,
    body: Option<String>,
    pull_request: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct Linked {
    id: u64,
}

struct Issues<'a> {
    gh: &'a Gh,
    root: &'a Path,
    repo: &'a str,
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
                None => issues.create(&piece, split, unit)?,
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
            .map(|piece| {
                let issue = &filed[&piece.key];
                format!("{} (#{})", issue.title, issue.number)
            })
            .collect())
    }
}

impl Issues<'_> {
    fn pieces_of(&self, split: u64) -> Result<BTreeMap<String, Filed>> {
        let of_the_split = mark_of("", split);
        let claimed: Vec<(String, Filed)> = self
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
        let trusted = self.gh.trusted(self.root, &ids)?;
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

    fn create(&self, piece: &PieceIssue, split: u64, unit: UnitId) -> Result<Filed> {
        let body = marked_as_piece(&piece.body, unit, &mark_of(&piece.key, split));
        let answer = self.gh.run(
            self.root,
            &[
                "api",
                "-X",
                "POST",
                &self.path("issues"),
                "-f",
                &format!("title={}", piece.title),
                "-f",
                &format!("body={body}"),
                "-f",
                &format!("labels[]={PROPOSED}"),
            ],
        )?;
        let issue: Filed = serde_json::from_str(&answer)
            .context("gh's answer to filing a piece is not the issue it made")?;
        tracing::info!(
            name: "issue.proposed",
            repo = self.repo,
            number = issue.number,
            piece = piece.key,
            split,
            unit = unit.0,
            "issue.proposed"
        );
        Ok(issue)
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

    fn listed<T: DeserializeOwned>(&self, asked: &str) -> Result<Vec<T>> {
        let answer = self
            .gh
            .run(self.root, &["api", "--paginate", &self.path(asked)])?;
        let pages: Vec<Vec<T>> = serde_json::Deserializer::from_str(&answer)
            .into_iter()
            .collect::<Result<_, _>>()
            .with_context(|| format!("gh's answer to {asked} is not pages of issues"))?;
        Ok(pages.into_iter().flatten().collect())
    }

    fn path(&self, rest: &str) -> String {
        format!("repos/{}/{rest}", self.repo)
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

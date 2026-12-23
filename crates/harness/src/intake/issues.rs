use std::path::Path;

use serde::Deserialize;
use serde::de::{DeserializeOwned, IgnoredAny};
use wf::anyhow::{Context, Result};
use wf::{Gh, UnitId};

use super::voice::{Named, marked, marked_as, named_in_mark};
use crate::propose::PROPOSED;

#[derive(Debug, Deserialize)]
pub struct Filed {
    pub id: u64,
    node_id: String,
    pub number: u64,
    title: String,
    body: Option<String>,
    pull_request: Option<IgnoredAny>,
}

pub struct Issues<'a> {
    pub gh: &'a Gh,
    pub root: &'a Path,
    pub repo: &'a str,
}

impl Filed {
    pub fn shown(&self) -> String {
        format!("{} (#{})", self.title, self.number)
    }
}

impl Issues<'_> {
    pub fn filed_as<M>(
        &self,
        asked: &str,
        wanted: impl Fn(Named<'_>) -> Option<M>,
    ) -> Result<Vec<(M, Filed)>> {
        let mut claimed: Vec<(M, Filed)> = self
            .listed::<Filed>(asked)?
            .into_iter()
            .filter(|issue| issue.pull_request.is_none())
            .filter_map(|issue| {
                let named = wanted(named_in_mark(issue.body.as_deref()?)?)?;
                Some((named, issue))
            })
            .collect();
        let ids: Vec<&str> = claimed
            .iter()
            .map(|(_, issue)| issue.node_id.as_str())
            .collect();
        let trusted = self.gh.trusted(self.root, &ids)?;
        claimed.retain(|(_, issue)| trusted.text(&issue.node_id));
        claimed.sort_by_key(|(_, issue)| issue.number);
        Ok(claimed)
    }

    pub fn propose(
        &self,
        title: &str,
        body: &str,
        more_labels: &[&str],
        unit: UnitId,
        named: Named<'_>,
    ) -> Result<Filed> {
        let path = self.path("issues");
        let title = format!("title={title}");
        let body = format!("body={}", marked_as(body, unit, named));
        let labels: Vec<String> = std::iter::once(&PROPOSED)
            .chain(more_labels)
            .map(|label| format!("labels[]={label}"))
            .collect();
        let mut args = vec!["api", "-X", "POST", &path, "-f", &title, "-f", &body];
        args.extend(labels.iter().flat_map(|label| ["-f", label.as_str()]));
        let answer = self.gh.run(self.root, &args)?;
        let issue: Filed = serde_json::from_str(&answer)
            .context("gh's answer to filing an issue is not the issue it made")?;
        tracing::info!(
            name: "issue.proposed",
            repo = self.repo,
            number = issue.number,
            source_key = %named,
            unit = unit.0,
            "issue.proposed"
        );
        Ok(issue)
    }

    pub fn comment(&self, issue: &Filed, text: &str, unit: UnitId) -> Result<()> {
        self.gh.run(
            self.root,
            &[
                "api",
                "--silent",
                "-X",
                "POST",
                &self.path(&format!("issues/{}/comments", issue.number)),
                "-f",
                &format!("body={}", marked(text, unit)),
            ],
        )?;
        tracing::info!(
            name: "issue.commented",
            repo = self.repo,
            number = issue.number,
            unit = unit.0,
            "issue.commented"
        );
        Ok(())
    }

    pub fn listed<T: DeserializeOwned>(&self, asked: &str) -> Result<Vec<T>> {
        let answer = self
            .gh
            .run(self.root, &["api", "--paginate", &self.path(asked)])?;
        let pages: Vec<Vec<T>> = serde_json::Deserializer::from_str(&answer)
            .into_iter()
            .collect::<Result<_, _>>()
            .with_context(|| format!("gh's answer to {asked} is not pages of issues"))?;
        Ok(pages.into_iter().flatten().collect())
    }

    pub fn path(&self, rest: &str) -> String {
        format!("repos/{}/{rest}", self.repo)
    }
}

#[cfg(test)]
pub mod fake;

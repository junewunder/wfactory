#[cfg(test)]
pub mod fake;

use std::collections::BTreeSet;
use std::path::Path;

use serde::Deserialize;
use serde::de::{DeserializeOwned, IgnoredAny};
use wf::Gh;
use wf::anyhow::{Context, Result};

#[derive(Debug, Deserialize)]
pub struct Filed {
    pub id: u64,
    pub node_id: String,
    pub number: u64,
    pub title: String,
    pub body: Option<String>,
    pub pull_request: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct Linked {
    id: u64,
}

pub struct RepoIssues<'a> {
    pub gh: &'a Gh,
    pub root: &'a Path,
    pub repo: &'a str,
}

impl Filed {
    pub fn named(&self) -> String {
        format!("{} (#{})", self.title, self.number)
    }
}

impl RepoIssues<'_> {
    pub fn create(&self, title: &str, body: &str, labels: &[&str]) -> Result<Filed> {
        let path = self.path("issues");
        let mut fields = vec![format!("title={title}"), format!("body={body}")];
        fields.extend(labels.iter().map(|label| format!("labels[]={label}")));
        let mut args = vec!["api", "-X", "POST", &path];
        for field in &fields {
            args.extend(["-f", field]);
        }
        let answer = self.gh.run(self.root, &args)?;
        serde_json::from_str(&answer)
            .context("gh's answer to filing an issue is not the issue it made")
    }

    pub fn read(&self, number: u64) -> Result<Filed> {
        let answer = self
            .gh
            .run(self.root, &["api", &self.path(&format!("issues/{number}"))])?;
        serde_json::from_str(&answer)
            .with_context(|| format!("gh's answer about #{number} is not an issue"))
    }

    pub fn linked(&self, links: &str) -> Result<BTreeSet<u64>> {
        Ok(self
            .listed::<Linked>(&format!("{links}?per_page=100"))?
            .into_iter()
            .map(|issue| issue.id)
            .collect())
    }

    pub fn link(&self, links: &str, field: &str, issue: &Filed) -> Result<()> {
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

    pub fn link_under(&self, parent: u64, issue: &Filed) -> Result<()> {
        self.link(&sub_issues(parent), "sub_issue_id", issue)
    }

    pub fn under(&self, parent: u64) -> Result<BTreeSet<u64>> {
        self.linked(&sub_issues(parent))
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

    fn path(&self, rest: &str) -> String {
        format!("repos/{}/{rest}", self.repo)
    }
}

fn sub_issues(number: u64) -> String {
    format!("issues/{number}/sub_issues")
}

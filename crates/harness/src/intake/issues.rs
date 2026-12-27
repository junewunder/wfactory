use std::collections::BTreeSet;
use std::path::Path;

use lane::issue_comments::Filing;
use serde::Deserialize;
use serde::de::{DeserializeOwned, IgnoredAny};
use wf::anyhow::{Context, Result};
use wf::{Gh, UnitId};

use super::voice::{Named, marked, marked_as, named_in_mark};

#[derive(Debug, Deserialize)]
pub struct Filed {
    pub id: u64,
    node_id: String,
    pub number: u64,
    pub title: String,
    body: Option<String>,
    pub pull_request: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct Linked {
    id: u64,
}

#[derive(Deserialize)]
struct Event {
    event: String,
    label: Option<Label>,
}

#[derive(Deserialize)]
struct Label {
    name: String,
}

#[derive(Clone, Copy)]
pub struct Issues<'a> {
    pub gh: &'a Gh,
    pub root: &'a Path,
    pub repo: &'a str,
}

impl Filed {
    pub fn shown(&self) -> String {
        format!("{} (#{})", self.title, self.number)
    }

    pub fn is_exactly(&self, title: &str, body: &str) -> bool {
        self.title == title && self.body.as_deref() == Some(body)
    }

    pub fn says(&self, words: &str) -> bool {
        let one_line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let body = self.body.as_deref().unwrap_or_default();
        one_line(body).contains(&one_line(words))
    }
}

pub struct Writer<'a> {
    issues: Issues<'a>,
    role: lane::AccountRole,
}

impl<'a> std::ops::Deref for Writer<'a> {
    type Target = Issues<'a>;

    fn deref(&self) -> &Self::Target {
        &self.issues
    }
}

impl<'a> Issues<'a> {
    pub fn writing(
        self,
        filing: Filing,
        state_dir: &Path,
        draft: &impl serde::Serialize,
    ) -> Result<Writer<'a>, lane::Error> {
        let role = filing.authorize(self.gh, self.root, self.repo, state_dir, draft)?;
        Ok(Writer { issues: self, role })
    }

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
        let texts = claimed
            .iter()
            .map(|(_, issue)| (issue.number, issue.node_id.as_str()));
        let trusted = self.gh.trusted_among(self.root, "issue", texts)?;
        claimed.retain(|(_, issue)| trusted.text(&issue.node_id));
        claimed.sort_by_key(|(_, issue)| issue.number);
        Ok(claimed)
    }

    pub fn open(&self) -> Result<Vec<Filed>> {
        let mut open: Vec<Filed> = self.listed("issues?state=open&per_page=100")?;
        open.retain(|issue| issue.pull_request.is_none());
        Ok(open)
    }

    pub fn in_the_factorys_words(&self, among: &[Filed]) -> Result<BTreeSet<u64>> {
        let texts = among
            .iter()
            .map(|issue| (issue.number, issue.node_id.as_str()));
        let trusted = self.gh.trusted_among(self.root, "issue", texts)?;
        Ok(among
            .iter()
            .filter(|issue| trusted.text(&issue.node_id))
            .map(|issue| issue.number)
            .collect())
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

    pub fn ever_labelled(&self, issue: &Filed, label: &str) -> Result<bool> {
        let events: Vec<Event> =
            self.listed(&format!("issues/{}/events?per_page=100", issue.number))?;
        Ok(events
            .into_iter()
            .any(|it| it.event == "labeled" && it.label.is_some_and(|added| added.name == label)))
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

impl Writer<'_> {
    pub fn create_draft(&self, title: &str, body: &str, label: Option<&str>) -> Result<String> {
        let mut args = vec![
            "issue", "create", "--repo", self.repo, "--title", title, "--body", body,
        ];
        if let Some(label) = label {
            if self.role.may_merge() {
                args.extend(["--label", label]);
            } else {
                use std::io::Write;
                writeln!(
                    std::io::stderr().lock(),
                    "Filing without the {label} label because write access is unconfirmed"
                )?;
            }
        }
        Ok(self.gh.run(self.root, &args)?)
    }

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

    pub fn propose(
        &self,
        title: &str,
        body: &str,
        labels: &[&str],
        unit: UnitId,
        named: Named<'_>,
    ) -> Result<Filed> {
        let issue = self.create(title, &marked_as(body, unit, named), labels)?;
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

    pub fn label(&self, issue: &Filed, label: &str) -> Result<()> {
        self.gh.run(
            self.root,
            &[
                "api",
                "--silent",
                "-X",
                "POST",
                &self.path(&format!("issues/{}/labels", issue.number)),
                "-f",
                &format!("labels[]={label}"),
            ],
        )?;
        tracing::info!(
            name: "issue.labelled",
            repo = self.repo,
            number = issue.number,
            label,
            "issue.labelled"
        );
        Ok(())
    }

    pub fn link_under(&self, parent: u64, issue: &Filed) -> Result<()> {
        self.link(&sub_issues(parent), "sub_issue_id", issue)
    }
}

fn sub_issues(number: u64) -> String {
    format!("issues/{number}/sub_issues")
}

#[cfg(test)]
pub mod fake;

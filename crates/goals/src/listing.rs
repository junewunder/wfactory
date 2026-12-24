use std::io::ErrorKind;
use std::path::Path;

use serde::{Deserialize, Serialize};
use wf::anyhow::{self, Context};
use wf::{Gh, Timestamp, Trusted};

use crate::grouped::goal_in_the_same_repo;

pub const LISTING_FILE: &str = "goals.json";
const FIELDS: &str = "id,number,title,body,state,url,parent,createdAt,closedAt";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listing {
    pub read_at: Timestamp,
    pub repo: String,
    pub limit: usize,
    pub issues: Vec<Listed>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listed {
    pub number: u64,
    pub url: String,
    pub state: String,
    pub title: Option<String>,
    pub reason: Option<String>,
    pub parent: Option<Parent>,
    pub created_at: Option<Timestamp>,
    pub closed_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Parent {
    pub number: u64,
    pub url: String,
    pub title: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawIssue {
    id: String,
    number: u64,
    title: String,
    body: String,
    state: String,
    url: String,
    #[serde(deserialize_with = "Option::deserialize")]
    parent: Option<RawParent>,
    created_at: Timestamp,
    #[serde(deserialize_with = "Option::deserialize")]
    closed_at: Option<Timestamp>,
}

#[derive(Deserialize)]
struct RawParent {
    id: String,
    number: u64,
    title: String,
    url: String,
}

pub(crate) fn write_whole(path: &Path, text: &str) -> std::io::Result<()> {
    let partial = path.with_extension(format!("{}.partial", std::process::id()));
    std::fs::write(&partial, text).and_then(|()| std::fs::rename(&partial, path))
}

pub(crate) fn read_if_kept(path: &Path) -> anyhow::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        read => read
            .map(Some)
            .with_context(|| format!("cannot read {}", path.display())),
    }
}

impl Listing {
    pub fn ask(
        gh: &Gh,
        root: &Path,
        repo: &str,
        limit: usize,
        now: Timestamp,
    ) -> anyhow::Result<Listing> {
        let answer = gh.run(
            root,
            &[
                "issue",
                "list",
                "--repo",
                repo,
                "--state",
                "all",
                "--limit",
                &limit.to_string(),
                "--json",
                FIELDS,
            ],
        )?;
        let mut json = serde_json::Deserializer::from_str(&answer);
        let raw: Vec<RawIssue> = serde_path_to_error::deserialize(&mut json)
            .context("gh's answer is not a list of issues")?;
        let texts = raw.iter().flat_map(|issue| {
            let parent = issue.parent.as_ref();
            std::iter::once((issue.number, issue.id.as_str()))
                .chain(parent.map(|parent| (parent.number, parent.id.as_str())))
        });
        let trusted = gh.trusted_among(root, "issue", texts)?;
        Ok(Listing {
            read_at: now,
            repo: repo.to_owned(),
            limit,
            issues: raw
                .into_iter()
                .map(|issue| issue.trusted_words(&trusted))
                .collect(),
        })
    }

    pub fn complete(&self) -> bool {
        self.issues.len() < self.limit
    }

    pub fn goal_of(&self, issue_url: &str) -> Option<u64> {
        let issue = self.issues.iter().find(|issue| issue.url == issue_url)?;
        let parent = issue.parent.as_ref();
        goal_in_the_same_repo(
            (issue.number, &issue.url),
            parent.map(|parent| (parent.number, parent.url.as_str())),
        )
    }

    pub fn keep(&self, state_dir: &Path) -> anyhow::Result<()> {
        let path = state_dir.join(LISTING_FILE);
        write_whole(&path, &serde_json::to_string(self)?)
            .with_context(|| format!("cannot keep the issue list in {}", path.display()))?;
        tracing::info!(
            name: "goals.refreshed",
            repo = self.repo,
            issues = self.issues.len(),
            complete = self.complete(),
            "goals.refreshed"
        );
        Ok(())
    }

    pub fn kept(state_dir: &Path) -> anyhow::Result<Option<Listing>> {
        let path = state_dir.join(LISTING_FILE);
        let Some(text) = read_if_kept(&path)? else {
            return Ok(None);
        };
        serde_json::from_slice(&text).map(Some).with_context(|| {
            format!(
                "cannot read the issue list in {}: run goals refresh to write it again",
                path.display()
            )
        })
    }
}

impl RawIssue {
    fn trusted_words(self, trusted: &Trusted) -> Listed {
        let own = trusted.text(&self.id);
        Listed {
            number: self.number,
            url: self.url,
            state: self.state.to_ascii_lowercase(),
            title: own.then_some(self.title),
            reason: own.then(|| reason_in(&self.body)).flatten(),
            parent: self.parent.map(|parent| Parent {
                number: parent.number,
                url: parent.url,
                title: trusted.text(&parent.id).then_some(parent.title),
            }),
            created_at: Some(self.created_at),
            closed_at: self.closed_at,
        }
    }
}

fn is_heading(line: &str) -> bool {
    let text = line.trim_start_matches('#');
    (1..=6).contains(&(line.len() - text.len())) && (text.is_empty() || text.starts_with(' '))
}

pub fn reason_in(body: &str) -> Option<String> {
    let apart = |line: &&str| line.is_empty() || is_heading(line);
    let lines: Vec<&str> = body
        .lines()
        .map(str::trim)
        .skip_while(apart)
        .take_while(|line| !apart(line))
        .collect();
    (!lines.is_empty()).then(|| lines.join(" "))
}

#[cfg(test)]
mod tests {
    use super::reason_in;

    #[test]
    fn the_reason_is_the_first_paragraph_without_headings_or_line_breaks() {
        for (body, reason) in [
            ("One line.\n\nMore.", Some("One line.")),
            ("Wrapped\r\nline.\r\n\r\nMore.", Some("Wrapped line.")),
            (
                "\n## Why\n\nIt breaks.\n## What\nFix it.",
                Some("It breaks."),
            ),
            ("#12 broke it.", Some("#12 broke it.")),
            ("## Only a heading\n", None),
            ("", None),
        ] {
            assert_eq!(reason_in(body).as_deref(), reason, "{body:?}");
        }
    }
}

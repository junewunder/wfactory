use std::path::Path;

use anyhow::{Context, bail};
use lane::Gh;
use serde::Deserialize;

use crate::left::Note;
use crate::reading::{List, MOST_PAGES, OfRepository, Page, asked};

const SINCE: &str = "query=query IssuesSince($owner:String!,$name:String!,$since:DateTime!,$found:String){\
    repository(owner:$owner,name:$name){issues(filterBy:{since:$since},first:100,after:$found,orderBy:{field:CREATED_AT,direction:DESC}){\
    totalCount pageInfo{hasNextPage endCursor} nodes{number url title body viewerDidAuthor}}}}";

const OPEN: &str = "query=query OpenIssues($owner:String!,$name:String!,$found:String){\
    repository(owner:$owner,name:$name){issues(states:OPEN,first:100,after:$found,orderBy:{field:CREATED_AT,direction:DESC}){\
    totalCount pageInfo{hasNextPage endCursor} nodes{number url title body viewerDidAuthor}}}}";

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Issue {
    pub number: u64,
    pub url: String,
    pub title: String,
    body: String,
    viewer_did_author: bool,
}

#[derive(Deserialize)]
struct Listed {
    issues: Page<Issue>,
}

#[derive(Deserialize)]
pub struct Created {
    pub number: u64,
    pub html_url: String,
}

fn mark_of_all(pull_request: u64) -> String {
    format!("<!-- wf:left-by #{pull_request} ")
}

fn mark_of(pull_request: u64, note: &Note) -> String {
    format!("{}{} -->", mark_of_all(pull_request), note.name)
}

impl Issue {
    pub fn is_of(&self, pull_request: u64, note: &Note) -> bool {
        self.viewer_did_author && self.body.contains(&mark_of(pull_request, note))
    }

    pub fn is_of_any_note(&self, pull_request: u64) -> bool {
        self.viewer_did_author && self.body.contains(&mark_of_all(pull_request))
    }
}

fn listed(
    gh: &Gh,
    root: &Path,
    query: &str,
    variables: &[&str],
) -> anyhow::Result<(Vec<Issue>, Option<String>)> {
    let mut list: List<Issue> = List::unread();
    for _ in 0..MOST_PAGES {
        let cursors = [list.cursor("found")];
        let answer: OfRepository<Listed> = asked(gh, root, query, variables, &cursors)?;
        list.takes(Some(answer.repository.issues));
        if !list.is_unfinished() {
            break;
        }
    }
    let cut = list.cut("issues");
    Ok((list.items, cut))
}

pub fn changed_since(gh: &Gh, root: &Path, merged_at: &str) -> anyhow::Result<Vec<Issue>> {
    let since = format!("since={merged_at}");
    match listed(gh, root, SINCE, &["-f", &since])? {
        (issues, None) => Ok(issues),
        (_, Some(cut)) => bail!("whether the notes were filed before cannot be told, since {cut}"),
    }
}

pub fn newest_open(gh: &Gh, root: &Path) -> anyhow::Result<Vec<Issue>> {
    Ok(listed(gh, root, OPEN, &[])?.0)
}

pub fn file(
    gh: &Gh,
    root: &Path,
    repository: &str,
    pull_request: u64,
    url: &str,
    note: &Note,
) -> anyhow::Result<Created> {
    let path = format!("repos/{repository}/issues");
    let title = format!("title={}", note.title);
    let place = match note.place.is_empty() {
        true => String::new(),
        false => format!("Where: `{}`", note.place),
    };
    let from = format!("Left for later by #{pull_request}, which is merged: {url}");
    let mark = mark_of(pull_request, note);
    let parts = [note.reason.as_str(), &place, &from, &mark];
    let parts: Vec<&str> = parts.into_iter().filter(|part| !part.is_empty()).collect();
    let body = format!("body={}", parts.join("\n\n"));
    let args = ["api", "-X", "POST", &path, "-f", &title, "-f", &body];
    let answer = gh.run(root, &args)?;
    serde_json::from_str(&answer)
        .context("GitHub's answer to filing an issue is not the issue it made")
}

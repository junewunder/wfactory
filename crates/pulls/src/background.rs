use std::collections::BTreeMap;
use std::path::Path;

use lane::{Gh, issues_named_in};
use serde::{Deserialize, Serialize};
use wf::Timestamp;

use crate::reading::{Nodes, OfRepository, asked};
use crate::rules::files::escaped;
use crate::text::one_line;

const MERGED: &str = "MERGED";
const CLOSED: &str = "CLOSED";
const MOST_ISSUES: usize = 10;
const APP_ENDING: &str = "[bot]";
const ISSUE: &str = "id number url title state stateReason closedAt repository{nameWithOwner} \
    closedByPullRequestsReferences(first:50,includeClosedPrs:true){totalCount nodes{...Naming}} \
    timelineItems(last:100,itemTypes:[CROSS_REFERENCED_EVENT]){pageInfo{hasPreviousPage} nodes{...on CrossReferencedEvent{source{...Naming}}}}";
const NAMING: &str = "fragment Naming on PullRequest{id number url title state mergedAt}";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Named {
    name_with_owner: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Naming {
    id: Option<String>,
    number: Option<u64>,
    url: Option<String>,
    title: Option<String>,
    state: Option<String>,
    merged_at: Option<Timestamp>,
}

#[derive(Deserialize)]
struct Mention {
    source: Option<Naming>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Before {
    has_previous_page: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Timeline {
    page_info: Before,
    nodes: Vec<Option<Mention>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed<T> {
    total_count: usize,
    nodes: Vec<Option<T>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Issue {
    id: String,
    number: u64,
    url: String,
    title: String,
    state: String,
    state_reason: Option<String>,
    closed_at: Option<Timestamp>,
    repository: Named,
    closed_by_pull_requests_references: Option<Listed<Naming>>,
    timeline_items: Timeline,
}

#[derive(Deserialize)]
#[serde(tag = "__typename")]
enum Numbered {
    Issue(Box<Issue>),
    PullRequest,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Committed {
    committed_date: Timestamp,
}

#[derive(Deserialize)]
struct Newest {
    commit: Committed,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fields {
    body: String,
    merged_at: Option<Timestamp>,
    is_cross_repository: bool,
    head_repository: Option<Named>,
    commits: Nodes<Newest>,
    closing_issues_references: Option<Listed<Issue>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    name_with_owner: String,
    pull_request: Fields,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MergedToo {
    pub number: u64,
    pub url: String,
    pub title: Option<String>,
    pub at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IssueBehind {
    pub name: String,
    pub url: String,
    pub title: Option<String>,
    pub is_closed: bool,
    pub closed_as: Option<String>,
    pub closed_at: Option<Timestamp>,
    pub merged_too: Vec<MergedToo>,
}

pub struct Background {
    pub body: String,
    pub merged_at: Option<Timestamp>,
    pub is_from_another_repository: bool,
    pub head_repository: Option<String>,
    pub newest_commit_at: Option<Timestamp>,
    pub issues: Vec<IssueBehind>,
    pub not_known: Vec<String>,
}

fn issues_of_the_description(
    gh: &Gh,
    root: &Path,
    repository: &str,
    body: &str,
) -> anyhow::Result<Vec<Issue>> {
    let numbers: Vec<u64> = issues_named_in(body)
        .into_iter()
        .filter(|named| named.is_in(repository))
        .map(|named| named.number)
        .take(MOST_ISSUES)
        .collect();
    if numbers.is_empty() {
        return Ok(Vec::new());
    }
    let each: String = numbers
        .iter()
        .map(|number| {
            format!(" i{number}:issueOrPullRequest(number:{number}){{__typename ...on Issue{{{ISSUE}}}}}")
        })
        .collect();
    let query = format!(
        "query=query IssuesNamedByPullRequest($owner:String!,$name:String!){{repository(owner:$owner,name:$name){{{each}}}}} {NAMING}"
    );
    let found: OfRepository<BTreeMap<String, Option<Numbered>>> =
        asked(gh, root, &query, &[], &[])?;
    Ok(found
        .repository
        .into_values()
        .filter_map(|numbered| match numbered? {
            Numbered::Issue(issue) => Some(*issue),
            Numbered::PullRequest => None,
        })
        .collect())
}

fn merged_too(issue: &Issue, own: &str) -> Vec<Naming> {
    let closing = issue.closed_by_pull_requests_references.iter();
    let closing = closing.flat_map(|listed| listed.nodes.iter().flatten().cloned());
    let mentions = issue.timeline_items.nodes.iter().flatten();
    let mentions = mentions.filter_map(|mention| mention.source.clone());
    let mut merged: Vec<Naming> = Vec::new();
    for one in closing.chain(mentions) {
        if one.state.as_deref() == Some(MERGED)
            && one.url.as_deref() != Some(own)
            && !merged.iter().any(|known| known.url == one.url)
        {
            merged.push(one);
        }
    }
    merged.sort_by_key(|one| std::cmp::Reverse(one.merged_at));
    merged
}

impl Background {
    pub fn read(gh: &Gh, root: &Path, number: u64, url: &str) -> anyhow::Result<Background> {
        let of = format!("number={number}");
        let query = format!(
            "query=query PullRequestBehind($owner:String!,$name:String!,$number:Int!){{repository(owner:$owner,name:$name){{nameWithOwner pullRequest(number:$number){{\
             body mergedAt isCrossRepository headRepository{{nameWithOwner}} commits(last:1){{nodes{{commit{{committedDate}}}}}} \
             closingIssuesReferences(first:{MOST_ISSUES}){{totalCount nodes{{{ISSUE}}}}}}}}}}} {NAMING}"
        );
        let answer: OfRepository<Repository> = asked(gh, root, &query, &["-F", &of], &[])?;
        let Repository {
            name_with_owner: repository,
            pull_request: fields,
        } = answer.repository;
        let mut not_known = Vec::new();
        let mut issues: Vec<Issue> = Vec::new();
        if let Some(listed) = fields.closing_issues_references {
            if listed.nodes.len() < listed.total_count {
                not_known.push(format!(
                    "how all the issues stand that it closes: {} of {} were read",
                    listed.nodes.len(),
                    listed.total_count
                ));
            }
            issues.extend(listed.nodes.into_iter().flatten());
        }
        if issues.is_empty() {
            match issues_of_the_description(gh, root, &repository, &fields.body) {
                Ok(named) => issues = named,
                Err(error) => not_known.push(format!(
                    "how the issues stand that its description names: {error:#}"
                )),
            }
        }
        for issue in &issues {
            let closing = &issue.closed_by_pull_requests_references;
            let is_cut = closing
                .as_ref()
                .is_some_and(|listed| listed.nodes.len() < listed.total_count)
                || issue.timeline_items.page_info.has_previous_page;
            if is_cut {
                not_known.push(format!(
                    "every pull request that names #{}: only the latest 100 mentions were read",
                    issue.number
                ));
            }
        }
        let merged: Vec<Vec<Naming>> = issues.iter().map(|issue| merged_too(issue, url)).collect();
        let ids: Vec<&str> = issues
            .iter()
            .map(|issue| issue.id.as_str())
            .chain(merged.iter().flatten().filter_map(|one| one.id.as_deref()))
            .collect();
        let trusted = gh.trusted(root, &ids)?;
        let issues = issues
            .iter()
            .zip(merged)
            .map(|(issue, merged)| IssueBehind {
                name: match issue.repository.name_with_owner == repository {
                    true => format!("#{}", issue.number),
                    false => format!("{}#{}", issue.repository.name_with_owner, issue.number),
                },
                url: issue.url.clone(),
                title: trusted.text(&issue.id).then(|| one_line(&issue.title)),
                is_closed: issue.state == CLOSED,
                closed_as: issue
                    .state_reason
                    .as_ref()
                    .map(|reason| reason.to_lowercase().replace('_', " ")),
                closed_at: issue.closed_at,
                merged_too: merged
                    .into_iter()
                    .filter_map(|one| {
                        let is_read = one.id.as_deref().is_some_and(|id| trusted.text(id));
                        Some(MergedToo {
                            number: one.number?,
                            url: one.url?,
                            title: one.title.filter(|_| is_read).map(|title| one_line(&title)),
                            at: one.merged_at,
                        })
                    })
                    .collect(),
            })
            .collect();
        Ok(Background {
            body: fields.body,
            merged_at: fields.merged_at,
            is_from_another_repository: fields.is_cross_repository,
            head_repository: fields.head_repository.map(|named| named.name_with_owner),
            newest_commit_at: fields
                .commits
                .one()
                .map(|newest| newest.commit.committed_date),
            issues,
            not_known,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Pushed {
    pub by: String,
    pub at: Timestamp,
}

#[derive(Deserialize)]
struct Actor {
    login: String,
}

#[derive(Deserialize)]
struct Activity {
    timestamp: Timestamp,
    activity_type: String,
    actor: Option<Actor>,
}

pub fn pushes(gh: &Gh, root: &Path, repository: &str, branch: &str) -> anyhow::Result<Vec<Pushed>> {
    let path = format!(
        "repos/{repository}/activity?per_page=100&ref={}",
        escaped(&format!("refs/heads/{branch}"))
    );
    let answer: Vec<Activity> = serde_json::from_str(&gh.run(root, &["api", &path])?)?;
    let mut pushes: Vec<Pushed> = answer
        .into_iter()
        .filter(|one| {
            matches!(
                one.activity_type.as_str(),
                "push" | "force_push" | "branch_creation"
            )
        })
        .filter_map(|one| {
            Some(Pushed {
                by: one.actor?.login.trim_end_matches(APP_ENDING).to_owned(),
                at: one.timestamp,
            })
        })
        .collect();
    pushes.sort_by_key(|one| std::cmp::Reverse(one.at));
    Ok(pushes)
}

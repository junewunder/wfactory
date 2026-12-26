use std::path::Path;

use jiff::Timestamp;
use serde::Deserialize;

use crate::pull_request::Oid;
use crate::{Error, Gh};

const QUERY: &str = "query=query PullRequestsMergedSince($owner:String!,$name:String!,$base:String!,$after:String){repository(owner:$owner,name:$name){nameWithOwner pullRequests(states:MERGED,baseRefName:$base,first:50,after:$after,orderBy:{field:UPDATED_AT,direction:DESC}){pageInfo{hasNextPage endCursor} nodes{number updatedAt mergedAt headRefName headRepository{nameWithOwner} mergeCommit{oid} commits(first:100){nodes{commit{oid authoredDate message}}}}}}}";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedPullRequest {
    pub number: u64,
    pub merged_at: Timestamp,
    pub head_branch: String,
    pub head_repository: Option<String>,
    pub merge_commit: Option<String>,
    pub commits: Vec<CommitOfPullRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitOfPullRequest {
    pub oid: String,
    pub authored_at: Timestamp,
    pub subject: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedSince {
    pub repository: String,
    pub pull_requests: Vec<MergedPullRequest>,
}

#[derive(Deserialize)]
struct Answer {
    data: Data,
}

#[derive(Deserialize)]
struct Data {
    repository: Repository,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Named {
    name_with_owner: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    name_with_owner: String,
    pull_requests: Page,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    page_info: PageInfo,
    nodes: Vec<Found>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Found {
    number: u64,
    updated_at: Timestamp,
    merged_at: Timestamp,
    head_ref_name: String,
    head_repository: Option<Named>,
    merge_commit: Option<Oid>,
    commits: Commits,
}

#[derive(Deserialize)]
struct Commits {
    nodes: Vec<Holds>,
}

#[derive(Deserialize)]
struct Holds {
    commit: Committed,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Committed {
    oid: String,
    authored_date: Timestamp,
    message: String,
}

fn subject_as_git_reads_it(message: &str) -> String {
    let lines: Vec<&str> = message
        .lines()
        .map(str::trim_ascii_end)
        .skip_while(|line| line.is_empty())
        .take_while(|line| !line.is_empty())
        .collect();
    lines.join(" ")
}

impl From<Committed> for CommitOfPullRequest {
    fn from(commit: Committed) -> CommitOfPullRequest {
        CommitOfPullRequest {
            oid: commit.oid,
            authored_at: commit.authored_date,
            subject: subject_as_git_reads_it(&commit.message),
        }
    }
}

impl From<Found> for MergedPullRequest {
    fn from(found: Found) -> MergedPullRequest {
        MergedPullRequest {
            number: found.number,
            merged_at: found.merged_at,
            head_branch: found.head_ref_name,
            head_repository: found.head_repository.map(|named| named.name_with_owner),
            merge_commit: found.merge_commit.map(|commit| commit.oid),
            commits: (found.commits.nodes.into_iter())
                .map(|holds| holds.commit.into())
                .collect(),
        }
    }
}

pub fn pull_requests_merged_since(
    gh: &Gh,
    dir: &Path,
    base: &str,
    since: Timestamp,
) -> Result<MergedSince, Error> {
    let base = format!("base={base}");
    let mut pull_requests: Vec<MergedPullRequest> = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let mut args = vec!["api", "graphql", "-f", QUERY];
        args.extend(["-F", "owner={owner}", "-F", "name={repo}", "-f", &base]);
        let cursor = after.as_ref().map(|cursor| format!("after={cursor}"));
        args.extend(cursor.iter().flat_map(|cursor| ["-f", cursor]));
        let said = gh.run(dir, &args)?;
        let answer: Answer = serde_json::from_str(&said).map_err(|error| Error::GhAnswer {
            asked: String::from("the pull requests merged since a time"),
            answer: gh.answer_in_an_error(&said),
            why: error.to_string(),
        })?;
        let Repository {
            name_with_owner: repository,
            pull_requests: page,
        } = answer.data.repository;
        let reaches_before = page.nodes.iter().any(|found| found.updated_at < since);
        for found in page.nodes {
            let is_known = (pull_requests.iter()).any(|known| known.number == found.number);
            if found.merged_at >= since && !is_known {
                pull_requests.push(found.into());
            }
        }
        after = page.page_info.end_cursor;
        if reaches_before || !page.page_info.has_next_page || after.is_none() {
            return Ok(MergedSince {
                repository,
                pull_requests,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::subject_as_git_reads_it;

    #[test]
    fn a_subject_is_the_whole_first_paragraph_on_one_line() {
        let long = "Say hello ".repeat(9);
        let long = long.trim_end();
        for (message, subject) in [
            ("Greet", "Greet"),
            ("\nGreet \r\nall\n\nWhy", "Greet all"),
            (long, long),
        ] {
            assert_eq!(subject_as_git_reads_it(message), subject);
        }
    }
}

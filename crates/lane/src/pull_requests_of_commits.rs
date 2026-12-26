use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::pull_request::Oid;
use crate::{Error, Gh};

const ASKED_AT_ONCE: usize = 25;
const MERGED: &str = "MERGED";
const FIELDS: &str =
    "number url state mergeCommit{oid} commits(first:100){totalCount nodes{commit{oid}}}";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PullRequestOfCommit {
    pub number: u64,
    pub url: String,
    pub is_merged: bool,
    pub merge_commit: Option<String>,
    pub commits: Vec<String>,
    pub commits_not_listed: u64,
}

impl PullRequestOfCommit {
    pub fn was_made_into(&self, commit: &str) -> bool {
        self.merge_commit.as_deref() == Some(commit)
            && !self.commits.iter().any(|own| own == commit)
    }
}

#[derive(Deserialize)]
struct Answer {
    data: Data,
}

#[derive(Deserialize)]
struct Data {
    repository: BTreeMap<String, Option<Object>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Object {
    associated_pull_requests: Option<Nodes<Found>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Nodes<T> {
    #[serde(default)]
    total_count: u64,
    nodes: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Found {
    number: u64,
    url: String,
    state: String,
    merge_commit: Option<Oid>,
    commits: Nodes<OfPullRequest>,
}

#[derive(Deserialize)]
struct OfPullRequest {
    commit: Oid,
}

impl From<Found> for PullRequestOfCommit {
    fn from(found: Found) -> PullRequestOfCommit {
        let listed = found.commits.nodes.len() as u64;
        PullRequestOfCommit {
            number: found.number,
            url: found.url,
            is_merged: found.state == MERGED,
            merge_commit: found.merge_commit.map(|commit| commit.oid),
            commits_not_listed: found.commits.total_count.saturating_sub(listed),
            commits: found
                .commits
                .nodes
                .into_iter()
                .map(|of| of.commit.oid)
                .collect(),
        }
    }
}

fn that_brought_it(commit: &str, all: Vec<PullRequestOfCommit>) -> Vec<PullRequestOfCommit> {
    let any = |is: &dyn Fn(&PullRequestOfCommit) -> bool| all.iter().any(is);
    let made_into_it = any(&|one| one.was_made_into(commit));
    let merged = any(&|one| one.is_merged);
    all.into_iter()
        .filter(|one| match (made_into_it, merged) {
            (true, _) => one.was_made_into(commit),
            (false, true) => one.is_merged,
            (false, false) => true,
        })
        .collect()
}

pub fn pull_requests_of_commits(
    gh: &Gh,
    dir: &Path,
    repository: &str,
    commits: &[&str],
) -> Result<BTreeMap<String, Vec<PullRequestOfCommit>>, Error> {
    let (owner, name) = repository.split_once('/').unwrap_or((repository, ""));
    let (owner, name) = (format!("owner={owner}"), format!("name={name}"));
    let mut found = BTreeMap::new();
    for commits in commits.chunks(ASKED_AT_ONCE) {
        let objects: String = commits
            .iter()
            .enumerate()
            .map(|(nth, commit)| {
                format!(
                    "c{nth}:object(oid:\"{commit}\"){{... on Commit{{associatedPullRequests(first:10){{nodes{{{FIELDS}}}}}}}}} "
                )
            })
            .collect();
        let query = format!(
            "query=query PullRequestsOfCommits($owner:String!,$name:String!){{repository(owner:$owner,name:$name){{{objects}}}}}"
        );
        let said = gh.run(
            dir,
            &["api", "graphql", "-f", &query, "-f", &owner, "-f", &name],
        )?;
        let answer: Answer = serde_json::from_str(&said).map_err(|error| Error::GhAnswer {
            asked: String::from("the pull requests of commits"),
            answer: gh.answer_in_an_error(&said),
            why: error.to_string(),
        })?;
        let mut objects = answer.data.repository;
        for (nth, commit) in commits.iter().enumerate() {
            let all = objects
                .remove(&format!("c{nth}"))
                .flatten()
                .and_then(|object| object.associated_pull_requests)
                .map_or_else(Vec::new, |all| all.nodes);
            let all = all.into_iter().map(PullRequestOfCommit::from).collect();
            found.insert((*commit).to_owned(), that_brought_it(commit, all));
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::{PullRequestOfCommit, that_brought_it};

    #[test]
    fn the_pull_request_made_into_a_commit_comes_before_another_that_holds_it() {
        let one = |number: u64, is_merged: bool, merge_commit: &str, commits: &[&str]| {
            PullRequestOfCommit {
                number,
                url: String::new(),
                is_merged,
                merge_commit: Some(merge_commit.to_owned()),
                commits: commits.iter().map(|commit| (*commit).to_owned()).collect(),
                commits_not_listed: 0,
            }
        };
        let numbers = |commit: &str, all: &[PullRequestOfCommit]| -> Vec<u64> {
            that_brought_it(commit, all.to_vec())
                .iter()
                .map(|one| one.number)
                .collect()
        };
        let squashed = one(1, true, "squash", &["a", "b"]);
        let stacked = one(2, true, "later", &["squash", "c"]);
        let open = one(3, false, "", &["squash", "d"]);
        let all = [open, stacked, squashed];
        assert_eq!(numbers("squash", &all), [1]);
        assert_eq!(numbers("c", &all[..2]), [2]);
        assert_eq!(numbers("d", &all[..1]), [3]);
        assert!(!all[1].was_made_into("squash"));
    }
}

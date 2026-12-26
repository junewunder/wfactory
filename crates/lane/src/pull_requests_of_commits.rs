use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::pull_request::Oid;
use crate::{Error, Gh};

const ASKED_AT_ONCE: usize = 25;
const MERGED: &str = "MERGED";
const FIELDS: &str = "number url state mergeCommit{oid} commits(first:100){totalCount nodes{commit{oid message author{name email date}}}}";
const FIELDS_OF_THE_COMMIT: &str =
    "oid message author{name email date} parents(first:1){totalCount}";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MadeFrom {
    AllItsCommits,
    Only(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PullRequestOfCommit {
    pub number: u64,
    pub url: String,
    pub is_merged: bool,
    pub merge_commit: Option<String>,
    pub commits: Vec<String>,
    pub commits_not_listed: u64,
    pub commit_made_from: Option<MadeFrom>,
}

impl PullRequestOfCommit {
    pub fn commits_it_was_made_from(&self) -> &[String] {
        match &self.commit_made_from {
            Some(MadeFrom::AllItsCommits) => &self.commits,
            Some(MadeFrom::Only(one)) => std::slice::from_ref(one),
            None => &[],
        }
    }

    fn was_merged_as(&self, commit: &str) -> bool {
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
    #[serde(flatten)]
    commit: Written,
    parents: Total,
    associated_pull_requests: Option<Nodes<Found>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Total {
    total_count: u64,
}

#[derive(Deserialize)]
struct Written {
    oid: String,
    message: String,
    author: Option<Author>,
}

#[derive(PartialEq, Eq, Deserialize)]
struct Author {
    name: Option<String>,
    email: Option<String>,
    date: Option<String>,
}

impl Written {
    fn subject(&self) -> Option<&str> {
        self.message.lines().next()
    }

    fn is_a_rewrite_of(&self, other: &Written) -> bool {
        self.author.as_ref().is_some_and(|by| by.date.is_some())
            && self.author == other.author
            && self.subject() == other.subject()
    }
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
    commit: Written,
}

impl Found {
    fn holding(self, commit: &Written, parents: u64) -> PullRequestOfCommit {
        let own: Vec<Written> = self.commits.nodes.into_iter().map(|of| of.commit).collect();
        let listed = own.len() as u64;
        let rewritten = own.iter().rfind(|own| commit.is_a_rewrite_of(own));
        let rewritten = rewritten.map(|own| own.oid.clone());
        let mut one = PullRequestOfCommit {
            number: self.number,
            url: self.url,
            is_merged: self.state == MERGED,
            merge_commit: self.merge_commit.map(|commit| commit.oid),
            commits_not_listed: self.commits.total_count.saturating_sub(listed),
            commits: own.into_iter().map(|own| own.oid).collect(),
            commit_made_from: None,
        };
        let is_its_own = one.commits.contains(&commit.oid);
        let is_a_merge = parents > 1;
        if one.is_merged && !is_its_own && !is_a_merge {
            one.commit_made_from = match rewritten {
                Some(rewritten) => Some(MadeFrom::Only(rewritten)),
                None => one
                    .was_merged_as(&commit.oid)
                    .then_some(MadeFrom::AllItsCommits),
            };
        }
        one
    }
}

impl Object {
    fn pull_requests(self) -> Vec<PullRequestOfCommit> {
        let all = self.associated_pull_requests.into_iter();
        all.flat_map(|all| all.nodes)
            .map(|found| found.holding(&self.commit, self.parents.total_count))
            .collect()
    }
}

fn that_brought_it(commit: &str, all: Vec<PullRequestOfCommit>) -> Vec<PullRequestOfCommit> {
    let any = |is: &dyn Fn(&PullRequestOfCommit) -> bool| all.iter().any(is);
    let merged_as_it = any(&|one| one.was_merged_as(commit));
    let merged = any(&|one| one.is_merged);
    all.into_iter()
        .filter(|one| match (merged_as_it, merged) {
            (true, _) => one.was_merged_as(commit),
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
                    "c{nth}:object(oid:\"{commit}\"){{... on Commit{{{FIELDS_OF_THE_COMMIT} associatedPullRequests(first:10){{nodes{{{FIELDS}}}}}}}}} "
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
            let object = objects.remove(&format!("c{nth}")).flatten();
            let all = object.map_or_else(Vec::new, Object::pull_requests);
            found.insert((*commit).to_owned(), that_brought_it(commit, all));
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{MadeFrom, Object, PullRequestOfCommit, that_brought_it};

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
                commit_made_from: None,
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
    }

    fn made_from(merged_as: &str, (subject, date): (&str, &str), parents: u64) -> Option<MadeFrom> {
        let commit = |oid: &str, message: &str, date: &str| json!({"oid": oid, "message": message, "author": {"name": "a", "email": "a@example.com", "date": date}});
        let nodes: Vec<Value> = [("a", "Fold", "1"), ("b", "Bind", "2"), ("c", "Glue", "3")]
            .map(|(oid, subject, date)| json!({"commit": commit(oid, subject, date)}))
            .into();
        let mut object = commit("made", subject, date);
        object["parents"] = json!({"totalCount": parents});
        object["associatedPullRequests"] = json!({"nodes": [{
            "number": 7, "url": "", "state": "MERGED", "mergeCommit": {"oid": merged_as},
            "commits": {"totalCount": 3, "nodes": nodes},
        }]});
        let object: Object = serde_json::from_value(object).unwrap();
        object.pull_requests().remove(0).commit_made_from
    }

    #[test]
    fn a_rebased_commit_was_made_from_one_commit_and_only_a_squash_from_all() {
        let only = |one: &str| Some(MadeFrom::Only(one.to_owned()));
        assert_eq!(made_from("made", ("Glue\n\nwell", "3"), 1), only("c"));
        assert_eq!(made_from("later", ("Bind", "2"), 1), only("b"));
        let all = Some(MadeFrom::AllItsCommits);
        for squash in [("Fold (#7)", "4"), ("Glue", "4"), ("Fold (#7)", "3")] {
            assert_eq!(made_from("made", squash, 1), all, "{squash:?}");
        }
        assert_eq!(made_from("made", ("Merge", "4"), 2), None);
        assert_eq!(made_from("later", ("Else", "4"), 1), None);
    }
}

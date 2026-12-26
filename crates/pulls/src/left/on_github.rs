use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;

use lane::Gh;
use serde::Deserialize;
use wf::Timestamp;

use crate::reading::{Commit, List, MOST_PAGES, Nodes, OfRepository, Page, asked};

const BRANCHES_ASKED_AT_ONCE: usize = 20;
const OWN: &str = "query=query OwnPullRequests($owner:String!,$name:String!,$open:String){\
    repository(owner:$owner,name:$name){nameWithOwner} \
    viewer{pullRequests(states:OPEN,first:100,after:$open){totalCount pageInfo{hasNextPage endCursor} nodes{\
    number url isDraft createdAt headRefName baseRepository{nameWithOwner} \
    first:commits(first:1){nodes{commit{message}}} latest:commits(last:1){nodes{commit{committedDate}}}}}}}";
const OF_A_BRANCH: &str = "{number state headRefOid commits(last:50){nodes{commit{oid}}}}";

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Named {
    name_with_owner: String,
}

#[derive(Deserialize)]
struct Holding<T> {
    commit: T,
}

#[derive(Deserialize)]
struct Message {
    message: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Dated {
    committed_date: Timestamp,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Own {
    pub number: u64,
    pub url: String,
    pub is_draft: bool,
    pub head_ref_name: String,
    created_at: Timestamp,
    base_repository: Option<Named>,
    first: Nodes<Holding<Message>>,
    latest: Nodes<Holding<Dated>>,
}

impl Own {
    pub fn first_message(&self) -> &str {
        self.first
            .one()
            .map_or("", |first| first.commit.message.as_str())
    }

    pub fn moved_at(&self) -> Timestamp {
        let latest = self.latest.one().map(|latest| latest.commit.committed_date);
        latest.map_or(self.created_at, |latest| latest.max(self.created_at))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    pull_requests: Page<Own>,
}

#[derive(Deserialize)]
struct Answer {
    repository: Named,
    viewer: Listed,
}

pub struct AllOwn {
    pub open: Vec<Own>,
    pub cut: Option<String>,
}

pub fn own(gh: &Gh, root: &Path) -> anyhow::Result<AllOwn> {
    let mut list: List<Own> = List::unread();
    let mut repository = None;
    for _ in 0..MOST_PAGES {
        let answer: Answer = asked(gh, root, OWN, &[], &[list.cursor("open")])?;
        list.takes(Some(answer.viewer.pull_requests));
        repository = Some(answer.repository);
        if !list.is_unfinished() {
            break;
        }
    }
    Ok(AllOwn {
        cut: list.cut("your open pull requests"),
        open: list
            .items
            .into_iter()
            .filter(|own| own.base_repository == repository)
            .collect(),
    })
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "UPPERCASE")]
pub enum PullRequestState {
    Open,
    Closed,
    Merged,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfBranch {
    pub number: u64,
    pub state: PullRequestState,
    pub head_ref_oid: String,
    commits: Nodes<Holding<Commit>>,
}

impl OfBranch {
    pub fn lists(&self, commit: &str) -> bool {
        let mut listed = self.commits.nodes.iter().flatten();
        self.head_ref_oid == commit || listed.any(|holding| holding.commit.oid == commit)
    }
}

pub type OfBranches = BTreeMap<String, Vec<OfBranch>>;

pub fn of_branches(gh: &Gh, root: &Path, branches: &[&str]) -> anyhow::Result<OfBranches> {
    let mut found = OfBranches::new();
    for batch in branches.chunks(BRANCHES_ASKED_AT_ONCE) {
        let mut query =
            String::from("query=query PullRequestsOfBranches($owner:String!,$name:String!");
        let mut fields = String::new();
        let mut given = Vec::new();
        for (n, branch) in batch.iter().enumerate() {
            write!(query, ",$b{n}:String!")?;
            write!(
                fields,
                " b{n}:pullRequests(headRefName:$b{n},first:5,orderBy:{{field:CREATED_AT,direction:DESC}}){{nodes{OF_A_BRANCH}}}"
            )?;
            given.push(format!("b{n}={branch}"));
        }
        write!(
            query,
            "){{repository(owner:$owner,name:$name){{{fields}}}}}"
        )?;
        let variables: Vec<&str> = given.iter().flat_map(|one| ["-f", one.as_str()]).collect();
        let answer: OfRepository<BTreeMap<String, Nodes<OfBranch>>> =
            asked(gh, root, &query, &variables, &[])?;
        let mut answered = answer.repository;
        for (n, branch) in batch.iter().enumerate() {
            let nodes = answered.remove(&format!("b{n}"));
            let all = nodes.into_iter().flat_map(|nodes| nodes.nodes).flatten();
            found.insert((*branch).to_owned(), all.collect());
        }
    }
    Ok(found)
}

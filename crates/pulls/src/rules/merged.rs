use std::path::Path;

use anyhow::bail;
use lane::Gh;
use serde::Deserialize;

use crate::reading::{Account, List, Nodes, OfRepository, Page, asked};
use crate::rules::{Share, too_few};

pub const COUNTED: usize = 30;
const PAGES: usize = 3;
const ASKED_AT_ONCE: usize = 10;
const TRAILER: &str = "signed-off-by:";

const LATEST: &str = "query=query LatestMerged($owner:String!,$name:String!,$base:String!,$after:String){\
    repository(owner:$owner,name:$name){pullRequests(states:MERGED,baseRefName:$base,first:100,after:$after,orderBy:{field:UPDATED_AT,direction:DESC}){\
    totalCount pageInfo{hasNextPage endCursor} nodes{id title mergedAt updatedAt author{__typename login}}}}}";
const CHANGED: &str = "query=query ChangedByTheMerged($owner:String!,$name:String!,$ids:[ID!]!){\
    repository(owner:$owner,name:$name){id} nodes(ids:$ids){...on PullRequest{\
    files(first:100){totalCount nodes{path changeType}} commits(first:100){nodes{commit{message parents{totalCount}}}}}}}";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Titled {
    id: String,
    pub title: String,
    merged_at: String,
    updated_at: String,
    author: Option<Account>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    pull_requests: Page<Titled>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Changed {
    pub path: String,
    change_type: String,
}

impl Changed {
    pub fn is_deleted(&self) -> bool {
        self.change_type == "DELETED"
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Files {
    total_count: usize,
    nodes: Vec<Option<Changed>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Count {
    total_count: u64,
}

#[derive(Deserialize)]
struct Commit {
    message: String,
    parents: Count,
}

#[derive(Deserialize)]
struct Holding {
    commit: Commit,
}

#[derive(Deserialize)]
struct Detailed {
    files: Option<Files>,
    commits: Nodes<Holding>,
}

pub struct Merged {
    pub files: Option<Vec<Changed>>,
    signed_off: bool,
}

impl From<Detailed> for Merged {
    fn from(detailed: Detailed) -> Merged {
        let commits = detailed.commits.nodes.into_iter().flatten();
        let mut own = commits
            .map(|holding| holding.commit)
            .filter(|commit| commit.parents.total_count < 2)
            .peekable();
        let signed_off = own.peek().is_some() && own.all(|commit| is_signed_off(&commit.message));
        Merged {
            files: detailed.files.and_then(|files| {
                let read: Vec<Changed> = files.nodes.into_iter().flatten().collect();
                (read.len() == files.total_count).then_some(read)
            }),
            signed_off,
        }
    }
}

fn is_signed_off(message: &str) -> bool {
    message
        .lines()
        .any(|line| line.trim_start().to_lowercase().starts_with(TRAILER))
}

pub fn signed_off(merged: &[Merged]) -> Share {
    Share {
        count: merged.iter().filter(|merged| merged.signed_off).count(),
        of: merged.len(),
    }
}

pub struct Latest {
    pub by_people: Vec<Titled>,
    pub only_among_updated_last: Option<usize>,
}

pub fn latest_by_people(gh: &Gh, root: &Path, base: &str) -> anyhow::Result<Latest> {
    let into = format!("base={base}");
    let mut list: List<Titled> = List::unread();
    let mut are_the_latest = false;
    for _ in 0..PAGES {
        let cursors = [list.cursor("after")];
        let answer: OfRepository<Listed> = asked(gh, root, LATEST, &["-f", &into], &cursors)?;
        list.takes(Some(answer.repository.pull_requests));
        let read_back_to = list.items.last().map(|last| last.updated_at.as_str());
        let surely_latest = list
            .items
            .iter()
            .filter(|merged| merged.is_by_a_person())
            .filter(|merged| Some(merged.merged_at.as_str()) >= read_back_to)
            .count();
        are_the_latest = !list.is_unfinished() || surely_latest >= COUNTED;
        if are_the_latest {
            break;
        }
    }
    let read = list.items.len();
    let mut merged = list.items;
    merged.retain(Titled::is_by_a_person);
    merged.sort_by(|one, other| other.merged_at.cmp(&one.merged_at));
    merged.truncate(COUNTED);
    if !are_the_latest && too_few(merged.len()) {
        bail!(
            "GitHub lists more merged pull requests than the {read} updated last, which were read, and too few of those are by people: {}",
            merged.len()
        );
    }
    Ok(Latest {
        by_people: merged,
        only_among_updated_last: (!are_the_latest).then_some(read),
    })
}

impl Titled {
    fn is_by_a_person(&self) -> bool {
        !self.author.as_ref().is_some_and(Account::is_an_app)
    }
}

pub fn details(gh: &Gh, root: &Path, titled: &[Titled]) -> anyhow::Result<Vec<Merged>> {
    let mut merged = Vec::new();
    for batch in titled.chunks(ASKED_AT_ONCE) {
        let ids: Vec<String> = batch
            .iter()
            .map(|one| format!("ids[]={}", one.id))
            .collect();
        let variables: Vec<&str> = ids.iter().flat_map(|id| ["-f", id.as_str()]).collect();
        let answer: Nodes<Detailed> = asked(gh, root, CHANGED, &variables, &[])?;
        merged.extend(answer.nodes.into_iter().flatten().map(Merged::from));
    }
    Ok(merged)
}

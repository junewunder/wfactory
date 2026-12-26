use std::path::Path;

use lane::Gh;
use serde::Deserialize;

use crate::left::may_push;
use crate::reading::{Nodes, OfRepository, asked};

const NO_SUCH_ISSUE: &str = "could not resolve to an issue";

const MERGED: &str = "query=query PullRequestMerged($owner:String!,$name:String!,$number:Int!){\
    repository(owner:$owner,name:$name){nameWithOwner viewerPermission defaultBranchRef{name} pullRequest(number:$number){\
    number url state mergedAt body viewerDidAuthor headRefName headRefOid baseRefName \
    headRepository{nameWithOwner defaultBranchRef{name}} \
    closingIssuesReferences(first:100){nodes{number state repository{nameWithOwner}}}}}}";

const ISSUE: &str = "query=query IssueStands($owner:String!,$name:String!,$number:Int!){\
    repository(owner:$owner,name:$name){issueOrPullRequest(number:$number){__typename ...on Issue{state \
    timelineItems(itemTypes:[REOPENED_EVENT],last:1){nodes{...on ReopenedEvent{createdAt}}}}}}}";

const USES: &str = "query=query UsesOfTheHead($owner:String!,$name:String!,$head:String!){\
    repository(owner:$owner,name:$name){\
    into:pullRequests(baseRefName:$head,states:[OPEN,MERGED],first:1){nodes{number}} \
    from:pullRequests(headRefName:$head,states:OPEN,first:100){nodes{number headRepository{nameWithOwner}}}}}";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Named {
    pub name_with_owner: String,
}

#[derive(Deserialize)]
struct Branch {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeadRepository {
    pub name_with_owner: String,
    default_branch_ref: Option<Branch>,
}

#[derive(Deserialize)]
pub struct Linked {
    pub number: u64,
    pub state: String,
    pub repository: Named,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    name_with_owner: String,
    viewer_permission: Option<String>,
    default_branch_ref: Option<Branch>,
    pull_request: PullRequest,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PullRequest {
    number: u64,
    url: String,
    state: String,
    merged_at: Option<String>,
    body: String,
    viewer_did_author: bool,
    head_ref_name: String,
    head_ref_oid: String,
    base_ref_name: String,
    head_repository: Option<HeadRepository>,
    closing_issues_references: Option<Nodes<Linked>>,
}

pub struct Merged {
    pub repository: String,
    pub viewer_may_push: bool,
    default_branch: Option<String>,
    pub number: u64,
    pub url: String,
    pub state: String,
    pub merged_at: String,
    pub body: String,
    by_the_viewer: bool,
    pub head_ref_name: String,
    pub head_ref_oid: String,
    pub base_ref_name: String,
    pub head_repository: Option<HeadRepository>,
    pub closing_issues_references: Nodes<Linked>,
}

impl Merged {
    pub fn is_by_the_viewer(&self) -> bool {
        self.by_the_viewer
    }

    pub fn is_long_lived(&self, branch: &str) -> bool {
        self.base_ref_name == branch || self.default_branch.as_deref() == Some(branch)
    }

    pub fn head_is_a_default_branch(&self) -> bool {
        let of_the_head = self
            .head_repository
            .as_ref()
            .and_then(|head| head.default_branch_ref.as_ref())
            .map(|branch| branch.name.as_str());
        let head = Some(self.head_ref_name.as_str());
        head == of_the_head || head == self.default_branch.as_deref()
    }

    fn head_is_in(&self, repository: &str) -> bool {
        self.head_repository
            .as_ref()
            .is_some_and(|head| head.name_with_owner.eq_ignore_ascii_case(repository))
    }
}

pub fn pull_request(gh: &Gh, root: &Path, number: u64) -> anyhow::Result<Merged> {
    let of = format!("number={number}");
    let answer: OfRepository<Repository> = asked(gh, root, MERGED, &["-F", &of], &[])?;
    let repository = answer.repository;
    let one = repository.pull_request;
    Ok(Merged {
        viewer_may_push: may_push(repository.viewer_permission.as_deref()),
        repository: repository.name_with_owner,
        default_branch: repository.default_branch_ref.map(|branch| branch.name),
        number: one.number,
        url: one.url,
        state: one.state,
        merged_at: one.merged_at.unwrap_or_default(),
        body: one.body,
        by_the_viewer: one.viewer_did_author,
        head_ref_name: one.head_ref_name,
        head_ref_oid: one.head_ref_oid,
        base_ref_name: one.base_ref_name,
        head_repository: one.head_repository,
        closing_issues_references: one
            .closing_issues_references
            .unwrap_or(Nodes { nodes: Vec::new() }),
    })
}

pub enum Stands {
    NoOpenIssue,
    Open { reopened_at: String },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Holding {
    issue_or_pull_request: Option<Numbered>,
}

#[derive(Deserialize)]
#[serde(tag = "__typename")]
enum Numbered {
    #[serde(rename_all = "camelCase")]
    Issue {
        state: String,
        timeline_items: Nodes<Reopened>,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reopened {
    created_at: String,
}

pub fn issue(gh: &Gh, root: &Path, number: u64) -> anyhow::Result<Stands> {
    let of = format!("number={number}");
    let answer: OfRepository<Holding> = match asked(gh, root, ISSUE, &["-F", &of], &[]) {
        Err(error) if format!("{error:#}").to_lowercase().contains(NO_SUCH_ISSUE) => {
            return Ok(Stands::NoOpenIssue);
        }
        answer => answer?,
    };
    Ok(match answer.repository.issue_or_pull_request {
        Some(Numbered::Issue {
            state,
            timeline_items,
        }) if state == "OPEN" => Stands::Open {
            reopened_at: timeline_items
                .one()
                .map(|reopened| reopened.created_at.clone())
                .unwrap_or_default(),
        },
        _ => Stands::NoOpenIssue,
    })
}

#[derive(Deserialize)]
struct Into {
    number: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct From {
    number: u64,
    head_repository: Option<Named>,
}

#[derive(Deserialize)]
struct Uses {
    into: Nodes<Into>,
    from: Nodes<From>,
}

pub fn other_use_of_the_head(
    gh: &Gh,
    root: &Path,
    merged: &Merged,
) -> anyhow::Result<Option<String>> {
    let head = format!("head={}", merged.head_ref_name);
    let answer: OfRepository<Uses> = asked(gh, root, USES, &["-f", &head], &[])?;
    let Uses { into, from } = answer.repository;
    let still_open = from.nodes.iter().flatten().find(|from| {
        let of = from.head_repository.as_ref();
        of.is_some_and(|of| merged.head_is_in(&of.name_with_owner))
    });
    if let Some(open) = still_open {
        return Ok(Some(format!(
            "is also the branch of #{}, which is open",
            open.number
        )));
    }
    let taken = into.one().filter(|_| merged.head_is_in(&merged.repository));
    Ok(taken.map(|into| {
        format!(
            "is the base of another pull request, #{}, so it may be meant to last: delete it by hand if it is not",
            into.number
        )
    }))
}

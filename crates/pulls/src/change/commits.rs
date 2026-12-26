use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use wf::Checkout;

use crate::branch::{checked_out_by_number, git, pushed_to, repository_at};
use crate::change::local::Local;
use crate::change::{AddedCommit, Check, Finding, Found};
use crate::reading::{Commit, List, MOST_PAGES, OfRepository, Page, asked};

const OPEN: &str = "query=query CommitsOfOpenPullRequests($owner:String!,$name:String!,$after:String){\
    repository(owner:$owner,name:$name){pullRequests(states:OPEN,first:50,after:$after){totalCount pageInfo{hasNextPage endCursor} \
    nodes{number headRefName headRefOid headRepository{nameWithOwner} commits(first:100){totalCount nodes{commit{oid}}}}}}}";

fn commits_in(local: &Local, tip: &str) -> anyhow::Result<BTreeSet<String>> {
    let without_the_base = format!("^{}", local.base_commit);
    let listed = local.run(&["rev-list", tip, &without_the_base])?;
    Ok(listed.lines().map(str::to_owned).collect())
}

pub fn on_a_local_branch(local: &Local, commits: &[AddedCommit]) -> anyhow::Result<Vec<Finding>> {
    let Some(remote) = &local.remote else {
        return Ok(Vec::new());
    };
    let branches: BTreeSet<&String> = local
        .default_branch
        .iter()
        .chain([&local.base_branch])
        .filter(|branch| local.on_branch.as_ref() != Some(branch))
        .collect();
    let mut findings = Vec::new();
    for branch in branches {
        let here = format!("refs/heads/{branch}");
        if git(&local.root, &["rev-parse", "--verify", "--quiet", &here])?.is_none() {
            continue;
        }
        let there = format!("{remote}/{branch}");
        let tracking = format!("refs/remotes/{there}");
        let pushed = match git(
            &local.root,
            &["rev-parse", "--verify", "--quiet", &tracking],
        )? {
            Some(tip) => commits_in(local, &tip)?,
            None => BTreeSet::new(),
        };
        let held = commits_in(local, &here)?;
        findings.extend(
            commits
                .iter()
                .filter(|commit| held.contains(&commit.id))
                .map(|commit| {
                    let reason = if pushed.contains(&commit.id) {
                        format!("also on {there}, and not on {}", local.base)
                    } else {
                        format!("also on the local branch {branch}, and never pushed to {there}")
                    };
                    Finding::of(Check::OnALocalBranch, commit.human(), reason)
                }),
        );
    }
    Ok(findings)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HeadRepository {
    name_with_owner: String,
}

#[derive(Deserialize)]
struct Holding {
    commit: Commit,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Holdings {
    total_count: usize,
    nodes: Vec<Option<Holding>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenOne {
    number: u64,
    head_ref_name: String,
    head_ref_oid: String,
    head_repository: Option<HeadRepository>,
    commits: Holdings,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    pull_requests: Page<OpenOne>,
}

struct Own {
    number: Option<u64>,
    names: Vec<String>,
    repository: Option<String>,
    head: Option<String>,
}

impl Own {
    fn of(local: &Local) -> anyhow::Result<Own> {
        let Some(branch) = &local.on_branch else {
            return Ok(Own {
                number: None,
                names: Vec::new(),
                repository: None,
                head: Some(local.head.clone()),
            });
        };
        let of_branch = format!("refs/heads/{branch}");
        let pushed_as = git(
            &local.root,
            &["for-each-ref", "--format=%(push:remoteref)", &of_branch],
        )?;
        let pushed_as =
            pushed_as.and_then(|name| Some(name.strip_prefix("refs/heads/")?.to_owned()));
        let url = pushed_to(&local.root, branch)?;
        Ok(Own {
            number: checked_out_by_number(&local.root, branch)?,
            names: pushed_as.into_iter().chain([branch.clone()]).collect(),
            repository: url
                .as_deref()
                .and_then(repository_at)
                .map(|(owner, name)| format!("{owner}/{name}")),
            head: None,
        })
    }

    fn is(&self, open: &OpenOne) -> bool {
        let from_here = match (&self.repository, &open.head_repository) {
            (Some(own), Some(head)) => own.eq_ignore_ascii_case(&head.name_with_owner),
            _ => true,
        };
        self.number == Some(open.number)
            || self.head.as_ref() == Some(&open.head_ref_oid)
            || (from_here && self.names.contains(&open.head_ref_name))
    }
}

fn open_ones(checkout: &Checkout<'_>, local: &Local) -> anyhow::Result<List<OpenOne>> {
    let gh = checkout.gh.asking_about(crate::NAME, ["change"]);
    let mut open: List<OpenOne> = List::unread();
    for _ in 0..MOST_PAGES {
        let cursors = [open.cursor("after")];
        let answer: OfRepository<Listed> = asked(&gh, &local.root, OPEN, &[], &cursors)?;
        open.takes(Some(answer.repository.pull_requests));
        if !open.is_unfinished() {
            break;
        }
    }
    let own = Own::of(local)?;
    open.items.retain(|one| !own.is(one));
    Ok(open)
}

pub fn on_an_open_pull_request(
    checkout: &Checkout<'_>,
    local: &Local,
    commits: &[AddedCommit],
    found: &mut Found,
) {
    let open = match open_ones(checkout, local) {
        Ok(open) => open,
        Err(error) => {
            found.leaves_out(format!("commits of open pull requests: {error:#}"));
            return;
        }
    };
    if let Some(cut) = open.cut("open pull requests") {
        found.leaves_out(cut);
    }
    let mut holders: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for one in &open.items {
        let read: Vec<&Holding> = one.commits.nodes.iter().flatten().collect();
        if read.len() < one.commits.total_count {
            found.leaves_out(format!(
                "all commits of the open pull request #{}: {} of {} were read",
                one.number,
                read.len(),
                one.commits.total_count
            ));
        }
        for holding in read {
            holders
                .entry(&holding.commit.oid)
                .or_default()
                .push(format!("#{}", one.number));
        }
    }
    found.findings.extend(commits.iter().filter_map(|commit| {
        let numbers = holders.get(commit.id.as_str())?;
        let reason = match numbers.as_slice() {
            [only] => format!("also on the open pull request {only}"),
            several => format!("also on the open pull requests {}", several.join(", ")),
        };
        Some(Finding::of(
            Check::OnAnOpenPullRequest,
            commit.human(),
            reason,
        ))
    }));
}

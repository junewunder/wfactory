use std::path::Path;
use std::process::Command;

use anyhow::{Context, bail};
use serde::Deserialize;
use wf::Checkout;

use crate::reading::{List, MOST_PAGES, OfRepository, Page, asked};

const DEFAULT_REMOTE: &str = "origin";
const OF_BRANCH: &str = "query=query PullRequestsOfBranch($owner:String!,$name:String!,$headOwner:String!,$headName:String!,$branch:String!,$found:String){\
    head:repository(owner:$headOwner,name:$headName){nameWithOwner} \
    repository(owner:$owner,name:$name){pullRequests(headRefName:$branch,states:OPEN,first:100,after:$found){totalCount pageInfo{hasNextPage endCursor} nodes{number baseRefName headRepository{nameWithOwner}}}}}";

const OF_NUMBER: &str = "query=query BaseOfPullRequest($owner:String!,$name:String!,$number:Int!){\
    repository(owner:$owner,name:$name){pullRequest(number:$number){number baseRefName headRepository{nameWithOwner}}}}";

#[derive(PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Named {
    name_with_owner: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Found {
    number: u64,
    base_ref_name: Option<String>,
    head_repository: Option<Named>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    pull_requests: Page<Found>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Numbered {
    pull_request: Found,
}

struct OpenOnes {
    found: Vec<Found>,
    of: String,
    cut: Option<String>,
}

#[derive(Deserialize)]
struct Answer {
    head: Named,
    repository: Listed,
}

fn git(root: &Path, args: &[&str]) -> anyhow::Result<Option<String>> {
    let ran = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .context("cannot run git")?;
    let said = String::from_utf8_lossy(&ran.stdout).trim().to_owned();
    Ok((ran.status.success() && !said.is_empty()).then_some(said))
}

pub fn repository_at(url: &str) -> Option<(&str, &str)> {
    let path = match url.split_once("://") {
        Some((_, rest)) => rest.split_once('/')?.1,
        None => url.split_once(':')?.1,
    };
    let path = path.trim_matches('/');
    let (owner, name) = path.strip_suffix(".git").unwrap_or(path).split_once('/')?;
    (!owner.is_empty() && !name.is_empty() && !name.contains('/')).then_some((owner, name))
}

fn pushed_to(root: &Path, branch: &str) -> anyhow::Result<Option<String>> {
    let of_branch = format!("refs/heads/{branch}");
    let configured = git(
        root,
        &["for-each-ref", "--format=%(push:remotename)", &of_branch],
    )?;
    let remote = configured.as_deref().unwrap_or(DEFAULT_REMOTE);
    let named = git(root, &["remote", "get-url", "--push", remote])?;
    match (named, configured) {
        (None, Some(url)) => git(root, &["ls-remote", "--get-url", &url]),
        (named, _) => Ok(named),
    }
}

fn checked_out_by_number(root: &Path, branch: &str) -> anyhow::Result<Option<u64>> {
    let merge = git(
        root,
        &["config", "--get", &format!("branch.{branch}.merge")],
    )?;
    Ok(merge.and_then(|merge| {
        merge
            .strip_prefix("refs/pull/")?
            .strip_suffix("/head")?
            .parse()
            .ok()
    }))
}

fn open_ones_from(checkout: &Checkout<'_>, branch: &str) -> anyhow::Result<OpenOnes> {
    let root = checkout.root;
    let url = pushed_to(root, branch)?;
    let head = url
        .as_deref()
        .map(|url| {
            repository_at(url).with_context(|| {
                format!(
                    "cannot tell which repository the branch {branch} is pushed to from the remote git has for it"
                )
            })
        })
        .transpose()?;
    let (flag, owner, name) = match head {
        Some((owner, name)) => (
            "-f",
            format!("headOwner={owner}"),
            format!("headName={name}"),
        ),
        None => (
            "-F",
            String::from("headOwner={owner}"),
            String::from("headName={repo}"),
        ),
    };
    let of_branch = format!("branch={branch}");
    let variables = [flag, &owner, flag, &name, "-f", &of_branch];
    let mut listed: List<Found> = List::unread();
    let mut head = None;
    for _ in 0..MOST_PAGES {
        let cursors = [listed.cursor("found")];
        let answer: Answer = asked(checkout.gh, root, OF_BRANCH, &variables, &cursors)
            .with_context(|| format!("cannot look up the pull request of the branch {branch}"))?;
        listed.takes(Some(answer.repository.pull_requests));
        head = Some(answer.head);
        if !listed.is_unfinished() {
            break;
        }
    }
    let cut = listed.cut("open pull requests");
    Ok(OpenOnes {
        found: listed
            .items
            .into_iter()
            .filter(|found| found.head_repository == head)
            .collect(),
        of: head.map(|head| head.name_with_owner).unwrap_or_default(),
        cut,
    })
}

pub fn pull_request_of_the_branch(checkout: &Checkout<'_>) -> anyhow::Result<u64> {
    let root = checkout.root;
    let branch = git(root, &["symbolic-ref", "--quiet", "--short", "HEAD"])?
        .context("HEAD is on no branch here, so give the pull request's number")?;
    if let Some(number) = checked_out_by_number(root, &branch)? {
        return Ok(number);
    }
    let OpenOnes { found, of, cut } =
        open_ones_from(checkout, &branch).context("give the pull request's number")?;
    match (found.as_slice(), cut) {
        ([one], None) => Ok(one.number),
        ([], None) => bail!(
            "no open pull request comes from the branch {branch} of {of}: open one, or give the number of another"
        ),
        (_, Some(cut)) => bail!(
            "cannot tell which pull request comes from the branch {branch} of {of}, since {cut}: give its number"
        ),
        (several, None) => bail!(
            "the branch {branch} of {of} has several open pull requests: give one of {}",
            several
                .iter()
                .map(|found| found.number.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

pub fn base_of_the_pull_request(
    checkout: &Checkout<'_>,
    branch: &str,
) -> anyhow::Result<Option<String>> {
    if let Some(number) = checked_out_by_number(checkout.root, branch)? {
        let number = format!("number={number}");
        let answer: OfRepository<Numbered> =
            asked(checkout.gh, checkout.root, OF_NUMBER, &["-F", &number], &[])?;
        return Ok(answer.repository.pull_request.base_ref_name);
    }
    let OpenOnes { found, cut, .. } = open_ones_from(checkout, branch)?;
    if let Some(cut) = cut {
        bail!(cut);
    }
    let mut bases: Vec<String> = found
        .into_iter()
        .filter_map(|found| found.base_ref_name)
        .collect();
    bases.sort();
    bases.dedup();
    if bases.len() > 1 {
        bail!(
            "it has open pull requests into several: {}",
            bases.join(", ")
        );
    }
    Ok(bases.pop())
}

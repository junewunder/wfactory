use std::path::Path;
use std::process::Command;

use anyhow::{Context, bail};
use serde::Deserialize;
use wf::Checkout;

use crate::reading::{List, MOST_PAGES, Page, asked};

pub const DEFAULT_REMOTE: &str = "origin";
const OF_BRANCH: &str = "query=query PullRequestsOfBranch($owner:String!,$name:String!,$headOwner:String!,$headName:String!,$branch:String!,$state:PullRequestState!,$found:String){\
    head:repository(owner:$headOwner,name:$headName){nameWithOwner} \
    repository(owner:$owner,name:$name){pullRequests(headRefName:$branch,states:[$state],first:100,after:$found){totalCount pageInfo{hasNextPage endCursor} nodes{number headRepository{nameWithOwner}}}}}";

#[derive(Clone, Copy)]
pub enum Which {
    Open,
    Merged,
}

impl Which {
    fn word(self) -> &'static str {
        match self {
            Which::Open => "open",
            Which::Merged => "merged",
        }
    }
}

#[derive(PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Named {
    name_with_owner: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Found {
    number: u64,
    head_repository: Option<Named>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    pull_requests: Page<Found>,
}

#[derive(Deserialize)]
struct Answer {
    head: Named,
    repository: Listed,
}

pub fn git(root: &Path, args: &[&str]) -> anyhow::Result<Option<String>> {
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
    for key in ["pushurl", "url"] {
        let written = git(
            root,
            &["config", "--get", &format!("remote.{remote}.{key}")],
        )?;
        if let Some(written) = written {
            if repository_at(&written).is_some() {
                return Ok(Some(written));
            }
            break;
        }
    }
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

pub fn pull_request_of_the_branch(checkout: &Checkout<'_>, which: Which) -> anyhow::Result<u64> {
    let root = checkout.root;
    let branch = git(root, &["symbolic-ref", "--quiet", "--short", "HEAD"])?
        .context("HEAD is on no branch here, so give the pull request's number")?;
    if let Some(number) = checked_out_by_number(root, &branch)? {
        return Ok(number);
    }
    let url = pushed_to(root, &branch)?;
    let head = url
        .as_deref()
        .map(|url| {
            repository_at(url).with_context(|| {
                format!(
                    "cannot tell which repository the branch {branch} is pushed to from the remote git has for it: give the pull request's number"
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
    let word = which.word();
    let state = format!("state={}", word.to_uppercase());
    let variables = [flag, &owner, flag, &name, "-f", &of_branch, "-f", &state];
    let mut found: List<Found> = List::unread();
    let mut of_head = Vec::new();
    let mut pushed = String::new();
    for _ in 0..MOST_PAGES {
        let cursors = [found.cursor("found")];
        let answer: Answer = asked(checkout.gh, root, OF_BRANCH, &variables, &cursors)
            .with_context(|| {
                format!("cannot look up the pull request of the branch {branch}: give its number")
            })?;
        found.takes(Some(answer.repository.pull_requests));
        of_head = found
            .items
            .iter()
            .filter(|found| found.head_repository.as_ref() == Some(&answer.head))
            .map(|found| found.number)
            .collect();
        pushed = answer.head.name_with_owner;
        if !found.is_unfinished() {
            break;
        }
    }
    match (
        of_head.as_slice(),
        found.cut(&format!("{word} pull requests")),
    ) {
        ([number], None) => Ok(*number),
        ([], None) => bail!(
            "no {word} pull request comes from the branch {branch} of {pushed}: {}give the number of another",
            match which {
                Which::Open => "open one, or ",
                Which::Merged => "",
            }
        ),
        (_, Some(cut)) => bail!(
            "cannot tell which pull request comes from the branch {branch} of {pushed}, since {cut}: give its number"
        ),
        (several, None) => bail!(
            "the branch {branch} of {pushed} has several {word} pull requests: give one of {}",
            several
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

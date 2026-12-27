use std::path::Path;
use std::process::Command;

use anyhow::{Context, bail};
use serde::Deserialize;
use wf::{Checkout, SignedDuration, Timestamp};

use crate::reading::{About, Commit, List, MOST_PAGES, Nodes, OfRepository, Page, asked};

const MOVES_READ: &str = "--max-count=20";
const BY_A_PUSH: &str = " update by push";
const GITHUB_SHOWS_A_PUSH_WITHIN: SignedDuration = SignedDuration::from_mins(5);

pub const NUMBER: &str =
    "The pull request's number. Without it, the open one of the branch checked out here";
pub const DEFAULT_REMOTE: &str = "origin";
const OF_BRANCH: &str = "query=query PullRequestsOfBranch($owner:String!,$name:String!,$headOwner:String!,$headName:String!,$branch:String!,$state:PullRequestState!,$found:String){\
    head:repository(owner:$headOwner,name:$headName){nameWithOwner} \
    repository(owner:$owner,name:$name){pullRequests(headRefName:$branch,states:[$state],first:100,after:$found){totalCount pageInfo{hasNextPage endCursor} nodes{number baseRefName headRefOid headRepository{nameWithOwner}}}}}";

const OF_NUMBER: &str = "query=query BaseOfPullRequest($owner:String!,$name:String!,$number:Int!){\
    repository(owner:$owner,name:$name){pullRequest(number:$number){number baseRefName headRepository{nameWithOwner}}}}";

#[derive(Clone, Copy)]
enum Which {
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

const EVER_OF_BRANCH: &str = "query=query PullRequestsEverOfBranch($owner:String!,$name:String!,$headOwner:String!,$headName:String!,$branch:String!){\
    head:repository(owner:$headOwner,name:$headName){nameWithOwner} \
    repository(owner:$owner,name:$name){pullRequests(headRefName:$branch,first:20,orderBy:{field:CREATED_AT,direction:DESC}){nodes{\
    number url state baseRefName headRefOid headRepository{nameWithOwner} mergeCommit{oid} commits(first:100){nodes{commit{oid}}}}}}}";

const EVER_OF_NUMBER: &str = "query=query PullRequestCheckedOut($owner:String!,$name:String!,$number:Int!){\
    repository(owner:$owner,name:$name){pullRequest(number:$number){\
    number url state baseRefName headRefOid headRepository{nameWithOwner} mergeCommit{oid} commits(first:100){nodes{commit{oid}}}}}}";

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
    head_ref_oid: Option<String>,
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

struct ComingFrom {
    found: Vec<Found>,
    of: String,
    cut: Option<String>,
}

#[derive(Deserialize)]
struct Answer {
    head: Named,
    repository: Listed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stands {
    Open,
    Merged,
    Closed,
}

#[derive(Deserialize)]
struct OfCommit {
    commit: Commit,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfBranch {
    pub number: u64,
    pub url: String,
    state: String,
    pub base_ref_name: String,
    pub head_ref_oid: String,
    head_repository: Option<Named>,
    merge_commit: Option<Commit>,
    commits: Nodes<OfCommit>,
}

impl OfBranch {
    pub fn stands(&self) -> Stands {
        match self.state.as_str() {
            "OPEN" => Stands::Open,
            "MERGED" => Stands::Merged,
            _ => Stands::Closed,
        }
    }

    pub fn merged_as(&self) -> Option<&str> {
        self.merge_commit.as_ref().map(|commit| commit.oid.as_str())
    }

    pub fn commits(&self) -> impl Iterator<Item = &str> {
        let listed = self.commits.nodes.iter().flatten();
        listed.map(|listed| listed.commit.oid.as_str())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListedEver {
    pull_requests: Nodes<OfBranch>,
}

#[derive(Deserialize)]
struct EverAnswer {
    head: Named,
    repository: ListedEver,
}

pub fn contains(root: &Path, tip: &str, commit: &str) -> anyhow::Result<bool> {
    let ran = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["merge-base", "--is-ancestor", commit, tip])
        .output()
        .context("cannot run git")?;
    Ok(ran.status.success())
}

pub fn pull_requests_ever_of(
    checkout: &Checkout<'_>,
    branch: &str,
) -> anyhow::Result<Vec<OfBranch>> {
    let (gh, root) = (checkout.gh, checkout.root);
    if let Some(number) = checked_out_by_number(root, branch)? {
        let number = format!("number={number}");
        let answer: About<OfBranch> = asked(gh, root, EVER_OF_NUMBER, &["-F", &number], &[])?;
        return Ok(vec![answer.repository.pull_request]);
    }
    let url = pushed_to(root, branch)?;
    let Some((owner, name)) = url.as_deref().and_then(repository_at) else {
        return Ok(Vec::new());
    };
    let (owner, name) = (format!("headOwner={owner}"), format!("headName={name}"));
    let of_branch = format!("branch={branch}");
    let variables = ["-f", &owner, "-f", &name, "-f", &of_branch];
    let EverAnswer { head, repository } = asked(gh, root, EVER_OF_BRANCH, &variables, &[])?;
    let found = repository.pull_requests.nodes.into_iter().flatten();
    Ok(found
        .filter(|one| one.head_repository.as_ref() == Some(&head))
        .collect())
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

fn push_remote(root: &Path, branch: &str) -> anyhow::Result<Option<String>> {
    let of_branch = format!("refs/heads/{branch}");
    git(
        root,
        &["for-each-ref", "--format=%(push:remotename)", &of_branch],
    )
}

pub fn a_push_from_here_replaced(
    root: &Path,
    branch: &str,
    head: &str,
    now: Timestamp,
) -> anyhow::Result<bool> {
    let remote = push_remote(root, branch)?;
    let remote = remote.as_deref().unwrap_or(DEFAULT_REMOTE);
    let tracking = format!("refs/remotes/{remote}/{branch}");
    let moves = git(
        root,
        &[
            "log",
            "--no-show-signature",
            "--walk-reflogs",
            MOVES_READ,
            "--date=unix",
            "--format=%H %gd %gs",
            &tracking,
            "--",
        ],
    )?;
    let Some(moves) = moves else {
        return Ok(false);
    };
    let mut moves = moves.lines();
    let Some((pushed, how)) = moves.next().and_then(|newest| newest.split_once(' ')) else {
        return Ok(false);
    };
    let at = how
        .strip_suffix(BY_A_PUSH)
        .and_then(|moved| moved.strip_suffix('}')?.rsplit_once("@{"))
        .and_then(|(_, at)| Timestamp::from_second(at.parse().ok()?).ok());
    let just_now = at.is_some_and(|at| now.duration_since(at) < GITHUB_SHOWS_A_PUSH_WITHIN);
    Ok(just_now && pushed != head && moves.any(|earlier| earlier.starts_with(head)))
}

pub fn as_written(root: &Path, remote: &str) -> anyhow::Result<Option<String>> {
    for key in ["pushurl", "url"] {
        let written = git(
            root,
            &["config", "--get", &format!("remote.{remote}.{key}")],
        )?;
        if written.is_some() {
            return Ok(written);
        }
    }
    Ok(None)
}

pub fn pushed_to(root: &Path, branch: &str) -> anyhow::Result<Option<String>> {
    let configured = push_remote(root, branch)?;
    let remote = configured.as_deref().unwrap_or(DEFAULT_REMOTE);
    let names_one = |url: &String| repository_at(url).is_some();
    let named = git(root, &["remote", "get-url", "--push", remote])?;
    let used = match (named, &configured) {
        (None, Some(url)) => git(root, &["ls-remote", "--get-url", url])?,
        (named, _) => named,
    };
    if used.as_ref().is_some_and(names_one) {
        return Ok(used);
    }
    Ok(as_written(root, remote)?.filter(names_one).or(used))
}

pub fn checked_out_by_number(root: &Path, branch: &str) -> anyhow::Result<Option<u64>> {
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

fn names_a_push_remote(root: &Path, branch: &str) -> anyhow::Result<bool> {
    for key in [
        format!("branch.{branch}.pushRemote"),
        String::from("remote.pushDefault"),
    ] {
        if git(root, &["config", "--get", &key])?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn ones_from(checkout: &Checkout<'_>, which: Which, branch: &str) -> anyhow::Result<ComingFrom> {
    let url = pushed_to(checkout.root, branch)?;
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
    ones_of(checkout, which, head, branch)
}

fn ones_of(
    checkout: &Checkout<'_>,
    which: Which,
    head: Option<(&str, &str)>,
    branch: &str,
) -> anyhow::Result<ComingFrom> {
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
    let mut listed: List<Found> = List::unread();
    let mut head = None;
    for _ in 0..MOST_PAGES {
        let cursors = [listed.cursor("found")];
        let answer: Answer = asked(checkout.gh, checkout.root, OF_BRANCH, &variables, &cursors)
            .with_context(|| format!("cannot look up the pull request of the branch {branch}"))?;
        listed.takes(Some(answer.repository.pull_requests));
        head = Some(answer.head);
        if !listed.is_unfinished() {
            break;
        }
    }
    let cut = listed.cut(&format!("{word} pull requests"));
    Ok(ComingFrom {
        found: listed
            .items
            .into_iter()
            .filter(|found| found.head_repository == head)
            .collect(),
        of: head.map(|head| head.name_with_owner).unwrap_or_default(),
        cut,
    })
}

fn numbers_of(found: &[Found]) -> String {
    let numbers: Vec<String> = found.iter().map(|one| one.number.to_string()).collect();
    numbers.join(", ")
}

pub fn branch_here(root: &Path) -> anyhow::Result<Option<String>> {
    git(root, &["symbolic-ref", "--quiet", "--short", "HEAD"])
}

pub fn pull_request_meant(checkout: &Checkout<'_>, number: Option<u64>) -> anyhow::Result<u64> {
    match number {
        Some(number) => Ok(number),
        None => pull_request_of(checkout, &branch_checked_out(checkout.root)?),
    }
}

pub fn merged_one_meant(checkout: &Checkout<'_>, number: Option<u64>) -> anyhow::Result<u64> {
    match number {
        Some(number) => Ok(number),
        None => the_one_from(checkout, Which::Merged, &branch_checked_out(checkout.root)?),
    }
}

pub fn one_to_merge(checkout: &Checkout<'_>, number: Option<u64>) -> anyhow::Result<u64> {
    let root = checkout.root;
    let by_its_branch = match (number, branch_here(root)?) {
        (None, Some(branch)) if checked_out_by_number(root, &branch)?.is_none() => branch,
        _ => return pull_request_meant(checkout, number),
    };
    let open = ones_from(checkout, Which::Open, &by_its_branch)
        .context("give the pull request's number")?;
    if open.found.is_empty() && open.cut.is_none() {
        let commit = git(root, &["rev-parse", "HEAD"])?;
        let merged = ones_from(checkout, Which::Merged, &by_its_branch)?;
        let ended_here = |one: &&Found| commit.is_some() && one.head_ref_oid == commit;
        if let Some(one) = merged.found.iter().find(ended_here) {
            return Ok(one.number);
        }
    }
    the_only(open, Which::Open, &by_its_branch)
}

pub fn branch_checked_out(root: &Path) -> anyhow::Result<String> {
    branch_here(root)?.context("HEAD is on no branch here, so give the pull request's number")
}

pub fn pull_request_of(checkout: &Checkout<'_>, branch: &str) -> anyhow::Result<u64> {
    the_one_from(checkout, Which::Open, branch)
}

fn the_one_from(checkout: &Checkout<'_>, which: Which, branch: &str) -> anyhow::Result<u64> {
    let root = checkout.root;
    if let Some(number) = checked_out_by_number(root, branch)? {
        return Ok(number);
    }
    let coming = ones_from(checkout, which, branch).context("give the pull request's number")?;
    the_only(coming, which, branch)
}

fn the_only(coming: ComingFrom, which: Which, branch: &str) -> anyhow::Result<u64> {
    let ComingFrom { found, of, cut } = coming;
    let word = which.word();
    let or_else = match which {
        Which::Open => "open one, or ",
        Which::Merged => "",
    };
    match (found.as_slice(), cut) {
        ([one], None) => Ok(one.number),
        ([], None) => bail!(
            "no {word} pull request comes from the branch {branch} of {of}: {or_else}give the number of another"
        ),
        (_, Some(cut)) => bail!(
            "cannot tell which pull request comes from the branch {branch} of {of}, since {cut}: give its number"
        ),
        (several, None) => bail!(
            "the branch {branch} of {of} has several {word} pull requests: give one of {}",
            numbers_of(several)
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
    let ComingFrom { found, cut, .. } = ones_from(checkout, Which::Open, branch)?;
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

pub struct PushedHead {
    remote: String,
    pub branch: String,
    pub repository: String,
    pub open: Option<u64>,
}

impl PushedHead {
    pub fn of_the_branch(checkout: &Checkout<'_>) -> anyhow::Result<PushedHead> {
        let root = checkout.root;
        let local = branch_here(root)?.context(
            "HEAD is on no branch here, and a pull request comes from a branch: make one with git switch -c NAME",
        )?;
        if let Some(number) = checked_out_by_number(root, &local)?
            && !names_a_push_remote(root, &local)?
        {
            bail!(
                "the branch {local} was checked out from pull request {number}, and git has no place to push it to: set one with git config branch.{local}.pushRemote REMOTE"
            );
        }
        let ask = |field: &str| {
            let of_branch = format!("refs/heads/{local}");
            git(root, &["for-each-ref", field, &of_branch])
        };
        let remote =
            ask("--format=%(push:remotename)")?.unwrap_or_else(|| DEFAULT_REMOTE.to_owned());
        let by_refspec = ask("--format=%(push:remoteref)")?
            .and_then(|named| named.strip_prefix("refs/heads/").map(str::to_owned));
        let by_default = ask("--format=%(push)")?.and_then(|tracked| {
            let of_remote = format!("refs/remotes/{remote}/");
            tracked.strip_prefix(&of_remote).map(str::to_owned)
        });
        let branch = by_refspec.or(by_default).unwrap_or_else(|| local.clone());
        let urls = [pushed_to(root, &local)?, Some(remote.clone())];
        let (owner, name) = urls
            .iter()
            .flatten()
            .find_map(|url| repository_at(url))
            .with_context(|| {
                format!(
                    "cannot tell which GitHub repository git pushes the branch {local} to: point the remote {remote} at one, such as https://github.com/OWNER/REPO"
                )
            })?;
        let ComingFrom { found, of, cut } =
            ones_of(checkout, Which::Open, Some((owner, name)), &branch)?;
        let open = match (found.as_slice(), cut) {
            ([], None) => None,
            ([one], None) => Some(one.number),
            (_, Some(cut)) => {
                bail!("cannot tell which pull request comes from the branch {branch}, since {cut}")
            }
            (several, None) => bail!(
                "the branch {branch} has several open pull requests, {}: close all but one of them",
                numbers_of(several)
            ),
        };
        Ok(PushedHead {
            remote,
            branch,
            repository: of,
            open,
        })
    }

    pub fn named_for(&self, base_repository: &str) -> String {
        match self.repository.split_once('/') {
            Some((owner, _)) if !self.repository.eq_ignore_ascii_case(base_repository) => {
                format!("{owner}:{}", self.branch)
            }
            _ => self.branch.clone(),
        }
    }

    pub fn push(&self, root: &Path, commit: &str) -> anyhow::Result<()> {
        let to = format!("{commit}:refs/heads/{}", self.branch);
        let ran = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["push", &self.remote, &to])
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .context("cannot run git")?;
        anyhow::ensure!(
            ran.status.success(),
            "git push {} did not push the branch {}, and no pull request was opened or changed. It is never forced: if the branch there has commits this one lacks, bring them in first. git said:\n{}",
            self.remote,
            self.branch,
            String::from_utf8_lossy(&ran.stderr).trim()
        );
        Ok(())
    }
}

pub struct CommitHere {
    pub commit: String,
    pub tree: String,
}

pub fn commit_here(root: &Path) -> anyhow::Result<CommitHere> {
    let named = |rev: &str| {
        git(root, &["rev-parse", "--verify", "--quiet", rev])?
            .context("this branch has no commit yet")
    };
    Ok(CommitHere {
        commit: named("HEAD^{commit}")?,
        tree: named("HEAD^{tree}")?,
    })
}

pub fn not_committed(root: &Path) -> anyhow::Result<Vec<String>> {
    let status = git(root, &["status", "--porcelain", "--untracked-files=all"])?;
    Ok(status
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.trim_start().split_once(' '))
        .map(|(_, path)| path.trim_start().to_owned())
        .collect())
}

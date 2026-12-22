use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use serde::Deserialize;
use store::Store;
use tracker::{Claim, Fence, FencePullRequest, Tracker};

use crate::git::{AUTHOR, Git};
use crate::pull_request::{LISTED_FOR_A_BRANCH, is_ancestor, open_for};
use crate::{Error, Gh, Repo};

pub const YOUNG_CLAIM: SignedDuration = SignedDuration::from_mins(15);
pub const FENCE_ROUNDS: u32 = 3;
pub const CLAIM_TRAILER: &str = "Wf-Claim";
pub const CLAIM_BY_TRAILER: &str = "Wf-Claimed-By";
pub const CLAIM_CUT_FROM_TRAILER: &str = "Wf-Claim-Cut-From";
const ANOTHER_REPOSITORY: &str = "another repository";

pub(crate) fn start_of(
    git: &Git,
    dir: &Path,
    remote: &str,
    fence: &Fence,
) -> Result<String, Error> {
    let local = format!("refs/heads/{}", fence.branch);
    let tracking = format!("refs/remotes/{remote}/{}", fence.branch);
    for candidate in [local, tracking] {
        let Ok(tip) = git.run(dir, &["rev-parse", "--verify", "--quiet", &candidate]) else {
            continue;
        };
        if is_ancestor(git, dir, &fence.claim, &tip)? {
            return Ok(tip);
        }
    }
    Ok(fence.claim.clone())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClaimSeen {
    pub(crate) commit: String,
    pub(crate) at: Timestamp,
}

pub(crate) fn newest_claim(
    git: &Git,
    dir: &Path,
    key: &str,
    tip: &str,
) -> Result<Option<ClaimSeen>, Error> {
    for walk in ["--first-parent", "--topo-order"] {
        if let Some(seen) = first_claim_in_walk(git, dir, key, tip, walk)? {
            return Ok(Some(seen));
        }
    }
    Ok(None)
}

pub(crate) fn branch_tips_claims_were_cut_from(
    git: &Git,
    dir: &Path,
    key: &str,
    [head, claim]: [&str; 2],
    onto: &str,
) -> Result<Vec<String>, Error> {
    let trailer = format!("{CLAIM_TRAILER}: {key}");
    let grep = format!("--grep={trailer}");
    let format =
        format!("--format=%H %(trailers:key={CLAIM_CUT_FROM_TRAILER},valueonly,separator=%x20)");
    let shown = git.run(
        dir,
        &[
            "log",
            "--ignore-missing",
            "--fixed-strings",
            "--regexp-ignore-case",
            &grep,
            &format,
            head,
            claim,
            "--not",
            onto,
        ],
    )?;
    let mut tips = Vec::new();
    for line in shown.lines() {
        let Some((commit, cut_from)) = line.split_once(' ') else {
            continue;
        };
        let raw = git.bytes(dir, &["cat-file", "commit", commit], None)?;
        let object = CommitObject::parse(&raw);
        if object.parents.first().map(String::as_str) == Some(cut_from.trim())
            && object.is_empty_claim(git, dir, &trailer)?
        {
            tips.extend(object.parents);
        }
    }
    Ok(tips)
}

fn first_claim_in_walk(
    git: &Git,
    dir: &Path,
    key: &str,
    tip: &str,
    walk: &str,
) -> Result<Option<ClaimSeen>, Error> {
    let trailer = format!("{CLAIM_TRAILER}: {key}");
    let grep = format!("--grep={trailer}");
    let shown = git.run(
        dir,
        &[
            "log",
            walk,
            "--fixed-strings",
            "--regexp-ignore-case",
            &grep,
            "--format=%H%x00%ct%x00%B%x1e",
            tip,
        ],
    )?;
    Ok(shown.split('\u{1e}').find_map(|record| {
        let mut fields = record.trim_start().splitn(3, '\0');
        let commit = fields.next()?.trim();
        let seconds: i64 = fields.next()?.trim().parse().ok()?;
        let body = fields.next()?;
        body.lines()
            .any(|line| line.trim().eq_ignore_ascii_case(&trailer))
            .then(|| ClaimSeen {
                commit: commit.to_owned(),
                at: Timestamp::from_second(seconds).unwrap_or(Timestamp::UNIX_EPOCH),
            })
    }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Spliced {
    Onto { tip: String, claims_dropped: usize },
    Conflict,
}

pub(crate) fn splice(
    git: &Git,
    dir: &Path,
    key: Option<&str>,
    onto: &str,
    dropped: &[String],
    head: &str,
) -> Result<Spliced, Error> {
    let mut own = vec!["rev-list", "--reverse", "--topo-order", head, "--not", onto];
    own.extend(dropped.iter().map(String::as_str));
    let listed = git.run(dir, &own)?;
    let in_range: BTreeSet<&str> = listed.lines().collect();
    let attach = if !dropped.is_empty() || is_ancestor(git, dir, onto, head)? {
        None
    } else {
        let range = format!("{onto}..{head}");
        let chain = git.run(dir, &["rev-list", "--first-parent", "--parents", &range])?;
        attach_point(&chain, &in_range)
    };
    let merges_with = joined(git, dir, onto, dropped)?;
    let trailer = key.map(|key| format!("{CLAIM_TRAILER}: {key}"));
    let mut rewritten: BTreeMap<&str, String> = BTreeMap::new();
    let mut holding_onto: BTreeSet<String> = BTreeSet::from([onto.to_owned()]);
    let mut claims_dropped = 0;
    for commit in listed.lines() {
        let raw = git.bytes(dir, &["cat-file", "commit", commit], None)?;
        let object = CommitObject::parse(&raw);
        let mut parents: Vec<String> = Vec::new();
        for (at, parent) in object.parents.iter().enumerate() {
            let now = match rewritten.get(parent.as_str()) {
                _ if attach
                    .as_ref()
                    .is_some_and(|(attached, index)| attached == commit && *index == at) =>
                {
                    onto.to_owned()
                }
                Some(made) => made.clone(),
                None if !dropped.is_empty() && !is_ancestor(git, dir, parent, onto)? => {
                    onto.to_owned()
                }
                None => parent.clone(),
            };
            if !parents.contains(&now) {
                parents.push(now);
            }
        }
        let claims = match &trailer {
            Some(trailer) => object.is_empty_claim(git, dir, trailer)?,
            None => false,
        };
        let made = match parents.first() {
            Some(now) if claims => {
                claims_dropped += 1;
                now.clone()
            }
            _ if parents == object.parents => commit.to_owned(),
            _ => {
                let holds_onto = parents.iter().any(|parent| holding_onto.contains(parent));
                let tree = if holds_onto {
                    merged_tree(git, dir, &merges_with, commit)?
                } else {
                    Some(object.tree.clone())
                };
                let a_later_commit_may_settle_it = !dropped.is_empty() && commit != head;
                let tree = match tree {
                    Some(tree) => tree,
                    None if a_later_commit_may_settle_it => {
                        let holding = parents.iter().find(|parent| holding_onto.contains(*parent));
                        tree_of(git, dir, holding.map_or(onto, String::as_str))?
                    }
                    None => return Ok(Spliced::Conflict),
                };
                let made = object.write_with(git, dir, &tree, &parents)?;
                if holds_onto {
                    holding_onto.insert(made.clone());
                }
                made
            }
        };
        rewritten.insert(commit, made);
    }
    let tip = rewritten
        .get(head)
        .cloned()
        .unwrap_or_else(|| onto.to_owned());
    Ok(Spliced::Onto {
        tip,
        claims_dropped,
    })
}

fn joined(git: &Git, dir: &Path, onto: &str, dropped: &[String]) -> Result<String, Error> {
    if dropped.is_empty() {
        return Ok(onto.to_owned());
    }
    let mut parents = vec![onto];
    parents.extend(dropped.iter().map(String::as_str));
    commit_of(git, dir, &tree_of(git, dir, onto)?, &parents)
}

fn tree_of(git: &Git, dir: &Path, commit: &str) -> Result<String, Error> {
    Ok(git.run(dir, &["rev-parse", &format!("{commit}^{{tree}}")])?)
}

fn commit_of(git: &Git, dir: &Path, tree: &str, parents: &[&str]) -> Result<String, Error> {
    let mut args = AUTHOR.to_vec();
    args.extend(["commit-tree", tree, "-m", "dropped"]);
    for parent in parents {
        args.extend(["-p", parent]);
    }
    Ok(git.run(dir, &args)?)
}

pub(crate) fn without_replays(
    git: &Git,
    dir: &Path,
    onto: &str,
    cuts: &[String],
    replays: &BTreeSet<&str>,
    head: &str,
) -> Result<Option<String>, Error> {
    let mut own = vec!["rev-list", "--reverse", "--topo-order", head, "--not", onto];
    own.extend(cuts.iter().map(String::as_str));
    let listed = git.run(dir, &own)?;
    let mut rewritten: BTreeMap<&str, String> = BTreeMap::new();
    let mut undone_by: Vec<String> = Vec::new();
    let mut held: BTreeMap<&str, BTreeSet<usize>> = BTreeMap::new();
    for commit in listed.lines() {
        let raw = git.bytes(dir, &["cat-file", "commit", commit], None)?;
        let object = CommitObject::parse(&raw);
        let mut holds: BTreeSet<usize> = object
            .parents
            .iter()
            .filter_map(|parent| held.get(parent.as_str()))
            .flatten()
            .copied()
            .collect();
        let mut parents: Vec<String> = Vec::new();
        for parent in &object.parents {
            let now = rewritten.get(parent.as_str()).unwrap_or(parent);
            if !parents.contains(now) {
                parents.push(now.clone());
            }
        }
        let made = match (object.parents.first(), parents.first()) {
            (Some(before), Some(now)) if replays.contains(commit) => {
                holds.insert(undone_by.len());
                undone_by.push(commit_of(git, dir, &tree_of(git, dir, before)?, &[commit])?);
                now.clone()
            }
            (_, Some(now)) if !holds.is_empty() => {
                let undone = holds.iter().rev().filter_map(|at| undone_by.get(*at));
                let tree = match tree_after(git, dir, commit, undone)? {
                    Some(tree) => tree,
                    None if commit != head => tree_of(git, dir, now)?,
                    None => return Ok(None),
                };
                object.write_with(git, dir, &tree, &parents)?
            }
            _ => commit.to_owned(),
        };
        held.insert(commit, holds);
        rewritten.insert(commit, made);
    }
    Ok(Some(
        rewritten.remove(head).unwrap_or_else(|| head.to_owned()),
    ))
}

fn tree_after<'a>(
    git: &Git,
    dir: &Path,
    commit: &str,
    undone: impl Iterator<Item = &'a String>,
) -> Result<Option<String>, Error> {
    let mut tree = tree_of(git, dir, commit)?;
    for undo in undone {
        let so_far = commit_of(git, dir, &tree, &[commit])?;
        match merged_tree(git, dir, undo, &so_far)? {
            Some(merged) => tree = merged,
            None => return Ok(None),
        }
    }
    Ok(Some(tree))
}

fn attach_point(chain: &str, in_range: &BTreeSet<&str>) -> Option<(String, usize)> {
    let mut root = None;
    for line in chain.lines() {
        let mut ids = line.split_whitespace();
        let commit = ids.next()?;
        let parents: Vec<&str> = ids.collect();
        let merged_factory = parents
            .iter()
            .enumerate()
            .skip(1)
            .rfind(|(_, parent)| !in_range.contains(*parent));
        if let Some((at, _)) = merged_factory {
            return Some((commit.to_owned(), at));
        }
        root = (!parents.is_empty()).then(|| (commit.to_owned(), 0));
    }
    root
}

fn merged_tree(git: &Git, dir: &Path, onto: &str, commit: &str) -> Result<Option<String>, Error> {
    let args = ["merge-tree", "--write-tree", onto, commit];
    let merged = git.ran(dir, &args)?;
    match merged.code {
        Some(0) => Ok(Some(
            merged.stdout.lines().next().unwrap_or_default().to_owned(),
        )),
        Some(1) => Ok(None),
        _ => Err(crate::git::failed(dir, &args, &merged).into()),
    }
}

struct CommitObject<'a> {
    tree: String,
    parents: Vec<String>,
    kept_headers: Vec<&'a [u8]>,
    message: &'a [u8],
}

impl<'a> CommitObject<'a> {
    fn parse(raw: &'a [u8]) -> Self {
        let split = raw
            .windows(2)
            .position(|pair| pair == b"\n\n")
            .map_or((raw, &raw[raw.len()..]), |at| (&raw[..at], &raw[at + 2..]));
        let (headers, message) = split;
        let mut tree = String::new();
        let mut parents = Vec::new();
        let mut kept_headers: Vec<&[u8]> = Vec::new();
        let mut signature = false;
        for line in headers.split(|byte| *byte == b'\n') {
            if line.starts_with(b" ") {
                if !signature {
                    kept_headers.push(line);
                }
                continue;
            }
            signature = line.starts_with(b"gpgsig ") || line.starts_with(b"gpgsig-sha256 ");
            if let Some(oid) = line.strip_prefix(b"tree ") {
                tree = String::from_utf8_lossy(oid).into_owned();
            } else if let Some(oid) = line.strip_prefix(b"parent ") {
                parents.push(String::from_utf8_lossy(oid).into_owned());
            } else if !signature {
                kept_headers.push(line);
            }
        }
        Self {
            tree,
            parents,
            kept_headers,
            message,
        }
    }

    fn is_empty_claim(&self, git: &Git, dir: &Path, trailer: &str) -> Result<bool, Error> {
        let claims = String::from_utf8_lossy(self.message)
            .lines()
            .any(|line| line.trim().eq_ignore_ascii_case(trailer));
        let [parent] = self.parents.as_slice() else {
            return Ok(false);
        };
        Ok(claims && git.run(dir, &["rev-parse", &format!("{parent}^{{tree}}")])? == self.tree)
    }

    fn write_with(
        &self,
        git: &Git,
        dir: &Path,
        tree: &str,
        parents: &[String],
    ) -> Result<String, Error> {
        let args = [
            "hash-object",
            "-t",
            "commit",
            "--literally",
            "-w",
            "--stdin",
        ];
        let made = git.bytes(dir, &args, Some(&self.with(tree, parents)))?;
        Ok(String::from_utf8_lossy(&made).trim().to_owned())
    }

    fn with(&self, tree: &str, parents: &[String]) -> Vec<u8> {
        let mut written = format!("tree {tree}\n").into_bytes();
        for parent in parents {
            written.extend(format!("parent {parent}\n").bytes());
        }
        for header in &self.kept_headers {
            written.extend_from_slice(header);
            written.push(b'\n');
        }
        written.push(b'\n');
        written.extend_from_slice(self.message);
        written
    }
}

pub(crate) fn holds_at(
    git: &Git,
    dir: &Path,
    key: &str,
    claim: &str,
    tip: &str,
) -> Result<bool, Error> {
    Ok(newest_claim(git, dir, key, tip)?.is_some_and(|seen| seen.commit == claim))
}

pub(crate) fn fence_key(fence: &Fence) -> String {
    fence
        .key
        .clone()
        .unwrap_or_else(|| crate::issue_key(&fence.repo, fence.issue))
}

pub(crate) fn not_held(key: &str, branch: &str, tip: Option<&str>) -> String {
    match tip {
        Some(tip) => format!(
            "{branch} no longer holds this unit's claim on {key} as its newest: another holder took it over at {tip}, so the unit is dropped with nothing pushed"
        ),
        None => format!(
            "{branch} is gone from the remote, so this unit no longer holds {key}: the unit is dropped with nothing pushed"
        ),
    }
}

pub(crate) fn draft_closed(key: &str, recorded: &FencePullRequest, landing: bool) -> String {
    let landing = if landing {
        ", so landing opens no pull request in its place"
    } else {
        ""
    };
    format!(
        "pull request {}, which held {key}, was closed, and closing it lets the issue go{landing}: unpark the unit to take the issue again",
        recorded.url
    )
}

#[derive(Debug, Clone)]
pub struct Drafts {
    pub gh: Gh,
    pub repo: Repo,
    pub git_limit: std::time::Duration,
}

impl Drafts {
    pub fn close(
        &self,
        store: &Store,
        unit: tracker::UnitId,
        why: &str,
        now: Timestamp,
    ) -> Result<Option<FencePullRequest>, Error> {
        let Some(fence) = tracker::fence_of(store.sql()?, unit)? else {
            return Ok(None);
        };
        let gh = self.gh.impatient();
        let site = Site {
            git: Git::limited_to(self.git_limit),
            gh: &gh,
            repo: &self.repo,
            now,
        };
        match site.close_pull_request(&fence_key(&fence), &fence, why) {
            Ok(closed) => Ok(fence.pull_request.filter(|_| closed)),
            Err(error) => {
                crate::draft_close::failed(store, &fence, why, now)?;
                Err(error)
            }
        }
    }
}

pub fn closes_line(repo: &str, number: u64) -> String {
    format!("Closes {repo}#{number}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Held {
    Held,
    Lost { why: String },
    LetGo { why: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClosingFrom {
    Branch { head: String, url: String },
    Fork { url: String },
    AnotherRepository,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closing {
    pub number: u64,
    pub from: ClosingFrom,
    pub opened: Timestamp,
}

impl Closing {
    fn viewed(viewed: ClosingViewed, repo: &str, opened: Timestamp) -> Closing {
        let from = if !is_in(&viewed.url, repo) {
            ClosingFrom::AnotherRepository
        } else if viewed.is_cross_repository {
            ClosingFrom::Fork { url: viewed.url }
        } else {
            ClosingFrom::Branch {
                head: viewed.head_ref_name,
                url: viewed.url,
            }
        };
        Closing {
            number: viewed.number,
            from,
            opened,
        }
    }

    pub fn named(&self, now: Timestamp) -> String {
        let url = self
            .shown_url()
            .map_or_else(String::new, |url| format!(" ({url})"));
        format!(
            "pull request #{}{url}, opened {} ago from {}",
            self.number,
            age_in_words(now.duration_since(self.opened)),
            self.shown_head()
        )
    }

    pub(crate) fn shown_url(&self) -> Option<&str> {
        match &self.from {
            ClosingFrom::Branch { url, .. } | ClosingFrom::Fork { url } => Some(url),
            ClosingFrom::AnotherRepository => None,
        }
    }

    pub(crate) fn shown_head(&self) -> &str {
        match &self.from {
            ClosingFrom::Branch { head, .. } => head,
            ClosingFrom::Fork { .. } => "a fork",
            ClosingFrom::AnotherRepository => ANOTHER_REPOSITORY,
        }
    }

    pub(crate) fn is_from(&self, branch: &str) -> bool {
        matches!(&self.from, ClosingFrom::Branch { head, .. } if head == branch)
    }
}

fn repository_of(pull_request: &str) -> Option<&str> {
    let (_, path) = pull_request.split_once("://")?.1.split_once('/')?;
    let (repository, _) = path.split_once("/pull/")?;
    Some(repository)
}

fn is_in(pull_request: &str, repo: &str) -> bool {
    repository_of(pull_request).is_some_and(|repository| repository.eq_ignore_ascii_case(repo))
}

pub fn age_in_words(age: SignedDuration) -> String {
    let minutes = age.as_mins().max(0);
    match minutes {
        0 => String::from("less than a minute"),
        1 => String::from("1 minute"),
        2..120 => format!("{minutes} minutes"),
        120..2880 => format!("{} hours", minutes / 60),
        _ => format!("{} days", minutes / 1440),
    }
}

pub fn held_elsewhere(key: &str, closing: &Closing, now: Timestamp) -> String {
    let way_out = match closing.from {
        ClosingFrom::AnotherRepository => "look at what the issue's page on GitHub links to",
        ClosingFrom::Branch { .. } | ClosingFrom::Fork { .. } => {
            "close that pull request to let the issue go"
        }
    };
    format!(
        "{key} already has an open {} that closes it, so someone is working it: take another issue, or {way_out}",
        closing.named(now)
    )
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Ours<'a> {
    pub(crate) fence: Option<&'a Fence>,
    pub(crate) closing: Option<u64>,
}

fn young_claim(key: &str, branch: &str, age: SignedDuration) -> String {
    format!(
        "{branch} was claimed for {key} {} ago and has no pull request yet, so its holder is likely between its push and its pull request: it is left alone until its claim is {} old",
        age_in_words(age),
        age_in_words(YOUNG_CLAIM)
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CutFrom {
    BranchTip(String),
    ExistingWork(String),
}

#[derive(Clone, Copy)]
pub(crate) struct Site<'a> {
    pub(crate) git: Git<'static>,
    pub(crate) gh: &'a Gh,
    pub(crate) repo: &'a Repo,
    pub(crate) now: Timestamp,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClosingRefs {
    #[serde(default)]
    state: String,
    #[serde(default)]
    closed_by_pull_requests_references: Vec<ClosingRef>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Looked {
    pub closed: bool,
    pub closing: Vec<Closing>,
}

#[derive(Deserialize)]
struct ClosingRef {
    url: String,
}

#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
enum PullState {
    Open,
    Closed { merged: bool },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClosedListed {
    number: i64,
    is_cross_repository: bool,
    created_at: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClosingViewed {
    number: u64,
    url: String,
    state: String,
    head_ref_name: String,
    is_cross_repository: bool,
    created_at: String,
}

fn gh_answer(asked: &str, answer: &str, why: impl ToString) -> Error {
    Error::GhAnswer {
        asked: asked.to_owned(),
        answer: answer.to_owned(),
        why: why.to_string(),
    }
}

impl Site<'_> {
    fn dir(&self) -> &Path {
        &self.repo.root
    }

    fn remote(&self) -> &str {
        &self.repo.remote
    }

    fn tracking(&self, branch: &str) -> String {
        format!("refs/remotes/{}/{branch}", self.remote())
    }

    pub(crate) fn look(&self, repo: &str, number: u64) -> Result<Looked, Error> {
        let shown_number = number.to_string();
        let asked = format!("issue view {number} --json state,closedByPullRequestsReferences");
        let shown = self.gh.run(
            &self.repo.root,
            &[
                "issue",
                "view",
                &shown_number,
                "--repo",
                repo,
                "--json",
                "state,closedByPullRequestsReferences",
            ],
        )?;
        let refs: ClosingRefs =
            serde_json::from_str(&shown).map_err(|error| gh_answer(&asked, &shown, error))?;
        if refs.state.eq_ignore_ascii_case("CLOSED") {
            return Ok(Looked {
                closed: true,
                closing: Vec::new(),
            });
        }
        let mut open = Vec::new();
        for closing in refs.closed_by_pull_requests_references {
            let ours = is_in(&closing.url, repo);
            let asked = match ours {
                true => format!("pr view {}", closing.url),
                false => format!("pr view of one in {ANOTHER_REPOSITORY}"),
            };
            let viewed = self.gh.run(
                &self.repo.root,
                &[
                    "pr",
                    "view",
                    &closing.url,
                    "--json",
                    "number,url,state,headRefName,isCrossRepository,createdAt",
                ],
            );
            let shown = match repository_of(&closing.url).filter(|_| !ours) {
                Some(theirs) => viewed.map_err(|error| error.hiding(theirs, ANOTHER_REPOSITORY))?,
                None => viewed?,
            };
            let unread = self.gh.answer_in_an_error(&shown);
            let viewed: ClosingViewed =
                serde_json::from_str(&shown).map_err(|error| gh_answer(&asked, &unread, error))?;
            if !viewed.state.eq_ignore_ascii_case("OPEN") {
                continue;
            }
            let opened = viewed
                .created_at
                .parse::<Timestamp>()
                .map_err(|error| gh_answer(&asked, &unread, error))?;
            open.push(Closing::viewed(viewed, repo, opened));
        }
        Ok(Looked {
            closed: false,
            closing: open,
        })
    }

    pub(crate) fn base(&self) -> Result<String, Error> {
        let git = self.git;
        git.run(&self.repo.root, &["fetch", "-q", self.remote()])?;
        let upstream = format!("{}/{}", self.remote(), self.repo.branch);
        Ok(git.run(&self.repo.root, &["rev-parse", &upstream])?)
    }

    pub(crate) fn claim_commit(
        &self,
        key: &str,
        holder: &str,
        cut_from: &CutFrom,
    ) -> Result<String, Error> {
        let (base, recorded) = match cut_from {
            CutFrom::BranchTip(tip) => (tip, format!("\n{CLAIM_CUT_FROM_TRAILER}: {tip}")),
            CutFrom::ExistingWork(commit) => (commit, String::new()),
        };
        let message = format!(
            "Take {}\n\nThis empty commit is wf's claim on the issue: the branch whose history holds it holds the issue, and the draft pull request from that branch says so.\n\n{CLAIM_TRAILER}: {key}\n{CLAIM_BY_TRAILER}: {holder} {}{recorded}",
            key.trim_start_matches(crate::GITHUB_KEY_PREFIX),
            uuid::Uuid::now_v7().simple()
        );
        let date = format!("@{} +0000", self.now.as_second());
        let tree = format!("{base}^{{tree}}");
        let mut args: Vec<&str> = AUTHOR.to_vec();
        args.extend(["commit-tree", &tree, "-p", base, "-m", &message]);
        let env = [
            ("GIT_AUTHOR_DATE", date.as_str()),
            ("GIT_COMMITTER_DATE", date.as_str()),
        ];
        let ran = self.git.ran_with(self.dir(), &args, &env)?;
        if ran.code != Some(0) {
            return Err(crate::git::failed(self.dir(), &args, &ran).into());
        }
        Ok(ran.stdout.trim().to_owned())
    }

    pub(crate) fn has_commit(&self, commit: &str) -> Result<bool, Error> {
        let object = format!("{commit}^{{commit}}");
        Ok(self.git.ran(self.dir(), &["cat-file", "-e", &object])?.code == Some(0))
    }

    fn remote_tip(&self, branch: &str) -> Result<Option<String>, Error> {
        let listed = self.git.run(
            self.dir(),
            &["ls-remote", self.remote(), &format!("refs/heads/{branch}")],
        )?;
        Ok(listed.split_whitespace().next().map(str::to_owned))
    }

    fn fetch_tip(&self, branch: &str) -> Result<String, Error> {
        let tracking = self.tracking(branch);
        let refspec = format!("+refs/heads/{branch}:{tracking}");
        self.git
            .run(self.dir(), &["fetch", "-q", self.remote(), &refspec])?;
        Ok(self.git.run(self.dir(), &["rev-parse", &tracking])?)
    }

    fn claim_or_tip(&self, key: &str, tip: &str) -> Result<ClaimSeen, Error> {
        if let Some(seen) = newest_claim(&self.git, self.dir(), key, tip)? {
            return Ok(seen);
        }
        let seconds = self
            .git
            .run(self.dir(), &["log", "-1", "--format=%ct", tip])?;
        let at = seconds
            .trim()
            .parse()
            .ok()
            .and_then(|seconds| Timestamp::from_second(seconds).ok())
            .unwrap_or(Timestamp::UNIX_EPOCH);
        Ok(ClaimSeen {
            commit: tip.to_owned(),
            at,
        })
    }

    pub(crate) fn remote_tip_fetched(&self, branch: &str) -> Result<Option<String>, Error> {
        if self.remote_tip(branch)?.is_none() {
            return Ok(None);
        }
        Ok(Some(self.fetch_tip(branch)?))
    }

    fn holds(&self, key: &str, fence: &Fence) -> Result<Result<String, String>, Error> {
        let tip = self.remote_tip_fetched(&fence.branch)?;
        Ok(match tip {
            Some(tip) if holds_at(&self.git, self.dir(), key, &fence.claim, &tip)? => Ok(tip),
            tip => Err(not_held(key, &fence.branch, tip.as_deref())),
        })
    }

    pub(crate) fn branch_held_elsewhere(
        &self,
        store: &Store,
        key: &str,
        branch: &str,
        ours: &Ours,
    ) -> Result<Option<String>, Error> {
        let Some(tip) = self.remote_tip_fetched(branch)? else {
            return Ok(None);
        };
        let newest = newest_claim(&self.git, self.dir(), key, &tip)?;
        if let (Some(fence), Some(seen)) = (ours.fence, &newest)
            && fence.claim == seen.commit
        {
            return Ok(None);
        }
        if let Some(open) = open_for(self.gh, &self.repo.root, branch)? {
            let recorded = ours
                .fence
                .and_then(|fence| fence.pull_request.as_ref())
                .is_some_and(|recorded| recorded.number == open.number);
            let closes_here = newest.is_none() && ours.closing == Some(open.number);
            if recorded || closes_here {
                return Ok(None);
            }
            return Ok(Some(format!(
                "{branch} has an open pull request #{} ({}) that is not this unit's, so the branch holds someone else's work on {key}: take another issue, or close that pull request to let the issue go",
                open.number, open.url
            )));
        }
        if let Some(seen) = newest {
            let age = self.now.duration_since(seen.at);
            if age < YOUNG_CLAIM && !self.had_its_pull_request(store, branch, &seen)? {
                return Ok(Some(young_claim(key, branch, age)));
            }
        }
        Ok(None)
    }

    fn had_its_pull_request(
        &self,
        store: &Store,
        branch: &str,
        seen: &ClaimSeen,
    ) -> Result<bool, Error> {
        let asked = format!("pr list --head {branch} --state closed");
        let shown = self.gh.run(
            &self.repo.root,
            &[
                "pr",
                "list",
                "--head",
                branch,
                "--state",
                "closed",
                "--limit",
                LISTED_FOR_A_BRANCH,
                "--json",
                "number,createdAt,isCrossRepository",
            ],
        )?;
        let closed: Vec<ClosedListed> =
            serde_json::from_str(&shown).map_err(|error| gh_answer(&asked, &shown, error))?;
        for listed in closed
            .into_iter()
            .filter(|listed| !listed.is_cross_repository)
        {
            let opened = listed
                .created_at
                .parse::<Timestamp>()
                .map_err(|error| gh_answer(&asked, &shown, error))?;
            if opened > seen.at
                || store.sql()?.query_row(
                    "SELECT EXISTS (SELECT 1 FROM fence JOIN unit ON unit.id = fence.unit
                     JOIN branch ON branch.unit = fence.unit WHERE unit.state = 'dropped'
                     AND branch.name = ?1 AND fence.claim = ?2 AND fence.pull_request = ?3)",
                    rusqlite::params![branch, seen.commit, listed.number],
                    |row| row.get::<_, bool>(0),
                )?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn push(&self, claim: &str, branch: &str, lease_on: Option<&str>) -> Result<bool, Error> {
        let lease = format!(
            "--force-with-lease=refs/heads/{branch}:{}",
            lease_on.unwrap_or_default()
        );
        let refspec = format!("{claim}:refs/heads/{branch}");
        let args = ["push", "-q", &lease, self.remote(), &refspec];
        let ran = self.git.ran(self.dir(), &args)?;
        if ran.code != Some(0) {
            tracing::info!(
                name: "fence.push_refused",
                branch,
                claim,
                lease = lease_on.unwrap_or_default(),
                why = ran.stderr.trim(),
                "fence.push_refused"
            );
        }
        Ok(ran.code == Some(0))
    }

    pub(crate) fn push_fence(
        &self,
        store: &mut Store,
        attempt: u32,
        key: &str,
        fence: &mut Fence,
    ) -> Result<Held, Error> {
        let branch = &fence.branch.clone();
        for _ in 0..FENCE_ROUNDS {
            let Some(tip) = self.remote_tip(branch)? else {
                if self.push(&fence.claim, branch, None)? {
                    self.fetch_tip(branch)?;
                    return Ok(Held::Held);
                }
                continue;
            };
            let tip = {
                let fetched = self.fetch_tip(branch)?;
                if fetched == tip { tip } else { fetched }
            };
            if holds_at(&self.git, self.dir(), key, &fence.claim, &tip)? {
                return Ok(Held::Held);
            }
            if is_ancestor(&self.git, self.dir(), &tip, &fence.claim)? {
                if self.push(&fence.claim, branch, Some(&tip))? {
                    self.fetch_tip(branch)?;
                    tracing::info!(
                        name: "fence.extended",
                        unit = fence.unit.0,
                        branch,
                        from = tip,
                        claim = fence.claim,
                        "fence.extended"
                    );
                    return Ok(Held::Held);
                }
                continue;
            }
            if let Some(open) = open_for(self.gh, &self.repo.root, branch)? {
                return Ok(Held::Lost {
                    why: format!(
                        "{branch} is held for {key} by another holder's claim, and its open pull request #{} ({}) says so: the unit is dropped, and the issue is taken again once that pull request is closed",
                        open.number, open.url
                    ),
                });
            }
            let seen = self.claim_or_tip(key, &tip)?;
            let age = self.now.duration_since(seen.at);
            if age < YOUNG_CLAIM && !self.had_its_pull_request(store, branch, &seen)? {
                return Ok(Held::Lost {
                    why: young_claim(key, branch, age),
                });
            }
            let redated = self.redated(&fence.claim)?;
            if redated != fence.claim {
                Tracker::new(store).fence_reclaimed(fence.unit, attempt, &redated)?;
                tracing::info!(
                    name: "fence.claim_redated",
                    unit = fence.unit.0,
                    branch,
                    was = fence.claim,
                    claim = redated,
                    "fence.claim_redated"
                );
                fence.claim = redated;
            }
            if self.push(&fence.claim, branch, Some(&tip))? {
                self.fetch_tip(branch)?;
                tracing::info!(
                    name: "fence.taken_over",
                    unit = fence.unit.0,
                    branch,
                    from = tip,
                    claim = fence.claim,
                    "fence.taken_over"
                );
                return Ok(Held::Held);
            }
        }
        Err(Error::FenceKeptMoving {
            branch: branch.clone(),
            rounds: FENCE_ROUNDS,
        })
    }

    fn redated(&self, claim: &str) -> Result<String, Error> {
        let shown = self
            .git
            .run(self.dir(), &["log", "-1", "--format=%P%x00%B", claim])?;
        let (parents, message) = shown.split_once('\0').unwrap_or((shown.as_str(), ""));
        let date = format!("@{} +0000", self.now.as_second());
        let tree = format!("{claim}^{{tree}}");
        let mut args: Vec<&str> = AUTHOR.to_vec();
        args.extend(["commit-tree", &tree]);
        for parent in parents.split_whitespace() {
            args.extend(["-p", parent]);
        }
        args.extend(["-m", message.trim()]);
        let env = [
            ("GIT_AUTHOR_DATE", date.as_str()),
            ("GIT_COMMITTER_DATE", date.as_str()),
        ];
        let ran = self.git.ran_with(self.dir(), &args, &env)?;
        if ran.code != Some(0) {
            return Err(crate::git::failed(self.dir(), &args, &ran).into());
        }
        Ok(ran.stdout.trim().to_owned())
    }

    pub(crate) fn open_draft(
        &self,
        key: &str,
        fence: &Fence,
        title: &str,
    ) -> Result<Result<FencePullRequest, String>, Error> {
        let root = &self.repo.root;
        if let Some(open) = open_for(self.gh, root, &fence.branch)? {
            if let Err(why) = self.holds(key, fence)? {
                return Ok(Err(why));
            }
            return Ok(Ok(FencePullRequest {
                number: open.number,
                url: open.url,
            }));
        }
        let body = format!(
            "{}\n\nwf took this issue: while this draft is open, no other machine's lane or session takes it. Closing it lets the issue go.",
            closes_line(&fence.repo, fence.issue)
        );
        self.gh.run(
            root,
            &[
                "pr",
                "create",
                "--draft",
                "--head",
                &fence.branch,
                "--base",
                &self.repo.branch,
                "--title",
                title,
                "--body",
                &body,
            ],
        )?;
        let open = open_for(self.gh, root, &fence.branch)?.ok_or_else(|| {
            gh_answer(
                &format!("pr list --head {}", fence.branch),
                "[]",
                "no open pull request right after gh pr create made one",
            )
        })?;
        if let Err(why) = self.holds(key, fence)? {
            return Ok(Err(why));
        }
        Ok(Ok(FencePullRequest {
            number: open.number,
            url: open.url,
        }))
    }

    fn pull_state(&self, number: u64) -> Result<PullState, Error> {
        let path = format!("repos/{{owner}}/{{repo}}/pulls/{number}");
        let shown = self.gh.run(&self.repo.root, &["api", &path])?;
        serde_json::from_str(&shown)
            .map_err(|error| gh_answer(&format!("api {path}"), &shown, error))
    }

    pub(crate) fn hold(&self, store: &mut Store, claim: &Claim) -> Result<Held, Error> {
        let unit = &claim.unit;
        let Some(fence) = tracker::fence_of(store.sql()?, unit.id)? else {
            return Ok(Held::Held);
        };
        let key = fence_key(&fence);
        let span = tracing::info_span!(
            "fence",
            unit = unit.id.0,
            attempt = claim.attempt,
            key,
            branch = fence.branch
        );
        let _entered = span.enter();
        if let Some(recorded) = &fence.pull_request {
            let state = self.pull_state(recorded.number)?;
            if matches!(state, PullState::Closed { merged: true }) {
                return Ok(Held::Held);
            }
            if let Err(why) = self.holds(&key, &fence)? {
                return Ok(Held::Lost { why });
            }
            if matches!(state, PullState::Closed { .. }) {
                return Ok(Held::LetGo {
                    why: draft_closed(&key, recorded, false),
                });
            }
            return Ok(Held::Held);
        }
        let looked = self.look(&fence.repo, fence.issue)?;
        if looked.closed {
            return Ok(Held::Lost {
                why: format!(
                    "{} ({key}) is closed. Reopen it on GitHub to take it again.",
                    unit.title
                ),
            });
        }
        if let Some(closing) = looked
            .closing
            .iter()
            .find(|closing| !closing.is_from(&fence.branch))
        {
            return Ok(Held::Lost {
                why: held_elsewhere(&key, closing, self.now),
            });
        }
        let mut fence = fence;
        match self.push_fence(store, claim.attempt, &key, &mut fence)? {
            Held::Held => {}
            lost => return Ok(lost),
        }
        let opened = match self.open_draft(&key, &fence, &unit.title)? {
            Ok(opened) => opened,
            Err(why) => return Ok(Held::Lost { why }),
        };
        Tracker::new(store).fence_opened(unit.id, claim.attempt, &opened)?;
        Ok(Held::Held)
    }

    pub(crate) fn close_pull_request(
        &self,
        key: &str,
        fence: &Fence,
        why: &str,
    ) -> Result<bool, Error> {
        let Some(recorded) = &fence.pull_request else {
            return Ok(false);
        };
        if self.holds(key, fence)?.is_err() {
            return Ok(false);
        }
        if !matches!(self.pull_state(recorded.number)?, PullState::Open) {
            return Ok(false);
        }
        let number = recorded.number.to_string();
        self.gh
            .run(&self.repo.root, &["pr", "close", &number, "--comment", why])?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use std::collections::BTreeSet;
    use std::path::Path;
    use std::time::Duration;

    use super::{
        CLAIM_CUT_FROM_TRAILER, CLAIM_TRAILER, Spliced, age_in_words,
        branch_tips_claims_were_cut_from, splice, without_replays,
    };
    use crate::git::Git;

    const GIT: Git = Git::limited_to(Duration::from_secs(30));

    fn object(dir: &Path, raw: &[u8]) -> String {
        let out = GIT
            .bytes(
                dir,
                &[
                    "hash-object",
                    "-t",
                    "commit",
                    "--literally",
                    "-w",
                    "--stdin",
                ],
                Some(raw),
            )
            .unwrap();
        String::from_utf8(out).unwrap().trim().to_owned()
    }

    fn spliced_past_a_claim(ident: &str, message: &[u8]) {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        GIT.run(dir, &["init", "-q"]).unwrap();
        let tree = GIT.run(dir, &["write-tree"]).unwrap();
        let base = object(
            dir,
            format!("tree {tree}\nauthor {ident}\ncommitter {ident}\n\nbase\n").as_bytes(),
        );
        let claim = object(
            dir,
            format!(
                "tree {tree}\nparent {base}\nauthor {ident}\ncommitter {ident}\n\nclaim\n\n{CLAIM_TRAILER}: k\n"
            )
            .as_bytes(),
        );
        let mut raw = format!("tree {tree}\nparent {claim}\nauthor {ident}\ncommitter {ident}\n\n")
            .into_bytes();
        raw.extend_from_slice(message);
        let work = object(dir, &raw);
        let Spliced::Onto {
            tip,
            claims_dropped,
        } = splice(&GIT, dir, Some("k"), &base, &[], &work).unwrap()
        else {
            panic!("no conflict to be had");
        };
        assert_eq!(claims_dropped, 1);
        assert_eq!(
            GIT.run(dir, &["rev-parse", &format!("{tip}^")]).unwrap(),
            base
        );
        let landed = GIT.bytes(dir, &["cat-file", "commit", &tip], None).unwrap();
        let mut expected =
            format!("tree {tree}\nparent {base}\nauthor {ident}\ncommitter {ident}\n\n")
                .into_bytes();
        expected.extend_from_slice(message);
        assert_eq!(
            String::from_utf8_lossy(&landed),
            String::from_utf8_lossy(&expected)
        );
        assert_eq!(landed, expected);
    }

    #[test]
    fn a_commit_with_an_empty_author_name_is_spliced_past_a_claim() {
        spliced_past_a_claim(" <someone@localhost> 1700000000 +0000", b"work\n");
    }

    #[test]
    fn a_message_keeps_its_trailing_blank_lines_and_every_byte_when_spliced() {
        spliced_past_a_claim(
            "someone <someone@localhost> 1700000000 +0000",
            b"work\x1e cut here?\n\nbody \xff\x1e\n\n\n",
        );
    }

    #[test]
    fn an_age_is_said_in_the_unit_a_person_would_use() {
        let said = |minutes: i64| age_in_words(SignedDuration::from_mins(minutes));
        assert_eq!(said(0), "less than a minute");
        assert_eq!(said(1), "1 minute");
        assert_eq!(said(42), "42 minutes");
        assert_eq!(said(185), "3 hours");
        assert_eq!(said(4 * 1440 + 5), "4 days");
    }

    #[test]
    fn a_commit_with_an_ident_git_would_not_write_today_is_spliced_past_a_claim() {
        spliced_past_a_claim("someone<someone@localhost> 1700000000 +0000", b"work\n");
    }

    fn blob(dir: &Path, content: &str) -> String {
        let out = GIT
            .bytes(
                dir,
                &["hash-object", "-w", "--stdin"],
                Some(content.as_bytes()),
            )
            .unwrap();
        String::from_utf8(out).unwrap().trim().to_owned()
    }

    fn commit(dir: &Path, files: &[(&str, &str)], parents: &[&str], message: &str) -> String {
        let listing: String = files
            .iter()
            .map(|(name, content)| format!("100644 blob {}\t{name}\n", blob(dir, content)))
            .collect();
        let tree = GIT
            .bytes(dir, &["mktree"], Some(listing.as_bytes()))
            .map(|out| String::from_utf8(out).unwrap().trim().to_owned())
            .unwrap();
        let ident = "someone <someone@localhost> 1700000000 +0000";
        let mut raw = format!("tree {tree}\n");
        for parent in parents {
            raw.push_str(&format!("parent {parent}\n"));
        }
        raw.push_str(&format!("author {ident}\ncommitter {ident}\n\n{message}\n"));
        object(dir, raw.as_bytes())
    }

    fn lines(first: &str, last: &str) -> String {
        format!("{first}\n2\n3\n4\n5\n6\n7\n{last}\n")
    }

    fn file_at(dir: &Path, commit: &str, file: &str) -> String {
        GIT.run(dir, &["show", &format!("{commit}:{file}")])
            .unwrap()
    }

    fn spliced(dir: &Path, onto: &str, head: &str) -> (String, usize) {
        spliced_without(dir, onto, &[], head)
    }

    fn spliced_without(dir: &Path, onto: &str, dropped: &[String], head: &str) -> (String, usize) {
        match splice(&GIT, dir, Some("k"), onto, dropped, head).unwrap() {
            Spliced::Onto {
                tip,
                claims_dropped,
            } => (tip, claims_dropped),
            Spliced::Conflict => panic!("the splice conflicted"),
        }
    }

    fn contains(dir: &Path, tip: &str, commit: &str) -> bool {
        super::is_ancestor(&GIT, dir, commit, tip).unwrap()
    }

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        GIT.run(dir.path(), &["init", "-q"]).unwrap();
        dir
    }

    #[test]
    fn only_an_empty_claim_on_the_exact_key_names_the_tip_it_was_cut_from() {
        let dir = repo();
        let dir = dir.path();
        let start = commit(dir, &[("f", "start")], &[], "start");
        let work = commit(dir, &[("f", "work")], &[&start], "work");
        let other = commit(dir, &[("f", "other")], &[&start], "other");
        let tips = |key: &str, content: &str, parents: &[&str]| {
            let message =
                format!("claim\n\n{CLAIM_TRAILER}: {key}\n{CLAIM_CUT_FROM_TRAILER}: {work}");
            let claim = commit(dir, &[("f", content)], parents, &message);
            branch_tips_claims_were_cut_from(&GIT, dir, "o/r#37", [&claim, &claim], &start).unwrap()
        };
        let none: Vec<String> = Vec::new();
        assert_eq!(tips("o/r#37", "work", &[&work]), [work.as_str()]);
        assert_eq!(tips("O/R#37", "work", &[&work]), [work.as_str()]);
        assert_eq!(tips("o/r#370", "work", &[&work]), none);
        assert_eq!(tips("o/r#37", "more work", &[&work]), none);
        assert_eq!(tips("o/r#37", "work", &[&work, &other]), none);
        assert_eq!(tips("o/r#37", "other", &[&other]), none);
    }

    #[test]
    fn a_merge_of_the_factory_branch_is_not_merged_again_when_the_branch_moved_since() {
        let dir = repo();
        let dir = dir.path();
        let start = commit(dir, &[("f", &lines("1", "8"))], &[], "start");
        let work = commit(dir, &[("f", &lines("work", "8"))], &[&start], "work");
        let upstream = commit(dir, &[("f", &lines("1", "first"))], &[&start], "first");
        let merged = commit(
            dir,
            &[("f", &lines("work", "first"))],
            &[&work, &upstream],
            "merge the factory branch",
        );
        let moved = commit(dir, &[("f", &lines("1", "second"))], &[&upstream], "second");
        let (tip, _) = spliced(dir, &moved, &merged);
        assert!(contains(dir, &tip, &moved));
        assert_eq!(file_at(dir, &tip, "f"), lines("work", "second").trim_end());
    }

    #[test]
    fn a_unit_that_already_merged_the_factory_branch_is_left_where_it_is() {
        let dir = repo();
        let dir = dir.path();
        let start = commit(dir, &[("f", &lines("1", "8"))], &[], "start");
        let work = commit(dir, &[("f", &lines("work", "8"))], &[&start], "work");
        let upstream = commit(dir, &[("f", &lines("1", "first"))], &[&start], "first");
        let merged = commit(
            dir,
            &[("f", &lines("work", "first"))],
            &[&work, &upstream],
            "merge the factory branch",
        );
        assert_eq!(spliced(dir, &upstream, &merged), (merged, 0));
    }

    #[test]
    fn kept_work_that_conflicted_rides_along_when_the_factory_branch_moved() {
        let dir = repo();
        let dir = dir.path();
        let start = commit(dir, &[("shared", "start")], &[], "start");
        let pushed = commit(dir, &[("shared", "pushed")], &[&start], "pushed");
        let claim = commit(
            dir,
            &[("shared", "pushed")],
            &[&pushed],
            &format!("claim\n\n{CLAIM_TRAILER}: k"),
        );
        let local = commit(dir, &[("shared", "local")], &[&start], "local");
        let kept = commit(dir, &[("shared", "pushed")], &[&claim, &local], "kept");
        let work = commit(
            dir,
            &[("shared", "pushed"), ("work", "done")],
            &[&kept],
            "work",
        );
        let moved = commit(
            dir,
            &[("other", "moved"), ("shared", "start")],
            &[&start],
            "moved",
        );
        let (tip, claims_dropped) = spliced(dir, &moved, &work);
        assert_eq!(claims_dropped, 1);
        assert!(contains(dir, &tip, &moved));
        assert!(
            contains(dir, &tip, &local),
            "the kept work stays in history"
        );
        assert!(!contains(dir, &tip, &claim));
        assert_eq!(file_at(dir, &tip, "shared"), "pushed");
        assert_eq!(file_at(dir, &tip, "work"), "done");
        assert_eq!(file_at(dir, &tip, "other"), "moved");
    }

    #[test]
    fn kept_work_that_conflicted_rides_along_when_the_commit_it_was_cut_from_is_dropped() {
        let dir = repo();
        let dir = dir.path();
        let bad = ("bad", "landing");
        let start = commit(dir, &[("shared", "start")], &[], "start");
        let dropped = commit(dir, &[bad, ("shared", "start")], &[&start], "dropped");
        let claim = commit(
            dir,
            &[bad, ("shared", "start")],
            &[&dropped],
            &format!("claim\n\n{CLAIM_TRAILER}: k"),
        );
        let pushed = commit(dir, &[bad, ("shared", "pushed")], &[&claim], "pushed");
        let local = commit(dir, &[bad, ("shared", "local")], &[&dropped], "local");
        let kept = commit(
            dir,
            &[bad, ("shared", "pushed")],
            &[&pushed, &local],
            "kept",
        );
        let moved = commit(
            dir,
            &[("other", "moved"), ("shared", "start")],
            &[&start],
            "moved",
        );
        for onto in [&start, &moved] {
            let (tip, claims) = spliced_without(dir, onto, std::slice::from_ref(&dropped), &kept);
            assert_eq!(claims, 1);
            assert!(contains(dir, &tip, onto));
            assert!(!contains(dir, &tip, &dropped));
            assert_eq!(file_at(dir, &tip, "shared"), "pushed");
            assert_eq!(file_at(dir, &format!("{tip}^2"), "shared"), "local");
            let changed = ["diff", "--name-only", onto, &tip];
            assert_eq!(GIT.run(dir, &changed).unwrap(), "shared");
        }
    }

    #[test]
    fn a_merge_of_a_tip_dropped_later_keeps_the_units_side_and_leaves_the_drop() {
        let dir = repo();
        let dir = dir.path();
        let bad = ("bad", "landing");
        let start = commit(dir, &[("f", "start")], &[], "start");
        let work = commit(dir, &[("f", "work")], &[&start], "work");
        let dropped = commit(dir, &[bad, ("f", "start")], &[&start], "dropped");
        let merged = commit(
            dir,
            &[bad, ("f", "work"), ("made", "in the merge")],
            &[&work, &dropped],
            "merge the factory branch",
        );
        let (tip, _) = spliced_without(dir, &start, std::slice::from_ref(&dropped), &merged);
        assert!(contains(dir, &tip, &work));
        assert!(!contains(dir, &tip, &dropped));
        let changed = ["diff", "--name-only", &start, &tip];
        assert_eq!(GIT.run(dir, &changed).unwrap(), "f\nmade");
    }

    #[test]
    fn a_replayed_drop_between_the_units_commits_is_taken_out_and_theirs_are_kept() {
        let dir = repo();
        let dir = dir.path();
        let onto = commit(dir, &[("f", "start")], &[], "start");
        let first = commit(dir, &[("f", "work")], &[&onto], "first");
        let replay = commit(
            dir,
            &[("bad", "landing"), ("f", "work")],
            &[&first],
            "dropped",
        );
        let on_the_drop = commit(
            dir,
            &[("bad", "landing, edited"), ("f", "work")],
            &[&replay],
            "edits the drop",
        );
        let last = commit(
            dir,
            &[("f", "work"), ("g", "more")],
            &[&on_the_drop],
            "last",
        );
        let replays = BTreeSet::from([replay.as_str()]);
        let without = |head: &str| without_replays(&GIT, dir, &onto, &[], &replays, head).unwrap();
        assert_eq!(without(&on_the_drop), None, "the head needs the drop");
        let tip = without(&last).unwrap();
        let range = format!("{onto}..{tip}");
        let subjects = GIT.run(dir, &["log", "--format=%s", &range]).unwrap();
        assert_eq!(subjects, "last\nedits the drop\nfirst");
        let touched = ["log", "--format=", "--name-only", &range];
        assert_eq!(GIT.run(dir, &touched).unwrap(), "g\nf");
        assert_eq!(file_at(dir, &tip, "f"), "work");
    }

    #[test]
    fn a_factory_change_reverted_after_the_unit_merged_it_stays_reverted() {
        let dir = repo();
        let dir = dir.path();
        let start = commit(dir, &[("f", &lines("1", "8"))], &[], "start");
        let upstream = commit(dir, &[("f", &lines("1", "a"))], &[&start], "a");
        let work = commit(dir, &[("f", &lines("work", "8"))], &[&start], "work");
        let merged = commit(
            dir,
            &[("f", &lines("work", "a"))],
            &[&work, &upstream],
            "merge the factory branch",
        );
        let reverted = commit(dir, &[("f", &lines("1", "8"))], &[&upstream], "revert a");
        let (tip, _) = spliced(dir, &reverted, &merged);
        assert!(contains(dir, &tip, &reverted));
        assert_eq!(file_at(dir, &tip, "f"), lines("work", "8").trim_end());
    }

    #[test]
    fn factory_content_brought_in_by_a_side_branch_is_not_counted_as_the_units() {
        for (later, landed) in [("8", "8"), ("second", "second")] {
            let dir = repo();
            let dir = dir.path();
            let start = commit(dir, &[("f", &lines("1", "8"))], &[], "start");
            let upstream = commit(dir, &[("f", &lines("1", "first"))], &[&start], "first");
            let work = commit(dir, &[("f", &lines("work", "8"))], &[&start], "work");
            let side = commit(
                dir,
                &[("f", &lines("1", "first")), ("side", "s")],
                &[&upstream],
                "side",
            );
            let merged = commit(
                dir,
                &[("f", &lines("work", "first")), ("side", "s")],
                &[&work, &side],
                "merge the side branch",
            );
            let moved = commit(dir, &[("f", &lines("1", later))], &[&upstream], "later");
            let (tip, _) = spliced(dir, &moved, &merged);
            assert!(contains(dir, &tip, &moved));
            assert_eq!(file_at(dir, &tip, "f"), lines("work", landed).trim_end());
            assert_eq!(file_at(dir, &tip, "side"), "s");
        }
    }

    #[test]
    fn a_conflict_the_unit_resolved_by_merging_the_factory_branch_is_not_met_again() {
        let dir = repo();
        let dir = dir.path();
        let start = commit(dir, &[("f", &lines("1", "8"))], &[], "start");
        let work = commit(dir, &[("f", &lines("work", "8"))], &[&start], "work");
        let upstream = commit(dir, &[("f", &lines("factory", "8"))], &[&start], "factory");
        let merged = commit(
            dir,
            &[("f", &lines("both", "8"))],
            &[&work, &upstream],
            "merge the factory branch",
        );
        let moved = commit(
            dir,
            &[("f", &lines("factory", "8")), ("other", "moved")],
            &[&upstream],
            "moved",
        );
        let (tip, _) = spliced(dir, &moved, &merged);
        assert!(contains(dir, &tip, &moved));
        assert!(
            contains(dir, &tip, &work),
            "the work under the merge stays put"
        );
        assert_eq!(file_at(dir, &tip, "f"), lines("both", "8").trim_end());
        assert_eq!(file_at(dir, &tip, "other"), "moved");
    }
}

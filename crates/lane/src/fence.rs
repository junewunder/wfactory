pub(crate) mod kept;

use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use serde::Deserialize;
use store::Store;
use tracker::{Claim, Fence, FencePullRequest, Tracker};

use crate::claim_part::{ClaimStands, part, shown_login, telling, told_in};
use crate::ending::EndedBy;
use crate::fork::Head;
use crate::git::{AUTHOR, Git};
use crate::pull_request::{LISTED_FOR_A_BRANCH, Listed, is_ancestor, open_for};
use crate::remarks_heard::{
    forget_remarks_heard_or_warn, refspecs_to_forget_remarks, written_by_wf,
};
use crate::words::{Account, BOT_SUFFIX};
use crate::{AccountRole, Error, Gh, May, Repo, Roles};

pub const YOUNG_CLAIM: SignedDuration = SignedDuration::from_mins(15);
pub const FENCE_ROUNDS: u32 = 3;
pub const CLAIM_TRAILER: &str = "Wf-Claim";
pub const CLAIM_BY_TRAILER: &str = "Wf-Claimed-By";
const TAKEN_OVER_BY_TRAILER: &str = "Wf-Taken-Over-By";
pub(crate) const DRAFT_TRAILER: &str = "Wf-Draft";
pub(crate) const NO_DRAFT: &str = "none";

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
        if is_ancestor(git, dir, &fence.claim, &tip)?
            || holds_at(git, dir, &fence_key(fence), &fence.claim, &tip)?
        {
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
    key: &str,
    onto: &str,
    head: &str,
) -> Result<Spliced, Error> {
    let range = format!("{onto}..{head}");
    let listed = git.run(dir, &["rev-list", "--reverse", "--topo-order", &range])?;
    let in_range: std::collections::BTreeSet<&str> = listed.lines().collect();
    let attach = if is_ancestor(git, dir, onto, head)? {
        None
    } else {
        let chain = git.run(dir, &["rev-list", "--first-parent", "--parents", &range])?;
        attach_point(&chain, &in_range)
    };
    let trailer = format!("{CLAIM_TRAILER}: {key}");
    let tree_of = |commit: &str| git.run(dir, &["rev-parse", &format!("{commit}^{{tree}}")]);
    let mut rewritten: std::collections::BTreeMap<&str, String> = std::collections::BTreeMap::new();
    let mut holding_onto: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::from([onto.to_owned()]);
    let mut claims_dropped = 0;
    for commit in listed.lines() {
        let raw = git.bytes(dir, &["cat-file", "commit", commit], None)?;
        let object = CommitObject::parse(&raw);
        let parents: Vec<String> = object
            .parents
            .iter()
            .enumerate()
            .map(|(at, parent)| match rewritten.get(parent.as_str()) {
                _ if attach
                    .as_ref()
                    .is_some_and(|(attached, index)| attached == commit && *index == at) =>
                {
                    onto.to_owned()
                }
                Some(made) => made.clone(),
                None => parent.clone(),
            })
            .collect();
        let claims = String::from_utf8_lossy(object.message)
            .lines()
            .any(|line| line.trim().eq_ignore_ascii_case(&trailer));
        let made = match (object.parents.first(), parents.first()) {
            (Some(was), Some(now))
                if claims && object.parents.len() == 1 && tree_of(was)? == object.tree =>
            {
                claims_dropped += 1;
                now.clone()
            }
            _ if parents == object.parents => commit.to_owned(),
            _ => {
                let holds_onto = parents.iter().any(|parent| holding_onto.contains(parent));
                let tree = if holds_onto {
                    merged_tree(git, dir, onto, commit)?
                } else {
                    Some(object.tree.clone())
                };
                let Some(tree) = tree else {
                    return Ok(Spliced::Conflict);
                };
                let written = object.with(&tree, &parents);
                let made = git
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
                        Some(&written),
                    )
                    .map(|out| String::from_utf8_lossy(&out).trim().to_owned())?;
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

fn attach_point(
    chain: &str,
    in_range: &std::collections::BTreeSet<&str>,
) -> Option<(String, usize)> {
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

pub(crate) fn merged_tree(
    git: &Git,
    dir: &Path,
    onto: &str,
    commit: &str,
) -> Result<Option<String>, Error> {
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
    match newest_claim(git, dir, key, tip)? {
        Some(seen) => same_claim(git, dir, &seen.commit, claim),
        None => Ok(false),
    }
}

fn same_claim(git: &Git, dir: &Path, seen: &str, claim: &str) -> Result<bool, Error> {
    if seen == claim {
        return Ok(true);
    }
    let by = trailer_of(git, dir, seen, CLAIM_BY_TRAILER)?;
    Ok(by.is_some() && by == trailer_of(git, dir, claim, CLAIM_BY_TRAILER)?)
}

pub(crate) fn trailer_of(
    git: &Git,
    dir: &Path,
    commit: &str,
    trailer: &str,
) -> Result<Option<String>, Error> {
    let format = format!("--format=%(trailers:key={trailer},valueonly)");
    let ran = git.ran(dir, &["log", "-1", &format, commit])?;
    let value = ran.stdout.trim().to_owned();
    Ok((ran.code == Some(0) && !value.is_empty()).then_some(value))
}

fn taken_over_by(git: &Git, dir: &Path, key: &str, tip: &str) -> Option<String> {
    let claim = newest_claim(git, dir, key, tip).ok()??.commit;
    let format = format!("--format=%(trailers:key={TAKEN_OVER_BY_TRAILER},valueonly)");
    let by = git.run(dir, &["log", "-1", &format, &claim]).ok()?;
    shown_login(&by)
}

pub(crate) fn fence_key(fence: &Fence) -> String {
    fence
        .key
        .clone()
        .unwrap_or_else(|| crate::issue_key(&fence.repo, fence.issue))
}

pub(crate) fn not_held(
    git: &Git,
    dir: &Path,
    key: &str,
    branch: &str,
    tip: Option<&str>,
) -> String {
    match tip {
        Some(tip) => {
            let by = taken_over_by(git, dir, key, tip);
            format!(
                "{branch} no longer holds this unit's claim on {key} as its newest: {} took it over at {tip}, so the unit is dropped with nothing pushed",
                by.as_deref().unwrap_or("another holder")
            )
        }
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
pub(crate) enum Hold {
    Held,
    Lost { by: EndedBy, why: String },
    LetGo { why: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClosingFrom {
    Branch { head: String, url: String },
    Fork { url: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closing {
    pub number: u64,
    pub from: ClosingFrom,
    pub may_be_ours: bool,
    pub opened: Timestamp,
    pub holder: Option<String>,
    pub stands: Option<ClaimStands>,
    pub permission_unknown: Option<String>,
}

impl Closing {
    fn viewed(
        viewed: ClosingViewed,
        may_be_ours: bool,
        opened: Timestamp,
        permission_unknown: Option<String>,
    ) -> Closing {
        let from_fork = viewed.head.is_from_a_fork() && !may_be_ours;
        let told = viewed
            .body
            .as_deref()
            .filter(|_| permission_unknown.is_none())
            .and_then(told_in)
            .unwrap_or_default();
        let author = viewed.author.and_then(|author| shown_login(&author.login));
        let holder = if from_fork {
            author
        } else {
            told.login.or(author)
        };
        let stands = told
            .stands
            .or((!viewed.is_draft).then_some(ClaimStands::WaitsForReview));
        let from = if from_fork {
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
            may_be_ours,
            opened,
            holder,
            stands,
            permission_unknown,
        }
    }

    pub fn named(&self, now: Timestamp) -> String {
        format!(
            "pull request #{} ({}), opened {} ago from {}",
            self.number,
            self.shown_url(),
            age_in_words(now.duration_since(self.opened)),
            self.shown_head()
        )
    }

    pub(crate) fn shown_url(&self) -> &str {
        match &self.from {
            ClosingFrom::Branch { url, .. } | ClosingFrom::Fork { url } => url,
        }
    }

    pub(crate) fn shown_head(&self) -> &str {
        match &self.from {
            ClosingFrom::Branch { head, .. } => head,
            ClosingFrom::Fork { .. } => "a fork",
        }
    }

    pub(crate) fn is_from(&self, branch: &str) -> bool {
        self.may_be_ours && matches!(&self.from, ClosingFrom::Branch { head, .. } if head == branch)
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
    if let Some(why) = &closing.permission_unknown {
        return format!(
            "{key} is held by an open {} because its author's permission to write is unknown: {why}. Check the permission or take another issue",
            closing.named(now)
        );
    }
    let holder = closing.holder.as_deref().unwrap_or("someone");
    let held = match closing.stands {
        Some(stands) => format!("{holder} holds it ({stands})"),
        None => format!("{holder} is working it"),
    };
    format!(
        "{key} already has an open {} that closes it, so {held}: take another issue, or close that pull request to let the issue go",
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

fn claim_without_a_draft(key: &str, branch: &str, age: SignedDuration) -> String {
    format!(
        "{branch} was claimed for {key} {} ago by work that opens no draft, so the branch alone holds it: take another issue, or delete that branch on the remote to let the issue go",
        age_in_words(age)
    )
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
    author: Option<Author>,
    #[serde(default)]
    state: String,
    #[serde(default)]
    closed_by_pull_requests_references: Vec<ClosingRef>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Looked {
    pub author: Option<String>,
    pub closed: bool,
    pub closing: Vec<Closing>,
    pub beside: Vec<FencePullRequest>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClosingChecks {
    number: u64,
    state: String,
    created_at: Timestamp,
    status_check_rollup: Option<Vec<crate::pull_request::CheckState>>,
}

impl ClosingChecks {
    fn checks(&self) -> &'static str {
        use crate::pull_request::{Standing, every_check_passed};

        let checks = self.status_check_rollup.as_deref().unwrap_or_default();
        let standings: Vec<_> = crate::latest_checks::latest_of(checks)
            .iter()
            .map(|check| check.standing())
            .collect();
        if every_check_passed(&standings) {
            "checks passed"
        } else if standings.contains(&Standing::Failed) {
            "checks failed"
        } else if standings.contains(&Standing::Cancelled) {
            "checks cancelled"
        } else if standings.contains(&Standing::NeedsApproval) {
            "checks need approval"
        } else if standings.contains(&Standing::Pending) {
            "checks pending"
        } else if standings.is_empty() {
            "no checks reported"
        } else {
            "checks skipped"
        }
    }
}

#[derive(Deserialize)]
struct ClosingRef {
    url: String,
}

#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
enum PullState {
    Open {
        #[serde(default)]
        body: Option<String>,
    },
    Closed {
        merged: bool,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClosedListed {
    number: i64,
    #[serde(flatten)]
    head: Head,
    created_at: Timestamp,
    state: String,
    head_ref_oid: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClosingViewed {
    number: u64,
    url: String,
    state: String,
    head_ref_name: String,
    #[serde(flatten)]
    head: Head,
    created_at: String,
    #[serde(default)]
    is_draft: bool,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    author: Option<Author>,
}

impl ClosingViewed {
    fn author_role(&self, roles: &Roles<'_>) -> Result<AccountRole, Error> {
        let login = self
            .author
            .as_ref()
            .map_or("", |author| author.login.as_str());
        match login.strip_prefix("app/") {
            Some(slug) => roles.of(&Account::of_app(slug.to_owned()).login_to_ask_about()),
            None => roles.of(login),
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct Author {
    #[serde(default)]
    pub(crate) login: String,
}

pub(crate) fn gh_answer(asked: &str, answer: &str, why: impl ToString) -> Error {
    Error::GhAnswer {
        asked: asked.to_owned(),
        answer: answer.to_owned(),
        why: why.to_string(),
    }
}

impl Site<'_> {
    pub(crate) fn dir(&self) -> &Path {
        &self.repo.root
    }

    fn pushes_to(&self) -> &str {
        self.repo.pushes_to()
    }

    fn tracking(&self, branch: &str) -> String {
        format!("refs/remotes/{}/{branch}", self.pushes_to())
    }

    fn closing_refs(&self, repo: &str, number: u64) -> Result<ClosingRefs, Error> {
        let shown_number = number.to_string();
        let asked =
            format!("issue view {number} --json state,closedByPullRequestsReferences,author");
        let shown = self.gh.run(
            &self.repo.root,
            &[
                "issue",
                "view",
                &shown_number,
                "--repo",
                repo,
                "--json",
                "state,closedByPullRequestsReferences,author",
            ],
        )?;
        serde_json::from_str(&shown)
            .map_err(|error| gh_answer(&asked, "issue references omitted", error))
    }

    pub(crate) fn closing_notice(
        &self,
        repo: &str,
        number: u64,
    ) -> Result<(String, Option<String>), crate::TakeFailed> {
        let refs = self.closing_refs(repo, number)?;
        if refs.state.eq_ignore_ascii_case("CLOSED") {
            return Err(format!(
                "{repo}#{number} is closed. Reopen it on GitHub before taking it."
            )
            .into());
        }
        let mut notice = String::new();
        for closing in refs.closed_by_pull_requests_references {
            if !is_in(&closing.url, repo) {
                continue;
            }
            let fields = "number,state,createdAt,statusCheckRollup";
            let shown = self
                .gh
                .run(self.dir(), &["pr", "view", &closing.url, "--json", fields])
                .map_err(Error::from)?;
            let pull: ClosingChecks = serde_json::from_str(&shown)
                .map_err(|error| gh_answer("pr view", "pull request omitted", error))?;
            if pull.state.eq_ignore_ascii_case("OPEN") {
                let age = age_in_words(self.now.duration_since(pull.created_at));
                notice.push_str(&format!(
                    "Open pull request #{} would close {repo}#{number} (opened {age} ago, {}).\n",
                    pull.number,
                    pull.checks()
                ));
            }
        }
        Ok((notice, refs.author.map(|author| author.login)))
    }

    pub(crate) fn look(&self, repo: &str, number: u64) -> Result<Looked, Error> {
        let refs = self.closing_refs(repo, number)?;
        let mut looked = Looked {
            author: refs.author.map(|author| author.login),
            closed: refs.state.eq_ignore_ascii_case("CLOSED"),
            closing: Vec::new(),
            beside: Vec::new(),
        };
        if looked.closed {
            return Ok(looked);
        }
        let roles = Roles::new(self.gh, self.dir(), repo);
        let heads = self.repo.unit_heads()?;
        let fields = heads
            .fields("number,url,state,headRefName,isCrossRepository,createdAt,isDraft,body,author");
        for closing in refs.closed_by_pull_requests_references {
            if !is_in(&closing.url, repo) {
                continue;
            }
            let shown = self
                .gh
                .run(self.dir(), &["pr", "view", &closing.url, "--json", &fields])?;
            let asked = format!("pr view {}", closing.url);
            let viewed: ClosingViewed = serde_json::from_str(&shown)
                .map_err(|error| gh_answer(&asked, "pull request omitted", error))?;
            if !viewed.state.eq_ignore_ascii_case("OPEN") || !is_in(&viewed.url, repo) {
                continue;
            }
            let may_be_ours = heads.hold(&viewed.head);
            let fork = viewed.head.is_from_a_fork();
            let permission_unknown = if fork && may_be_ours {
                None
            } else {
                let role = viewed.author_role(&roles)?;
                match role.may {
                    May::ApproveAndMerge => None,
                    May::Unknown => Some(role.why),
                    May::OnlySuggest | May::Approve
                        if !fork && role.login.ends_with(BOT_SUFFIX) =>
                    {
                        None
                    }
                    May::OnlySuggest | May::Approve => {
                        looked.beside.push(FencePullRequest {
                            number: viewed.number,
                            url: viewed.url,
                        });
                        continue;
                    }
                }
            };
            let opened = viewed
                .created_at
                .parse::<Timestamp>()
                .map_err(|error| gh_answer(&asked, "pull request omitted", error))?;
            looked.closing.push(Closing::viewed(
                viewed,
                may_be_ours,
                opened,
                permission_unknown,
            ));
        }
        Ok(looked)
    }

    pub(crate) fn base(&self) -> Result<String, Error> {
        let git = self.git;
        git.run(&self.repo.root, &["fetch", "-q", &self.repo.remote])?;
        let upstream = format!("{}/{}", self.repo.remote, self.repo.branch);
        Ok(git.run(&self.repo.root, &["rev-parse", &upstream])?)
    }

    pub(crate) fn claim_commit(
        &self,
        key: &str,
        holder: &str,
        base: &str,
        taken_over_by: Option<&str>,
    ) -> Result<String, Error> {
        let mut message = format!(
            "Take {}\n\nThis empty commit is wf's claim on the issue: the branch whose history holds it holds the issue, and the draft pull request from that branch says so.\n\n{CLAIM_TRAILER}: {key}\n{CLAIM_BY_TRAILER}: {holder} {}",
            key.trim_start_matches(crate::GITHUB_KEY_PREFIX),
            uuid::Uuid::now_v7().simple()
        );
        if let Some(login) = taken_over_by {
            message.push_str(&format!("\n{TAKEN_OVER_BY_TRAILER}: {login}"));
        }
        self.empty_commit(base, &message)
    }

    pub(crate) fn empty_commit(&self, base: &str, message: &str) -> Result<String, Error> {
        let date = format!("@{} +0000", self.now.as_second());
        let tree = format!("{base}^{{tree}}");
        let mut args: Vec<&str> = AUTHOR.to_vec();
        args.extend(["commit-tree", &tree, "-p", base, "-m", message]);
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
            &[
                "ls-remote",
                self.pushes_to(),
                &format!("refs/heads/{branch}"),
            ],
        )?;
        Ok(listed.split_whitespace().next().map(str::to_owned))
    }

    fn fetch_tip(&self, branch: &str) -> Result<String, Error> {
        let tracking = self.tracking(branch);
        let refspec = format!("+refs/heads/{branch}:{tracking}");
        self.git
            .run(self.dir(), &["fetch", "-q", self.pushes_to(), &refspec])?;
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

    pub(crate) fn holds(&self, key: &str, fence: &Fence) -> Result<Result<String, String>, Error> {
        let tip = self.remote_tip_fetched(&fence.branch)?;
        Ok(match tip {
            Some(tip) if holds_at(&self.git, self.dir(), key, &fence.claim, &tip)? => Ok(tip),
            tip => Err(not_held(
                &self.git,
                self.dir(),
                key,
                &fence.branch,
                tip.as_deref(),
            )),
        })
    }

    pub(crate) fn taken_over(&self, key: &str, fence: &Fence) -> Result<Option<String>, Error> {
        let Some(tip) = self.remote_tip_fetched(&fence.branch)? else {
            return Ok(None);
        };
        let (git, dir) = (&self.git, self.dir());
        match newest_claim(git, dir, key, &tip)? {
            Some(seen) if !same_claim(git, dir, &seen.commit, &fence.claim)? => {
                Ok(Some(not_held(git, dir, key, &fence.branch, Some(&tip))))
            }
            _ => Ok(None),
        }
    }

    pub(crate) fn was_merged(&self, number: u64) -> Result<bool, Error> {
        Ok(matches!(
            self.pull_state(number)?,
            PullState::Closed { merged: true }
        ))
    }

    pub(crate) fn branch_held_elsewhere(
        &self,
        store: Option<&Store>,
        key: &str,
        branch: &str,
        ours: &Ours,
    ) -> Result<Option<String>, Error> {
        let Some(tip) = self.remote_tip_fetched(branch)? else {
            return Ok(None);
        };
        let newest = newest_claim(&self.git, self.dir(), key, &tip)?;
        if let (Some(fence), Some(seen)) = (ours.fence, &newest)
            && same_claim(&self.git, self.dir(), &seen.commit, &fence.claim)?
        {
            return Ok(None);
        }
        if let Some(open) = open_for(self.gh, self.repo, &self.repo.root, branch)? {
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
        match newest {
            Some(seen) => self.held_with_no_pull_request(store, key, branch, &seen),
            None => Ok(None),
        }
    }

    fn held_with_no_pull_request(
        &self,
        store: Option<&Store>,
        key: &str,
        branch: &str,
        seen: &ClaimSeen,
    ) -> Result<Option<String>, Error> {
        let age = self.now.duration_since(seen.at);
        let drafts = trailer_of(&self.git, self.dir(), &seen.commit, DRAFT_TRAILER)?;
        let held = if drafts.as_deref() == Some(NO_DRAFT) {
            claim_without_a_draft(key, branch, age)
        } else if age < YOUNG_CLAIM {
            young_claim(key, branch, age)
        } else {
            return Ok(None);
        };
        Ok((!self.had_its_pull_request(store, branch, seen)?).then_some(held))
    }

    fn closed_from(&self, branch: &str) -> Result<Vec<ClosedListed>, Error> {
        let asked = format!("pr list --head {branch} --state closed");
        let heads = self.repo.unit_heads()?;
        let fields = heads.fields("number,createdAt,isCrossRepository,state,headRefOid");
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
                &fields,
            ],
        )?;
        let mut closed: Vec<ClosedListed> =
            serde_json::from_str(&shown).map_err(|error| gh_answer(&asked, &shown, error))?;
        closed.retain(|listed| heads.hold(&listed.head));
        Ok(closed)
    }

    pub(crate) fn holds_only_what_was_merged(
        &self,
        branch: &str,
        claim: &str,
        tip: &str,
    ) -> Result<bool, Error> {
        for listed in self.closed_from(branch)? {
            let head = &listed.head_ref_oid;
            if !listed.state.eq_ignore_ascii_case("MERGED")
                || !self.has_commit(head)?
                || !is_ancestor(&self.git, self.dir(), claim, head)?
            {
                continue;
            }
            let base = self.base()?;
            let beyond = ["rev-list", "-n1", tip, "--not", head, &base];
            if self.git.run(self.dir(), &beyond)?.is_empty() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn had_its_pull_request(
        &self,
        store: Option<&Store>,
        branch: &str,
        seen: &ClaimSeen,
    ) -> Result<bool, Error> {
        for listed in self.closed_from(branch)? {
            if listed.created_at > seen.at {
                return Ok(true);
            }
            if let Some(store) = store
                && store.sql()?.query_row(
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

    pub(crate) fn push_claim(
        &self,
        claim: &str,
        branch: &str,
        lease_on: Option<&str>,
        refused: &mut String,
    ) -> Result<bool, Error> {
        let deletions = refspecs_to_forget_remarks(&self.git, self.repo, branch)?;
        self.push_with(claim, branch, lease_on, &deletions, refused)
    }

    pub(crate) fn restore_tip(
        &self,
        branch: &str,
        claim: &str,
        previous: Option<&str>,
        refused: &mut String,
    ) -> Result<bool, Error> {
        self.push_with(
            previous.unwrap_or_default(),
            branch,
            Some(claim),
            &[],
            refused,
        )
    }

    fn push_with(
        &self,
        claim: &str,
        branch: &str,
        lease_on: Option<&str>,
        deletions: &[String],
        refused: &mut String,
    ) -> Result<bool, Error> {
        let lease = format!(
            "--force-with-lease=refs/heads/{branch}:{}",
            lease_on.unwrap_or_default()
        );
        let refspec = format!("{claim}:refs/heads/{branch}");
        let mut args = vec!["push", "-q", &lease];
        if !deletions.is_empty() {
            args.push("--atomic");
        }
        args.extend([self.pushes_to(), refspec.as_str()]);
        args.extend(deletions.iter().map(String::as_str));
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
            let failed = crate::git::failed(self.dir(), &args, &ran);
            if failed.unanswered().is_some() {
                return Err(failed.into());
            }
            refused.clear();
            refused.push_str(ran.stderr.trim());
        }
        Ok(ran.code == Some(0))
    }

    pub(crate) fn push_fence(
        &self,
        store: &mut Store,
        attempt: u32,
        key: &str,
        fence: &mut Fence,
    ) -> Result<Hold, Error> {
        let branch = &fence.branch.clone();
        let mut refused = String::new();
        for _ in 0..FENCE_ROUNDS {
            let Some(tip) = self.remote_tip(branch)? else {
                if self.push_claim(&fence.claim, branch, None, &mut refused)? {
                    self.fetch_tip(branch)?;
                    return Ok(Hold::Held);
                }
                continue;
            };
            let tip = {
                let fetched = self.fetch_tip(branch)?;
                if fetched == tip { tip } else { fetched }
            };
            if holds_at(&self.git, self.dir(), key, &fence.claim, &tip)? {
                return Ok(Hold::Held);
            }
            if is_ancestor(&self.git, self.dir(), &tip, &fence.claim)? {
                if self.push_claim(&fence.claim, branch, Some(&tip), &mut refused)? {
                    self.fetch_tip(branch)?;
                    tracing::info!(
                        name: "fence.extended",
                        unit = fence.unit.0,
                        branch,
                        from = tip,
                        claim = fence.claim,
                        "fence.extended"
                    );
                    return Ok(Hold::Held);
                }
                continue;
            }
            if let Some(open) = open_for(self.gh, self.repo, &self.repo.root, branch)? {
                return Ok(Hold::Lost {
                    by: EndedBy::ClaimedElsewhere,
                    why: format!(
                        "{branch} is held for {key} by another holder's claim, and its open pull request #{} ({}) says so: the unit is dropped, and the issue is taken again once that pull request is closed",
                        open.number, open.url
                    ),
                });
            }
            let seen = self.claim_or_tip(key, &tip)?;
            if let Some(why) = self.held_with_no_pull_request(Some(store), key, branch, &seen)? {
                return Ok(Hold::Lost {
                    by: EndedBy::ClaimedElsewhere,
                    why,
                });
            }
            let kept = self.keep_tip(
                key,
                &fence.repo,
                fence.issue,
                &tip,
                &[&self.base()?, &fence.claim],
            )?;
            let redated = self.redated(&fence.claim, kept.as_deref())?;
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
            if self.push_claim(&fence.claim, branch, Some(&tip), &mut refused)? {
                self.fetch_tip(branch)?;
                tracing::info!(
                    name: "fence.taken_over",
                    unit = fence.unit.0,
                    branch,
                    from = tip,
                    claim = fence.claim,
                    "fence.taken_over"
                );
                return Ok(Hold::Held);
            }
        }
        Err(Error::FenceKeptMoving {
            branch: branch.clone(),
            rounds: FENCE_ROUNDS,
            why: refused,
        })
    }

    fn redated(&self, claim: &str, kept: Option<&str>) -> Result<String, Error> {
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
        let mut message = kept::without_kept_tip(message.trim()).to_owned();
        if let Some(kept) = kept {
            message.push('\n');
            message.push_str(kept);
        }
        args.extend(["-m", &message]);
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

    pub(crate) fn draft_body(
        &self,
        repo: &str,
        issue: u64,
        claim: &str,
        login: Option<&str>,
        beside: &[FencePullRequest],
    ) -> Result<String, Error> {
        let mut body = format!(
            "{}\n\n{}",
            closes_line(repo, issue),
            part(
                login,
                self.gh.factory.as_deref(),
                ClaimStands::BeingWorked,
                self.now,
            )
        );
        if !beside.is_empty() {
            body.push_str("\n\nOther open pull requests for this issue:");
            for pull in beside {
                body.push_str(&format!("\n- [#{}]({})", pull.number, pull.url));
            }
        }
        self.note_kept_tip(&mut body, repo, issue, claim)?;
        Ok(body)
    }

    pub(crate) fn open_draft(
        &self,
        key: &str,
        fence: &Fence,
        title: &str,
        beside: &[FencePullRequest],
    ) -> Result<Result<FencePullRequest, String>, Error> {
        let root = &self.repo.root;
        if let Some(open) = open_for(self.gh, self.repo, root, &fence.branch)? {
            if let Err(why) = self.holds(key, fence)? {
                return Ok(Err(why));
            }
            return Ok(Ok(FencePullRequest {
                number: open.number,
                url: open.url,
            }));
        }
        let login = self.gh.impatient().signed_in_login(root);
        if let Err(error) = &login {
            tracing::warn!(
                name: "fence.login_unknown",
                unit = fence.unit.0,
                why = %error,
                "fence.login_unknown"
            );
        }
        let body = self.draft_body(
            &fence.repo,
            fence.issue,
            &fence.claim,
            login.ok().as_deref(),
            beside,
        )?;
        let open = self.new_draft(&fence.branch, title, &body)?;
        if let Err(why) = self.holds(key, fence)? {
            return Ok(Err(why));
        }
        Ok(Ok(FencePullRequest {
            number: open.number,
            url: open.url,
        }))
    }

    pub(crate) fn new_draft(&self, branch: &str, title: &str, body: &str) -> Result<Listed, Error> {
        let root = &self.repo.root;
        let head = self.repo.unit_heads()?.named(branch);
        self.gh.run(
            root,
            &[
                "pr",
                "create",
                "--draft",
                "--head",
                &head,
                "--base",
                &self.repo.branch,
                "--title",
                title,
                "--body",
                body,
            ],
        )?;
        open_for(self.gh, self.repo, root, branch)?.ok_or_else(|| {
            gh_answer(
                &format!("pr list --head {branch}"),
                "[]",
                "no open pull request right after gh pr create made one",
            )
        })
    }

    fn pull_state(&self, number: u64) -> Result<PullState, Error> {
        let path = format!("repos/{{owner}}/{{repo}}/pulls/{number}");
        let shown = self.gh.run(&self.repo.root, &["api", &path])?;
        serde_json::from_str(&shown)
            .map_err(|error| gh_answer(&format!("api {path}"), &shown, error))
    }

    pub(crate) fn hold(&self, store: &mut Store, claim: &Claim) -> Result<Hold, Error> {
        let unit = &claim.unit;
        let Some(fence) = tracker::fence_of(store.sql()?, unit.id)? else {
            return Ok(Hold::Held);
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
                return Ok(Hold::Held);
            }
            if let Err(why) = self.holds(&key, &fence)? {
                self.forget_its_remarks_unless_taken_over(&key, &fence)?;
                return Ok(Hold::Lost {
                    by: EndedBy::ClaimedElsewhere,
                    why,
                });
            }
            let PullState::Open { body } = state else {
                self.forget_its_remarks(&fence);
                return Ok(Hold::LetGo {
                    why: draft_closed(&key, recorded, false),
                });
            };
            if telling(&body.unwrap_or_default(), ClaimStands::BeingWorked).is_some() {
                self.tell_where_it_stands(unit.id, recorded.number, ClaimStands::BeingWorked);
            }
            return Ok(Hold::Held);
        }
        let looked = self.look(&fence.repo, fence.issue)?;
        if looked.closed {
            return Ok(Hold::Lost {
                by: EndedBy::IssueClosed,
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
            return Ok(Hold::Lost {
                by: EndedBy::ClaimedElsewhere,
                why: held_elsewhere(&key, closing, self.now),
            });
        }
        if let Some(why) =
            crate::claim_request::keeps_from_taking_over(store, self, &key, &fence, &looked)?
        {
            return Ok(Hold::Lost {
                by: EndedBy::ClaimedElsewhere,
                why,
            });
        }
        let mut fence = fence;
        match self.push_fence(store, claim.attempt, &key, &mut fence)? {
            Hold::Held => {}
            lost => return Ok(lost),
        }
        let opened = match self.open_draft(&key, &fence, &unit.title, &looked.beside)? {
            Ok(opened) => opened,
            Err(why) => {
                return Ok(Hold::Lost {
                    by: EndedBy::ClaimedElsewhere,
                    why,
                });
            }
        };
        Tracker::new(store).fence_opened_beside(unit.id, claim.attempt, &opened, &looked.beside)?;
        if crate::claim_request::took_over(store, &key, opened.number, self.now)? {
            crate::claim_confirm::confirm_a_takeover(store, self, unit.id);
        } else {
            crate::claim_confirm::opened(store, unit.id, self.now)?;
        }
        Ok(Hold::Held)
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
            self.forget_its_remarks_unless_taken_over(key, fence)?;
            return Ok(false);
        }
        if !matches!(self.pull_state(recorded.number)?, PullState::Open { .. }) {
            self.forget_its_remarks(fence);
            return Ok(false);
        }
        let number = recorded.number.to_string();
        let why = written_by_wf(why);
        let args = ["pr", "close", &number, "--comment", &why];
        self.gh.run(&self.repo.root, &args)?;
        self.forget_its_remarks(fence);
        Ok(true)
    }

    pub(crate) fn forget_its_remarks_unless_taken_over(
        &self,
        key: &str,
        fence: &Fence,
    ) -> Result<(), Error> {
        if self.taken_over(key, fence)?.is_none() {
            self.forget_its_remarks(fence);
        }
        Ok(())
    }

    fn forget_its_remarks(&self, fence: &Fence) {
        forget_remarks_heard_or_warn(&self.git, self.repo, fence.unit, &fence.branch);
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use std::path::Path;
    use std::time::Duration;

    use super::{CLAIM_TRAILER, Spliced, age_in_words, splice};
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
        } = splice(&GIT, dir, "k", &base, &work).unwrap()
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
        match splice(&GIT, dir, "k", onto, head).unwrap() {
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

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use sha2::Digest;
use store::Store;
use tracker::ClosedIssue;

use super::{
    ClosingPullRequest, IssueListing, IssueQueue, OpenPullRequest, ReadFor, TITLE_LEFT_OUT,
    TITLE_UNKNOWN, numbers_in_order,
};
use crate::git::{Tool, failed_running};
use crate::github::{hold_github, write_github};
use crate::issues::{KEEP_LISTING, NextPage, Pages, issue_key};
use crate::sign_in::QueueSignIn;
use crate::{
    Error, FRESH_ISSUES_ENV, Issue, IssueLabel, Issues, Listing, NOT_THE_FACTORYS_WORDS,
    TakeFailed, ToolError,
};

const FULL_READ_INTERVAL: SignedDuration = SignedDuration::from_mins(10);

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Detail {
    pub issue: Issue,
    pub trusted: bool,
    pub text_hold: bool,
    pub other: bool,
    pub pulls: Vec<ClosingPullRequest>,
    pub needs: BTreeSet<u64>,
    pub blockers: BTreeSet<u64>,
    pub holds: Vec<String>,
    pub assigned_elsewhere: Option<String>,
    pub unverified: BTreeSet<u64>,
}

impl Detail {
    pub(super) fn verify_prerequisites(&mut self, issues: &Issues) -> Result<(), TakeFailed> {
        for p in std::mem::take(&mut self.unverified) {
            let state = match super::prerequisite(issues, p) {
                Ok(state) => state,
                Err(TakeFailed::Tracker(why) | TakeFailed::GithubCall(why)) => {
                    self.unverified.insert(p);
                    crate::unread::some_left_unread();
                    tracing::warn!(name:"issue.unverified",issue=self.issue.number,prerequisite=p,why,"issue.unverified");
                    continue;
                }
                Err(error) => return Err(error),
            };
            if state["state"] == "OPEN" {
                self.needs.insert(p);
            } else if state["state"] != "CLOSED" || state["stateReason"] != "COMPLETED" {
                self.holds.push(format!("#{p} (verify completion)"));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Details {
    pub open: BTreeMap<u64, Detail>,
    pub closed: BTreeMap<u64, Vec<Timestamp>>,
}

impl Details {
    fn extend(&mut self, more: Self) {
        self.open.extend(more.open);
        self.closed.extend(more.closed);
    }

    pub(super) fn into_listing(
        mut self,
        repo: &str,
        store: &Store,
        mut others: Option<&mut BTreeSet<u64>>,
    ) -> Result<IssueListing, TakeFailed> {
        for (n, detail) in &mut self.open {
            if detail.other
                && let Some(others) = &mut others
            {
                others.insert(*n);
            }
            if detail.assigned_elsewhere.is_some() && super::holds_a_claim(store, repo, *n)? {
                detail.assigned_elsewhere = None;
            }
        }
        Ok(self.confirmed(repo))
    }

    pub(super) fn confirmed(self, repo: &str) -> IssueListing {
        let mut listing = IssueListing::default();
        for (n, times) in self.closed {
            listing
                .closed_before
                .extend(times.into_iter().map(|at| ClosedIssue {
                    key: issue_key(repo, n),
                    at,
                }));
        }
        for (n, mut detail) in self.open {
            if let Some(why) = detail.assigned_elsewhere {
                listing.assigned_elsewhere.insert(n, why);
            }
            if detail.text_hold {
                listing
                    .factory_holds
                    .insert(n, NOT_THE_FACTORYS_WORDS.to_owned().into());
            }
            for p in detail.unverified {
                detail
                    .holds
                    .push(format!("#{p} (cannot verify prerequisite)"));
            }
            if !detail.holds.is_empty() {
                listing.holds.insert(n, detail.holds);
            }
            listing.graph.insert(n, detail.needs);
            listing
                .pull_requests
                .extend(detail.pulls.into_iter().map(|pr| OpenPullRequest {
                    number: pr.number,
                    branch: pr.head_ref_name,
                    issue: n,
                    issue_title: detail.trusted.then(|| detail.issue.title.clone()),
                }));
            listing.open.push(detail.issue);
        }
        listing
    }
}

#[derive(Serialize, Deserialize)]
struct Saved {
    etag: String,
    full_at: Timestamp,
    since: Timestamp,
    details: Details,
    for_status_only: bool,
    next_page: Option<NextPage>,
}

pub(super) struct Confirmation {
    path: PathBuf,
    _lock: File,
    saved: Saved,
    at: Timestamp,
    changed: Option<Vec<u64>>,
    save: bool,
}

#[derive(Deserialize)]
struct Updated {
    number: u64,
    labels: Vec<IssueLabel>,
    state: Option<String>,
    pull_request: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct LinkedIssue {
    number: u64,
    repository: super::Repository,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClosingIssues {
    total_count: usize,
    nodes: Vec<LinkedIssue>,
}

fn linked_issues(issues: &Issues, pulls: &[u64]) -> Result<Option<BTreeSet<u64>>, Error> {
    let Some((owner, name)) = issues.repo().split_once('/') else {
        return Ok(None);
    };
    let mut linked = BTreeSet::new();
    for batch in pulls.chunks(super::ASKED_AT_ONCE) {
        let fields: String = batch.iter().map(|n| format!(
            "p{n}:pullRequest(number:{n}){{closingIssuesReferences(first:100){{totalCount nodes{{number repository{{nameWithOwner}}}}}}}} "
        )).collect();
        let query = format!(
            "query=query QueuePullRequests($owner:String!,$name:String!){{repository(owner:$owner,name:$name){{{fields}}}}}"
        );
        let raw = issues.gh.impatient().asking_about("pr", batch).run(
            &issues.dir,
            &[
                "api",
                "graphql",
                "-f",
                &query,
                "-f",
                &format!("owner={owner}"),
                "-f",
                &format!("name={name}"),
            ],
        )?;
        let mut answer: serde_json::Value = serde_json::from_str(&raw)?;
        if !answer["errors"].is_null() {
            return Ok(None);
        }
        for n in batch {
            let links =
                answer["data"]["repository"][format!("p{n}")]["closingIssuesReferences"].take();
            let Ok(links) = serde_json::from_value::<ClosingIssues>(links) else {
                return Ok(None);
            };
            if links.total_count != links.nodes.len() {
                return Ok(None);
            }
            linked.extend(
                links
                    .nodes
                    .into_iter()
                    .filter(|issue| issue.repository.name.eq_ignore_ascii_case(issues.repo()))
                    .map(|issue| issue.number),
            );
        }
    }
    Ok(Some(linked))
}

fn changed(issues: &Issues, label: &str, saved: &Saved) -> Result<Option<Vec<u64>>, Error> {
    let path = format!(
        "repos/{}/issues?state=all&sort=updated&direction=asc&per_page=100&since={}",
        issues.repo(),
        saved.since
    );
    let raw = issues
        .gh
        .impatient()
        .run(&issues.dir, &["api", &path, "--paginate", "--slurp"])?;
    let Ok(pages) = serde_json::from_str::<Vec<Vec<Updated>>>(&raw) else {
        return Ok(None);
    };
    let mut touched = BTreeSet::new();
    let mut read = BTreeSet::new();
    let mut open_pulls = Vec::new();
    for issue in pages.into_iter().flatten() {
        touched.insert(issue.number);
        if issue.pull_request.is_some() {
            if issue.state.as_deref() == Some("open") {
                open_pulls.push(issue.number);
            }
            continue;
        }
        if saved.details.open.contains_key(&issue.number)
            || issue.labels.iter().any(|l| l.name == label)
        {
            read.insert(issue.number);
        }
    }
    for (&number, detail) in &saved.details.open {
        if !detail.blockers.is_disjoint(&touched)
            || detail.pulls.iter().any(|pr| touched.contains(&pr.number))
        {
            read.insert(number);
        }
    }
    let known = &saved.details.open;
    if !saved.for_status_only && !open_pulls.is_empty() && known.keys().any(|n| !read.contains(n)) {
        let linked = linked_issues(issues, &open_pulls)?;
        read.extend(
            known
                .keys()
                .filter(|n| linked.as_ref().is_none_or(|links| links.contains(n))),
        );
    }
    Ok(Some(read.into_iter().collect()))
}

fn probe(
    issues: &Issues,
    sign_in: &QueueSignIn,
    etag: Option<&str>,
) -> Result<Option<String>, ToolError> {
    let path = format!(
        "repos/{}/issues?state=all&sort=updated&direction=desc&per_page=1",
        issues.repo()
    );
    let mut args = vec!["api", &path, "--include"];
    let header;
    if let Some(etag) = etag {
        header = format!("If-None-Match: {etag}");
        args.extend(["-H", &header]);
    }
    let Some(ran) = sign_in.ran(&issues.gh.impatient(), &issues.dir, &args)? else {
        return Ok(None);
    };
    if ran.code == Some(0) || http_status(&ran.stdout) == Some("304") {
        Ok(Some(ran.stdout))
    } else {
        Err(failed_running(
            Tool::gh(&issues.gh.program),
            &issues.dir,
            &args,
            &ran,
        ))
    }
}

fn http_status(raw: &str) -> Option<&str> {
    raw.lines()
        .next()?
        .strip_prefix("HTTP/")?
        .split_whitespace()
        .nth(1)
}

#[derive(Deserialize)]
struct Latest {
    updated_at: Timestamp,
}

fn response(raw: &str, saved: Option<&Saved>, at: Timestamp) -> Option<(String, Timestamp, bool)> {
    match http_status(raw)? {
        "304" => {
            let saved = saved?;
            Some((saved.etag.clone(), saved.since, true))
        }
        "200" => {
            let etag = raw
                .lines()
                .skip(1)
                .take_while(|line| !line.is_empty())
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.eq_ignore_ascii_case("etag"))
                .map(|(_, value)| value.trim())
                .filter(|value| !value.is_empty())?;
            let (_, body) = raw
                .split_once("\r\n\r\n")
                .or_else(|| raw.split_once("\n\n"))?;
            let latest: Vec<Latest> = serde_json::from_str(body).ok()?;
            let updated = latest.first().map_or(at, |issue| issue.updated_at);
            let including_ties = updated
                .checked_sub(SignedDuration::from_secs(1))
                .unwrap_or(updated);
            Some((etag.to_owned(), including_ties, false))
        }
        _ => None,
    }
}

impl IssueQueue {
    pub(super) fn confirmation(
        &self,
        issues: &Issues,
        mine: bool,
        status: bool,
    ) -> Result<Option<Confirmation>, Error> {
        let gh = &issues.gh;
        let Some(file) = gh.backoff.file() else {
            return Ok(None);
        };
        if crate::take::taking_by_key() || std::env::var_os(FRESH_ISSUES_ENV).is_some() {
            return Ok(None);
        }
        let mut replacement = false;
        let (path, lock, saved, at, raw) = loop {
            let mut sign_in = gh.queue_sign_in(&issues.dir, file, replacement)?;
            sign_in.key.update(format!(
                "\0queue\0{}\0{}\0{}\0{:?}\0{:?}\0{}\0{mine}\0{}",
                issues.repo(),
                self.kind,
                self.label,
                gh.words_from,
                gh.labels_from,
                gh.respect_assignees,
                self.prerequisites.is_some()
            ));
            let path = file
                .with_added_extension(format!("issues-{:x}.json", sign_in.key.clone().finalize()));
            let Ok(lock) = hold_github(&path) else {
                return Ok(None);
            };
            let saved = Saved::read(&path);
            let at = gh.clock.now();
            match probe(issues, &sign_in, saved.as_ref().map(|s| s.etag.as_str())) {
                Ok(Some(raw)) => break (path, lock, saved, at, raw),
                Ok(None) if !replacement => replacement = true,
                Ok(None) => {
                    return Err(crate::sign_in::sign_in_failed(
                        "GitHub refused the replacement token too",
                    )
                    .into());
                }
                Err(error @ ToolError::Failed { .. }) if error.unanswered().is_none() => {
                    return Ok(None);
                }
                Err(error) => return Err(error.into()),
            }
        };
        let Some((etag, since, unchanged)) = response(&raw, saved.as_ref(), at) else {
            return Ok(None);
        };
        let mut next = Saved {
            etag,
            full_at: at,
            since,
            details: Details::default(),
            for_status_only: status,
            next_page: None,
        };
        let mut numbers = None;
        if let Some(old) = saved
            && (status || !old.for_status_only)
            && old.reusable_at(at)
        {
            numbers = if unchanged {
                Some(Vec::new())
            } else {
                changed(issues, self.label, &old)?
            };
            if let Some(read) = &numbers {
                next.full_at = old.full_at;
                next.details = old.details;
                next.next_page = old.next_page;
                next.for_status_only = old.for_status_only;
                for n in read {
                    next.details.open.remove(n);
                    next.details.closed.remove(n);
                }
            }
        }
        Ok(Some(Confirmation {
            path,
            _lock: lock,
            saved: next,
            at,
            save: !unchanged || numbers.is_none(),
            changed: numbers,
        }))
    }

    fn refresh(
        &self,
        issues: &Issues,
        confirmation: &mut Confirmation,
        mine: bool,
    ) -> Result<(), TakeFailed> {
        let details = &mut confirmation.saved.details;
        for detail in details
            .open
            .values_mut()
            .filter(|detail| !detail.unverified.is_empty())
        {
            let missing = detail.unverified.len();
            detail.verify_prerequisites(issues)?;
            if detail.unverified.len() < missing {
                confirmation.save = true;
            }
        }
        if let Some(numbers) = &confirmation.changed {
            let (more, _) = self.read_with_people(issues, numbers, ReadFor::Refresh, None, mine)?;
            details.extend(more);
        }
        Ok(())
    }

    fn read_page(
        &self,
        issues: &Issues,
        pages: &mut Pages<'_>,
        mine: bool,
        known: &Details,
    ) -> Result<Option<Details>, TakeFailed> {
        let Some(page) = pages.next()? else {
            return Ok(None);
        };
        let mut numbers = numbers_in_order(&page.issues);
        numbers.retain(|number| !known.open.contains_key(number));
        self.read_with_people(issues, &numbers, ReadFor::Refresh, None, mine)
            .map(|(details, _)| Some(details))
    }

    pub(super) fn confirmed_status(
        &self,
        issues: &Issues,
        mut confirmation: Confirmation,
        mine: bool,
    ) -> Result<(Listing, BTreeSet<u64>), TakeFailed> {
        let at = confirmation.at;
        let mut pages = issues.oldest_first(&self.search(), SignedDuration::ZERO);
        let mut complete = confirmation.saved.next_page.is_none();
        if !confirmation.saved.for_status_only {
            self.refresh(issues, &mut confirmation, mine)?;
            if let Some(next) = &confirmation.saved.next_page {
                pages.resume(next);
                while let Some(more) =
                    self.read_page(issues, &mut pages, mine, &confirmation.saved.details)?
                {
                    confirmation.saved.details.extend(more);
                    confirmation.save = true;
                }
                confirmation.saved.next_page = pages.next_page();
                complete = pages.complete();
            }
        } else if confirmation
            .changed
            .as_ref()
            .is_none_or(|numbers| !numbers.is_empty())
        {
            let (listing, others) = match &confirmation.changed {
                Some(numbers) => {
                    self.status_among(issues, numbers, SignedDuration::ZERO, at, true)?
                }
                None => {
                    let listing = pages.read_all()?;
                    confirmation.saved.next_page = pages.next_page();
                    complete = listing.complete;
                    if mine {
                        let numbers = numbers_in_order(&listing.issues);
                        self.status_among(issues, &numbers, SignedDuration::ZERO, at, true)?
                    } else {
                        (
                            self.show_pages(issues, SignedDuration::ZERO, listing),
                            BTreeSet::new(),
                        )
                    }
                }
            };
            if mine || confirmation.changed.is_some() {
                complete &= listing.complete;
                confirmation.save = listing.complete;
            } else {
                confirmation.save = !listing
                    .issues
                    .iter()
                    .any(|issue| issue.title == TITLE_UNKNOWN);
            }
            for issue in listing.issues {
                confirmation.saved.details.open.insert(
                    issue.number,
                    Detail {
                        other: mine && others.contains(&issue.number),
                        issue,
                        trusted: true,
                        text_hold: false,
                        pulls: Vec::new(),
                        needs: BTreeSet::new(),
                        blockers: BTreeSet::new(),
                        holds: Vec::new(),
                        assigned_elsewhere: None,
                        unverified: BTreeSet::new(),
                    },
                );
            }
        }
        let details = confirmation.finish().details;
        let mut listing = Listing {
            at,
            issues: Vec::new(),
            complete,
        };
        let mut others = BTreeSet::new();
        for (n, mut item) in details.open {
            if item.other {
                others.insert(n);
            }
            item.issue.body.clear();
            if !item.trusted {
                item.issue.title = TITLE_LEFT_OUT.to_owned();
            }
            listing.issues.push(item.issue);
        }
        Ok((listing, others))
    }

    pub(super) fn each_page(
        &self,
        issues: &Issues,
        mine: bool,
        mut visit: impl FnMut(Details, bool) -> Result<bool, TakeFailed>,
    ) -> Result<bool, TakeFailed> {
        let _span = tracing::debug_span!(
            "issues.listing",
            repo = issues.repo(),
            label = self.label,
            mine
        )
        .entered();
        let Some(mut confirmation) = self.confirmation(issues, mine, false)? else {
            let mut pages = issues.oldest_first(&self.search(), KEEP_LISTING);
            while let Some(page) = pages.next()? {
                let numbers = numbers_in_order(&page.issues);
                let (more, _) =
                    self.read_with_people(issues, &numbers, ReadFor::Listing, None, mine)?;
                if !visit(more, pages.on_the_first() && !pages.complete())? {
                    break;
                }
            }
            return Ok(pages.complete());
        };

        let mut pages = issues.oldest_first(&self.search(), SignedDuration::ZERO);
        if confirmation.changed.is_some() {
            self.refresh(issues, &mut confirmation, mine)?;
        } else if let Some(first) =
            self.read_page(issues, &mut pages, mine, &confirmation.saved.details)?
        {
            confirmation.saved.details = first;
            confirmation.saved.next_page = pages.next_page();
        }
        let path = confirmation.path.clone();
        let saved = confirmation.finish();
        let Some(next) = &saved.next_page else {
            visit(saved.details, false)?;
            return Ok(true);
        };
        if !visit(saved.details.clone(), true)? {
            return Ok(false);
        }
        pages.resume(next);
        let mut later = Details::default();
        while let Some(more) = self.read_page(issues, &mut pages, mine, &saved.details)? {
            later.extend(more.clone());
            if !visit(more, false)? {
                break;
            }
        }
        saved.share_continuation(&path, pages.next_page(), later);
        Ok(pages.complete())
    }
}

impl Confirmation {
    fn finish(self) -> Saved {
        if self.save {
            self.saved.share(&self.path);
        }
        self.saved
    }
}

impl Saved {
    fn read(path: &Path) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(path).ok()?).ok()
    }

    fn reusable_at(&self, at: Timestamp) -> bool {
        let limit = if self.next_page.is_some() {
            KEEP_LISTING
        } else {
            FULL_READ_INTERVAL
        };
        (SignedDuration::ZERO..limit).contains(&at.duration_since(self.full_at))
    }

    fn share_continuation(&self, path: &Path, next: Option<NextPage>, later: Details) {
        if self.next_page == next {
            return;
        }
        let Ok(_lock) = hold_github(path) else {
            return;
        };
        if let Some(mut current) = Self::read(path)
            && current.etag == self.etag
            && current.full_at == self.full_at
            && current.next_page == self.next_page
        {
            current.next_page = next;
            current.details.extend(later);
            current.share(path);
        }
    }

    fn share(&self, path: &Path) {
        if let Err(error) = write_github(path, self) {
            tracing::warn!(name: "issues.not_shared", path = %path.display(), why = %error, "issues.not_shared");
        }
    }
}

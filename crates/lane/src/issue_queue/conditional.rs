use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use sha2::Digest;
use tracker::ClosedIssue;

use super::{
    ClosingPullRequest, IssueListing, IssueQueue, OpenPullRequest, ReadFor, TITLE_LEFT_OUT,
    TITLE_UNKNOWN, numbers_in_order,
};
use crate::github::{hold_github, write_github};
use crate::issues::{KEEP_LISTING, issue_key};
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
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Details {
    pub open: BTreeMap<u64, Detail>,
    pub closed: BTreeMap<u64, Vec<Timestamp>>,
    #[serde(skip)]
    pub incomplete: bool,
}

impl Details {
    fn extend(&mut self, more: Self) {
        self.open.extend(more.open);
        self.closed.extend(more.closed);
        self.incomplete |= more.incomplete;
    }

    pub(super) fn into_listing(
        self,
        repo: &str,
        mut others: Option<&mut BTreeSet<u64>>,
    ) -> IssueListing {
        let mut listing = IssueListing::default();
        for (n, times) in self.closed {
            listing
                .closed_before
                .extend(times.into_iter().map(|at| ClosedIssue {
                    key: issue_key(repo, n),
                    at,
                }));
        }
        for (n, detail) in self.open {
            if detail.other
                && let Some(others) = &mut others
            {
                others.insert(n);
            }
            if detail.text_hold {
                listing
                    .factory_holds
                    .insert(n, NOT_THE_FACTORYS_WORDS.to_owned().into());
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
}

pub(super) struct Confirmation {
    path: PathBuf,
    _lock: File,
    saved: Saved,
    at: Timestamp,
    changed: Option<Vec<u64>>,
    unchanged: bool,
}

#[derive(Deserialize)]
struct Updated {
    number: u64,
    labels: Vec<IssueLabel>,
    pull_request: Option<serde::de::IgnoredAny>,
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
    for issue in pages
        .into_iter()
        .flatten()
        .filter(|issue| issue.pull_request.is_none())
    {
        touched.insert(issue.number);
        if saved.details.open.contains_key(&issue.number)
            || issue.labels.iter().any(|l| l.name == label)
        {
            read.insert(issue.number);
        }
    }
    for (&number, detail) in &saved.details.open {
        if !detail.blockers.is_disjoint(&touched) {
            read.insert(number);
        }
    }
    Ok(Some(read.into_iter().collect()))
}

fn probe(issues: &Issues, etag: Option<&str>) -> Result<String, ToolError> {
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
    issues.gh.impatient().run(&issues.dir, &args)
}

#[derive(Deserialize)]
struct Latest {
    updated_at: Timestamp,
}

fn response(raw: &str, saved: Option<&Saved>, at: Timestamp) -> Option<(String, Timestamp, bool)> {
    let mut headers = raw.lines().take_while(|line| !line.is_empty());
    match headers
        .next()?
        .strip_prefix("HTTP/")?
        .split_whitespace()
        .nth(1)?
    {
        "304" => {
            let saved = saved?;
            Some((saved.etag.clone(), saved.since, true))
        }
        "200" => {
            let etag = headers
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
        let mut key = gh.queue_key()?;
        key.update(format!(
            "\0queue\0{}\0{}\0{}\0{:?}\0{:?}\0{mine}\0{}",
            issues.repo(),
            self.kind,
            self.label,
            gh.words_from,
            gh.labels_from,
            self.prerequisites.is_some()
        ));
        let path = file.with_added_extension(format!("issues-{:x}.json", key.finalize()));
        let Ok(lock) = hold_github(&path) else {
            return Ok(None);
        };
        let saved: Option<Saved> = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        let at = gh.clock.now();
        let raw = match probe(issues, saved.as_ref().map(|s| s.etag.as_str())) {
            Ok(raw) => raw,
            Err(error @ ToolError::Failed { .. }) if error.unanswered().is_none() => {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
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
        };
        let mut numbers = None;
        if let Some(old) = saved
            && (status || !old.for_status_only)
            && (SignedDuration::ZERO..FULL_READ_INTERVAL).contains(&at.duration_since(old.full_at))
        {
            numbers = if unchanged {
                Some(Vec::new())
            } else {
                changed(issues, self.label, &old)?
            };
            if let Some(read) = &numbers {
                next.full_at = old.full_at;
                next.details = old.details;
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
            unchanged: unchanged && numbers.is_some(),
            changed: numbers,
        }))
    }

    pub(super) fn confirmed_status(
        &self,
        issues: &Issues,
        confirmation: Confirmation,
        mine: bool,
    ) -> Result<(Listing, BTreeSet<u64>), TakeFailed> {
        let at = confirmation.at;
        let mut more = Details::default();
        let mut complete = true;
        if let Some(numbers) = &confirmation.changed
            && (numbers.is_empty() || !confirmation.saved.for_status_only)
        {
            more = self
                .read_with_people(issues, numbers, ReadFor::Refresh, mine)?
                .0;
        } else {
            let (listing, others) = match &confirmation.changed {
                Some(numbers) => {
                    self.status_among(issues, numbers, SignedDuration::ZERO, at, true)?
                }
                None if mine => self.operator_pages(issues, SignedDuration::ZERO)?,
                None => (
                    self.show_pages(issues, SignedDuration::ZERO)?,
                    BTreeSet::new(),
                ),
            };
            complete = listing.complete;
            more.incomplete = !complete
                || listing
                    .issues
                    .iter()
                    .any(|issue| issue.title == TITLE_UNKNOWN);
            for issue in listing.issues {
                more.open.insert(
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
                    },
                );
            }
        }
        let details = confirmation.finish(more);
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
        let mut confirmation = self.confirmation(issues, mine, false)?;
        if let Some(confirmed) = confirmation.take_if(|c| c.changed.is_some()) {
            let numbers = confirmed.changed.as_deref().unwrap_or_default();
            let (more, _) = self.read_with_people(issues, numbers, ReadFor::Refresh, mine)?;
            visit(confirmed.finish(more), false)?;
            return Ok(true);
        }
        let (kept, read_for) = if confirmation.is_some() {
            (SignedDuration::ZERO, ReadFor::Refresh)
        } else {
            (KEEP_LISTING, ReadFor::Listing)
        };
        let mut pages = issues.oldest_first(&self.search(), kept);
        while let Some(page) = pages.next()? {
            let numbers = numbers_in_order(&page.issues);
            let (more, _) = self.read_with_people(issues, &numbers, read_for, mine)?;
            if let Some(confirmed) = &mut confirmation {
                confirmed.saved.details.extend(more.clone());
            }
            if pages.complete()
                && let Some(confirmed) = confirmation.take()
            {
                confirmed.share();
            }
            if !visit(more, pages.on_the_first() && !pages.complete())? {
                break;
            }
        }
        Ok(pages.complete())
    }
}

impl Confirmation {
    fn finish(mut self, more: Details) -> Details {
        self.saved.details.extend(more);
        if !self.unchanged {
            self.share();
        }
        self.saved.details
    }

    fn share(&self) {
        if self.saved.details.incomplete {
            return;
        }
        if let Err(error) = write_github(&self.path, &self.saved) {
            tracing::warn!(name: "issues.not_shared", path = %self.path.display(), why = %error, "issues.not_shared");
        }
    }
}

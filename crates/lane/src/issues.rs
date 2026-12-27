use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use machines::unit::State;
use serde::{Deserialize, Serialize};
use sha2::Digest;
use tracker::{Cause, NewFence, Outside, Tracker, Wait};

use crate::command::Run;
use crate::draft_close::Retried;
use crate::ending::EndedBy;
use crate::fence::{Hold, Ours, held_elsewhere};
use crate::github::{hold_github, write_github};
use crate::take::{PassedOnGithub, Take, TakeFailed, Took};
use crate::{Error, Gh};

pub const GITHUB_KEY_PREFIX: &str = "github:";
pub const ISSUE_FIELDS: &str = "number,title,body,state,url,labels,assignees";
const LISTED_FIELDS: &str = "number,title,body,state,url,labels,assignees,createdAt";
pub const ISSUE_LIST_LIMIT: u32 = 100;
pub const ISSUE_PAGES_LIMIT: u32 = 30;
const SEARCH_RESULTS_LIMIT: usize = 1000;
pub const FRESH_ISSUES_ENV: &str = "WF_FRESH_ISSUES";
pub(crate) const KEEP_LISTING: SignedDuration = SignedDuration::from_mins(1);
pub const ISSUE_COMMAND_LIMIT: SignedDuration = SignedDuration::from_secs(120);
pub const HELD_ELSEWHERE_RELOOK: SignedDuration = SignedDuration::from_mins(5);
pub const HELD_ELSEWHERE_EVENT: &str = "issue.held_elsewhere";
pub const BRANCH_HELD_ELSEWHERE_EVENT: &str = "issue.branch_held_elsewhere";
pub const ISSUE_TAKEN_EVENT: &str = "issue.taken";

pub(crate) type PassedOver = BTreeMap<String, Timestamp>;

struct SharedLook {
    path: PathBuf,
    _lock: std::fs::File,
}

impl SharedLook {
    fn lock(gh: &Gh, at: &IssueRef) -> Option<Self> {
        let file = gh.backoff.file()?;
        let mut key = gh.sign_in_key();
        key.update([0]);
        key.update(at.key().to_ascii_lowercase());
        let path = file.with_added_extension(format!("held-{:x}.json", key.finalize()));
        match hold_github(&path) {
            Ok(lock) => Some(Self { path, _lock: lock }),
            Err(error) => {
                tracing::warn!(name: "issue.hold_not_shared", path = %path.display(), why = %error, "issue.hold_not_shared");
                None
            }
        }
    }

    fn read(&self) -> Option<Timestamp> {
        serde_json::from_slice(&std::fs::read(&self.path).ok()?).ok()
    }

    fn write(&self, until: Timestamp) {
        if let Err(error) = write_github(&self.path, &until) {
            tracing::warn!(name: "issue.hold_not_shared", path = %self.path.display(), why = %error, "issue.hold_not_shared");
        }
    }
}

impl Take<'_> {
    fn held_elsewhere_until(&self, key: &str) -> Option<Timestamp> {
        let (passed_over, clock) = self.passed_over.as_ref()?;
        passed_over
            .get(key)
            .copied()
            .filter(|until| *until > clock.now())
    }

    fn shared_hold(&mut self, key: &str, shared: &SharedLook) -> Option<Timestamp> {
        let (passed_over, clock) = self.passed_over.as_mut()?;
        let until = shared.read()?;
        let left = until.duration_since(clock.now());
        if left <= SignedDuration::ZERO || left > HELD_ELSEWHERE_RELOOK {
            return None;
        }
        passed_over.insert(key.to_owned(), until);
        Some(until)
    }

    fn passed_over_as_held_elsewhere(
        &mut self,
        key: &str,
        shared: Option<&SharedLook>,
    ) -> Option<Timestamp> {
        let (passed_over, clock) = self.passed_over.as_mut()?;
        let until = clock.now().checked_add(HELD_ELSEWHERE_RELOOK).ok()?;
        passed_over.insert(key.to_owned(), until);
        if let Some(shared) = shared {
            shared.write(until);
        }
        Some(until)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Listed {
    pub(crate) held_elsewhere: u32,
    pub(crate) other: u32,
    pub(crate) first_relook: Option<Timestamp>,
}

impl Listed {
    pub(crate) fn every_one_held_elsewhere_until(&self) -> Option<Timestamp> {
        (self.held_elsewhere > 0 && self.other == 0)
            .then_some(self.first_relook)
            .flatten()
    }

    fn held_until(&mut self, until: Timestamp) {
        self.held_elsewhere += 1;
        self.first_relook = Some(self.first_relook.map_or(until, |first| first.min(until)));
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Issue {
    pub number: u64,
    pub title: String,
    #[serde(default)]
    pub body: String,
    pub state: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub labels: Vec<IssueLabel>,
    #[serde(default)]
    pub assignees: Vec<Assignee>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct IssueLabel {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Assignee {
    pub login: String,
}

impl Issue {
    pub fn is_open(&self) -> bool {
        self.state.eq_ignore_ascii_case("open")
    }

    pub fn has_label(&self, name: &str) -> bool {
        self.labels.iter().any(|label| label.name == name)
    }

    pub fn assigned_elsewhere(&self, viewer: Option<&str>) -> Option<String> {
        let viewer = viewer
            .and_then(crate::claim_part::shown_login)
            .filter(|name| {
                !name.eq_ignore_ascii_case(crate::words::GITHUBS_NAME_FOR_A_DELETED_ACCOUNT)
            });
        if self.assignees.is_empty()
            || self.assignees.iter().any(|who| {
                viewer
                    .as_ref()
                    .is_some_and(|login| who.login.eq_ignore_ascii_case(login))
            })
        {
            return None;
        }
        let names = self
            .assignees
            .iter()
            .map(|who| {
                crate::claim_part::shown_login(&who.login).map_or_else(
                    || "an unknown account".to_owned(),
                    |login| format!("@{login}"),
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let unknown = if viewer.is_none() {
            " (the signed-in account is unknown)"
        } else {
            ""
        };
        Some(format!("assigned to {names}{unknown}"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct IssueRef {
    pub repo: String,
    pub number: u64,
}

impl IssueRef {
    pub fn key(&self) -> String {
        issue_key(&self.repo, self.number)
    }
}

pub(crate) fn issue_people(
    author: Option<String>,
    approver: Option<String>,
) -> tracker::IssuePeople {
    fn shown(login: Option<String>) -> String {
        login
            .and_then(|login| crate::claim_part::shown_login(&login))
            .filter(|login| {
                !login.eq_ignore_ascii_case(crate::words::GITHUBS_NAME_FOR_A_DELETED_ACCOUNT)
            })
            .unwrap_or_else(|| "unknown".to_owned())
    }

    tracker::IssuePeople {
        asked_by: shown(author),
        approved_by: shown(approver),
    }
}

pub fn issue_key(repo: &str, number: u64) -> String {
    format!("{GITHUB_KEY_PREFIX}{repo}#{number}")
}

pub fn issue_of_key(key: &str) -> Option<IssueRef> {
    let (repo, number) = key.strip_prefix(GITHUB_KEY_PREFIX)?.rsplit_once('#')?;
    Some(IssueRef {
        repo: repo.to_owned(),
        number: number.parse().ok()?,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AtTake {
    Escalate,
    SetAside,
}

fn is_parked(store: &store::Store, key: &str, now: Timestamp) -> Result<bool, tracker::Error> {
    let parked = tracker::parked_issues(store.sql()?, now)?;
    Ok(parked.iter().any(|issue| issue.key == key))
}

fn settle_at_take(
    take: &mut Take<'_>,
    candidate: &Outside,
    how: AtTake,
    cause: Cause,
    why_for: impl FnOnce(tracker::UnitId) -> String,
) -> Result<Option<Took>, TakeFailed> {
    take.brings = None;
    let (holder, ttl, now) = (take.holder, take.ttl, take.now);
    let claim =
        match take
            .tracker()
            .claim_outside(holder, ttl, now, std::slice::from_ref(candidate))?
        {
            Ok(claim) => claim,
            Err(Wait::Empty) => return Ok(None),
            Err(wait) => return Ok(Some(Took::Nothing(wait))),
        };
    let (id, attempt) = (claim.unit.id, claim.attempt);
    let why = why_for(id);
    if how == AtTake::SetAside {
        let drafts = crate::fence::Drafts {
            gh: take.gh.clone(),
            repo: take.repo.clone(),
            git_limit: take.git_limit,
        };
        match drafts.close(take.store, id, &why, now) {
            Ok(Some(closed)) => tracing::info!(
                name: "fence.closed",
                unit = id.0,
                attempt,
                number = closed.number,
                url = closed.url,
                "fence.closed"
            ),
            Ok(None) => {}
            Err(error) => tracing::warn!(
                name: "fence.not_closed",
                unit = id.0,
                attempt,
                why = %error,
                "fence.not_closed"
            ),
        }
    }
    let mut tracker = Tracker::new(take.store);
    match how {
        AtTake::Escalate => tracker.escalate_with_cause(id, attempt, &why, cause, now)?,
        AtTake::SetAside => tracker.set_aside_with_cause(id, attempt, &why, cause, now)?,
    };
    tracing::info!(
        name: "issue.settled_at_take",
        unit = id.0,
        attempt,
        key = candidate.key,
        how = ?how,
        why,
        "issue.settled_at_take"
    );
    if take.by_key() {
        Err(why.into())
    } else {
        Ok(None)
    }
}

pub(crate) fn take_queued_issue(
    take: &mut Take<'_>,
    unit: &tracker::Unit,
) -> Result<Option<Took>, TakeFailed> {
    let Some(key) = unit.key.as_deref() else {
        return Ok(None);
    };
    let at: Option<IssueRef> = serde_json::from_value(unit.payload.clone())
        .ok()
        .or_else(|| issue_of_key(key));
    let Some(at) = at else {
        let candidate = Outside {
            labels: unit.labels.clone(),
            ..Outside::new(key, &unit.title, &unit.kind)
        };
        return settle_at_take(
            take,
            &candidate,
            AtTake::Escalate,
            EndedBy::KeyNamesNoIssue.into(),
            |id| {
                format!(
                    "unit {id} is keyed {key}, which names no GitHub issue as {GITHUB_KEY_PREFIX}owner/repo#number, so it cannot be fenced: drop it, or add it again under the issue's key"
                )
            },
        );
    };
    let candidate = Outside {
        body: unit.body.clone(),
        labels: unit.labels.clone(),
        payload: Some(serde_json::json!(at)),
        priority: unit.priority,
        ..Outside::new(key, &unit.title, &unit.kind)
    };
    let issues = Issues::new(take.gh, &take.repo.root, &at.repo);
    issues.take_one(take, &candidate, OfferedBy::Factory)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listing {
    pub at: Timestamp,
    pub issues: Vec<Issue>,
    pub complete: bool,
}

#[derive(Deserialize)]
struct ListedIssue {
    #[serde(flatten)]
    issue: Issue,
    #[serde(rename = "createdAt")]
    created: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct LastSecond {
    created: Timestamp,
    seen: BTreeSet<u64>,
}

impl LastSecond {
    fn of(listed: &[ListedIssue], after: Option<&LastSecond>) -> Option<LastSecond> {
        let created = listed
            .iter()
            .map(|listed| listed.created)
            .collect::<Option<Vec<_>>>()?
            .into_iter()
            .max()?;
        let mut seen: BTreeSet<u64> = after
            .filter(|after| after.created == created)
            .map(|after| after.seen.clone())
            .unwrap_or_default();
        seen.extend(
            listed
                .iter()
                .filter(|listed| listed.created == Some(created))
                .map(|listed| listed.issue.number),
        );
        Some(LastSecond { created, seen })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Page {
    at: Timestamp,
    after: Option<LastSecond>,
    pub(crate) issues: Vec<Issue>,
    next_after: Option<LastSecond>,
}

impl Page {
    fn limit(after: Option<&LastSecond>) -> usize {
        let page = ISSUE_LIST_LIMIT as usize;
        page * (1 + after.map_or(0, |after| after.seen.len()) / page)
    }

    fn of(
        asked: &str,
        shown: &str,
        at: Timestamp,
        after: Option<&LastSecond>,
    ) -> Result<Page, Error> {
        let unreadable = |why: String| Error::GhAnswer {
            asked: asked.to_owned(),
            answer: shown.to_owned(),
            why,
        };
        let listed: Vec<ListedIssue> =
            serde_json::from_str(shown).map_err(|error| unreadable(error.to_string()))?;
        let full = listed.len() >= Page::limit(after).min(SEARCH_RESULTS_LIMIT);
        let next_after = if full {
            Some(LastSecond::of(&listed, after).ok_or_else(|| {
                unreadable(String::from(
                    "an issue on a full page has no createdAt, so the next page cannot be asked for",
                ))
            })?)
        } else {
            None
        };
        let seen = |number| after.is_some_and(|after| after.seen.contains(&number));
        Ok(Page {
            at,
            after: after.cloned(),
            issues: listed
                .into_iter()
                .map(|listed| listed.issue)
                .filter(|issue| !seen(issue.number))
                .collect(),
            next_after,
        })
    }

    fn read(
        path: &Path,
        after: Option<&LastSecond>,
        now: Timestamp,
        kept: SignedDuration,
    ) -> Option<Page> {
        let page: Page = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        (page.after.as_ref() == after
            && (SignedDuration::ZERO..kept).contains(&now.duration_since(page.at)))
        .then_some(page)
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct NextPage {
    read: u32,
    after: LastSecond,
}

pub(crate) struct Pages<'a> {
    issues: &'a Issues,
    search: String,
    kept: SignedDuration,
    read: u32,
    after: Option<LastSecond>,
}

impl Pages<'_> {
    pub(crate) fn next(&mut self) -> Result<Option<Page>, Error> {
        if self.complete() {
            return Ok(None);
        }
        if self.read == ISSUE_PAGES_LIMIT {
            crate::unread::some_left_unread();
            return Ok(None);
        }
        let page = self
            .issues
            .page(&self.search, self.read, self.after.as_ref(), self.kept)?;
        self.read += 1;
        self.after.clone_from(&page.next_after);
        Ok(Some(page))
    }

    pub(crate) fn on_the_first(&self) -> bool {
        self.read == 1
    }

    pub(crate) fn complete(&self) -> bool {
        self.read > 0 && self.after.is_none()
    }

    pub(crate) fn next_page(&self) -> Option<NextPage> {
        Some(NextPage {
            read: self.read,
            after: self.after.clone()?,
        })
    }

    pub(crate) fn resume(&mut self, next: &NextPage) {
        self.read = next.read;
        self.after = Some(next.after.clone());
    }

    pub(crate) fn read_all(&mut self) -> Result<Listing, Error> {
        let mut at = self.issues.gh.clock.now();
        let mut issues = Vec::new();
        while let Some(page) = self.next()? {
            at = at.min(page.at);
            issues.extend(page.issues);
        }
        Ok(Listing {
            at,
            issues,
            complete: self.complete(),
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) enum OfferedBy<'a> {
    Factory,
    Queue(&'a crate::IssueQueue),
    Reader(&'a tracker::IssuePeople),
    ByKey(&'a tracker::IssuePeople),
}

#[derive(Debug, Clone)]
pub struct Issues {
    pub(crate) gh: Gh,
    pub(crate) dir: PathBuf,
    repo: String,
}

impl Issues {
    pub fn new(gh: &Gh, dir: &Path, repo: &str) -> Issues {
        Issues {
            gh: gh.clone(),
            dir: dir.to_path_buf(),
            repo: repo.to_owned(),
        }
    }

    pub fn repo(&self) -> &str {
        &self.repo
    }

    pub fn list(&self, search: &str) -> Result<Vec<Issue>, Error> {
        let page = self.page(search, 0, None, KEEP_LISTING)?;
        if page.next_after.is_some() {
            crate::unread::some_left_unread();
        }
        Ok(page.issues)
    }

    pub(crate) fn oldest_first(&self, search: &str, kept: SignedDuration) -> Pages<'_> {
        Pages {
            issues: self,
            search: format!("{search} sort:created-asc"),
            kept,
            read: 0,
            after: None,
        }
    }

    fn page(
        &self,
        search: &str,
        index: u32,
        after: Option<&LastSecond>,
        kept: SignedDuration,
    ) -> Result<Page, Error> {
        let ask = || self.ask_for_page(search, index, after);
        let Some(file) = self.gh.backoff.file() else {
            return ask();
        };
        if crate::take::taking_by_key() || std::env::var_os(FRESH_ISSUES_ENV).is_some() {
            return ask();
        }
        let mut key = self.gh.issue_key_for_account();
        for part in [&self.repo, search, LISTED_FIELDS, &index.to_string()] {
            key.update([0]);
            key.update(part);
        }
        let path = file.with_added_extension(format!("issues-{:x}.json", key.finalize()));
        let _lock = match hold_github(&path) {
            Ok(lock) => lock,
            Err(error) => {
                tracing::warn!(name: "issues.not_shared", path = %path.display(), why = %error, "issues.not_shared");
                return ask();
            }
        };
        if let Some(page) = Page::read(&path, after, self.gh.clock.now(), kept) {
            tracing::debug!(name: "issues.reused", repo = self.repo, search, page = index + 1, "issues.reused");
            return Ok(page);
        }
        let page = ask()?;
        match write_github(&path, &page) {
            Ok(()) => {
                tracing::debug!(name: "issues.shared", repo = self.repo, search, page = index + 1, "issues.shared")
            }
            Err(error) => {
                tracing::warn!(name: "issues.not_shared", path = %path.display(), why = %error, "issues.not_shared")
            }
        }
        Ok(page)
    }

    fn ask_for_page(
        &self,
        search: &str,
        index: u32,
        after: Option<&LastSecond>,
    ) -> Result<Page, Error> {
        let search = match after {
            Some(after) => format!("{search} created:>={}", after.created),
            None => search.to_owned(),
        };
        let at = self.gh.clock.now();
        let shown = self.gh.impatient().run(
            &self.dir,
            &[
                "issue",
                "list",
                "--repo",
                &self.repo,
                "--state",
                "open",
                "--search",
                &search,
                "--limit",
                &Page::limit(after).to_string(),
                "--json",
                LISTED_FIELDS,
            ],
        )?;
        let page = Page::of(&format!("issue list --search {search}"), &shown, at, after)?;
        if page.next_after.is_some() && index + 1 == ISSUE_PAGES_LIMIT {
            tracing::warn!(
                name: "issues.listing_cut_short",
                repo = self.repo,
                search,
                pages = ISSUE_PAGES_LIMIT,
                "issues.listing_cut_short: open issues newer than the last page read are not seen"
            );
        }
        Ok(page)
    }

    pub fn view(&self, number: u64) -> Result<Issue, Error> {
        let shown = number.to_string();
        let args = [
            "issue",
            "view",
            &shown,
            "--repo",
            &self.repo,
            "--json",
            ISSUE_FIELDS,
        ];
        let shown = self.gh.run(&self.dir, &args)?;
        self.require_trusted_text(number)?;
        parse_issue(&format!("issue view {number}"), &shown)
    }

    pub(crate) fn require_trusted_text(&self, number: u64) -> Result<(), Error> {
        if self.gh.words_from == crate::WordsFrom::Everyone {
            return Ok(());
        }
        let shown = number.to_string();
        let args = [
            "issue", "view", &shown, "--repo", &self.repo, "--json", "id", "--jq", ".id",
        ];
        let id = self.gh.run(&self.dir, &args)?;
        let gh = self.gh.asking_about("issue", [number]);
        let trusted = gh.trusted(&self.dir, &[&id])?;
        if let Some(why) = trusted.text_refusal(&id) {
            return Err(Error::IssueByOthers {
                key: issue_key(&self.repo, number),
                why: why.to_owned(),
            });
        }
        Ok(())
    }

    pub fn comment(&self, number: u64, body: &str) -> Result<(), Error> {
        let words = self.comment_words(number, body);
        let args: Vec<&str> = words.iter().map(String::as_str).collect();
        self.gh.run(&self.dir, &args)?;
        Ok(())
    }

    pub fn close(&self, number: u64, comment: &str) -> Result<(), Error> {
        let words = self.close_words(number, comment);
        let args: Vec<&str> = words.iter().map(String::as_str).collect();
        self.gh.run(&self.dir, &args)?;
        Ok(())
    }

    pub fn outside(&self, issue: &Issue, kind: &str) -> Outside {
        let at = IssueRef {
            repo: self.repo.clone(),
            number: issue.number,
        };
        Outside {
            body: issue.body.clone(),
            payload: Some(serde_json::json!(at)),
            ..Outside::new(&at.key(), &issue.title, kind)
        }
    }

    pub(crate) fn operator(&self, take: &Take<'_>) -> Result<crate::AccountRole, TakeFailed> {
        let role = crate::Roles::new(&self.gh, &self.dir, &self.repo).signed_in(None)?;
        if role.may == crate::May::Unknown {
            return Err(role.why.into());
        }
        if role.may_merge() {
            return Ok(role);
        }
        if take.repo.fork.is_none() {
            return Err(format!(
                "{}. Configure .pushes_to_fork(REMOTE) before taking an issue.",
                role.why
            )
            .into());
        }
        take.repo.fork_can_be_named()?;
        Ok(role)
    }

    pub fn take_first(
        &self,
        take: &mut Take<'_>,
        candidates: impl IntoIterator<Item = Outside>,
    ) -> Result<Took, TakeFailed> {
        self.take_first_checked(take, candidates, OfferedBy::Factory)
    }

    pub(crate) fn take_first_checked(
        &self,
        take: &mut Take<'_>,
        candidates: impl IntoIterator<Item = Outside>,
        offered: OfferedBy<'_>,
    ) -> Result<Took, TakeFailed> {
        let candidates: Vec<Outside> = candidates
            .into_iter()
            .filter(|candidate| take.only_key.is_none_or(|key| candidate.key == key))
            .collect();
        for candidate in &candidates {
            if let Some(until) = take.held_elsewhere_until(&candidate.key) {
                take.listed.held_until(until);
                continue;
            }
            if let Some(took) = self.take_one(take, candidate, offered)? {
                take.listed.other += 1;
                return Ok(took);
            }
            match take.held_elsewhere_until(&candidate.key) {
                Some(until) => take.listed.held_until(until),
                None => take.listed.other += 1,
            }
        }
        Ok(Took::Nothing(Wait::Empty))
    }

    pub(crate) fn take_one(
        &self,
        take: &mut Take<'_>,
        candidate: &Outside,
        offered: OfferedBy<'_>,
    ) -> Result<Option<Took>, TakeFailed> {
        let at: IssueRef = candidate
            .payload
            .clone()
            .and_then(|payload| serde_json::from_value(payload).ok())
            .or_else(|| issue_of_key(&candidate.key))
            .ok_or_else(|| {
                format!(
                    "the candidate {} carries no issue: Issues::take_first takes the Outside that Issues::outside makes, which names the issue in its payload",
                    candidate.key
                )
            })?;
        let key = candidate.key.as_str();
        if take.held_elsewhere_until(key).is_some() {
            return Ok(None);
        }
        let existing = match crate::unit_with_key(take.store, key)? {
            Some(id) => {
                let (unit, _) = Tracker::new(take.store).show(id)?;
                if unit.state != State::Queued {
                    return Ok(None);
                }
                Some(unit)
            }
            None if !take.by_key() && is_parked(take.store, key, take.now)? => return Ok(None),
            None => None,
        };
        if !take.may_claim(existing.as_ref().map(|unit| unit.id))
            || take.is_under_its_level(key, existing.as_ref(), &candidate.kind)
        {
            return Ok(None);
        }
        let people = match offered {
            OfferedBy::Reader(people) | OfferedBy::ByKey(people) => Some(people.clone()),
            OfferedBy::Factory => None,
            OfferedBy::Queue(queue) => {
                let verified = queue.verify_to_take(take, self, at.number, None);
                if let Err(failed) = &verified {
                    take.passed_on_github.over(failed);
                }
                match verified {
                    Ok(_)
                        if take
                            .approved_by_others
                            .as_ref()
                            .is_some_and(|others| others.contains(&at.number)) =>
                    {
                        return Ok(None);
                    }
                    Ok((_, people)) => Some(people),
                    Err(TakeFailed::Tracker(why) | TakeFailed::GithubCall(why)) => {
                        crate::unread::some_left_unread();
                        tracing::info!(name:"issue.deferred",key,why,"issue.deferred");
                        return Ok(None);
                    }
                    Err(error) => return Err(error),
                }
            }
        };
        let existing_fence = match &existing {
            Some(unit) => {
                tracker::fence_of(take.store.sql().map_err(tracker::Error::from)?, unit.id)?
            }
            None => None,
        };
        if matches!(offered, OfferedBy::Factory) {
            let check_assignment = match &existing {
                _ if !self.gh.respect_assignees => false,
                None => true,
                Some(unit) => !tracker::has_issue_claim(
                    take.store.sql().map_err(tracker::Error::from)?,
                    unit.id,
                )?,
            };
            if check_assignment {
                let approval = crate::issue_queue::ApprovalFields::None;
                for record in crate::issue_queue::records(self, &[at.number], true, approval)? {
                    if let Err(error) = record.check_assignment() {
                        if take.by_key() {
                            return Err(error);
                        }
                        tracing::info!(name:"issue.deferred",key,why=%error,"issue.deferred");
                        return Ok(None);
                    }
                }
            }
            match self.require_trusted_text(at.number) {
                Ok(()) => {}
                Err(error @ Error::IssueByOthers { .. }) if !take.by_key() => {
                    tracing::info!(name:"issue.deferred",key,why=%error,"issue.deferred");
                    return Ok(None);
                }
                Err(error) => return Err(error.into()),
            }
        }
        let mut gh = self.gh.impatient();
        gh.factory = gh.factory.or_else(|| take.gh.factory.clone());
        let site = crate::fence::Site {
            gh: &gh,
            ..take.site()
        };
        let operator = match offered {
            OfferedBy::Factory if take.by_key() => Some(self.operator(take)?),
            _ => None,
        };
        let as_reader = matches!(offered, OfferedBy::Reader(_))
            || operator.as_ref().is_some_and(|role| !role.may_merge());
        let recorded = |author| {
            Some(people.unwrap_or_else(|| issue_people(author, operator.map(|role| role.login))))
        };
        if as_reader {
            if existing_fence.is_some() {
                return Err(format!("{key} already has a GitHub claim here. Release it before taking the issue as a reader.").into());
            }
            let (notice, author) = site.closing_notice(&at.repo, at.number)?;
            let (holder, ttl, now) = (take.holder, take.ttl, take.now);
            let took = Took::from(
                take.tracker()
                    .with_issue_people(recorded(author))
                    .claim_outside(holder, ttl, now, std::slice::from_ref(candidate))?,
            );
            if matches!(took, Took::Claimed(_)) {
                take.notice = notice;
            }
            return Ok(Some(took));
        }
        let branch = match &existing {
            Some(unit) => crate::unit_branch(take.store, unit.id)?,
            None => tracker::branch_from_key(key),
        };
        if let Retried::StillOpen { why } = crate::draft_close::retry(take.store, &site, Some(key))?
        {
            match why.map(TakeFailed::from) {
                Some(failed) => take.passed_on_github.over(&failed),
                None => take.passed_on_github.unasked(),
            }
            return if take.by_key() {
                Err(format!("wf is still closing its previous draft for {key}. Try again once GitHub answers.").into())
            } else {
                Ok(None)
            };
        }
        let shared = if take.by_key() {
            None
        } else {
            SharedLook::lock(&gh, &at)
        };
        if let Some(until) = shared
            .as_ref()
            .and_then(|shared| take.shared_hold(key, shared))
        {
            tracing::debug!(
                name: "issue.held_elsewhere_looked_at_recently",
                key,
                until = %until,
                holder = take.holder,
                "issue.held_elsewhere_looked_at_recently"
            );
            return Ok(None);
        }
        let looked = site.look(&at.repo, at.number)?;
        if looked.closed {
            drop(shared);
            tracing::info!(name: "issue.closed_before_take", key, holder = take.holder, "issue.closed_before_take");
            if existing.is_some() {
                return settle_at_take(
                    take,
                    candidate,
                    AtTake::SetAside,
                    EndedBy::IssueClosed.into(),
                    |_| {
                        format!(
                            "{key} was closed before the unit was taken again: reopen it on GitHub and unpark the unit to work it"
                        )
                    },
                );
            }
            return if take.by_key() {
                Err(format!(
                    "{key} is closed, so there is nothing to take: reopen it on GitHub first"
                )
                .into())
            } else {
                Ok(None)
            };
        }
        let takes_over = if take.by_key() {
            crate::claim_request::to_take_over(
                take.store,
                &site,
                key,
                &branch,
                existing_fence.as_ref(),
                &looked,
            )?
        } else {
            None
        };
        let own_closing = existing.as_ref().and_then(|_| {
            looked
                .closing
                .iter()
                .find(|closing| closing.is_from(&branch))
                .map(|closing| closing.number)
        });
        let elsewhere = looked.closing.into_iter().find(|closing| {
            !closing.is_from(&branch) || (existing.is_none() && takes_over.is_none())
        });
        if let Some(closing) = elsewhere {
            let mut why = held_elsewhere(key, &closing, take.now);
            if closing.is_from(&branch)
                && closing.stands != Some(crate::ClaimStands::WaitsForReview)
            {
                why.push_str(&format!(
                    ". If its holder has gone silent, `tracker ask-holder {}` asks them for it",
                    at.key().trim_start_matches(GITHUB_KEY_PREFIX)
                ));
            }
            let relook = take.passed_over_as_held_elsewhere(key, shared.as_ref());
            tracing::info!(
                name: "issue.held_elsewhere",
                key,
                pull_request = closing.number,
                url = closing.shown_url(),
                head = closing.shown_head(),
                permission_unknown = closing.permission_unknown.as_deref(),
                holder = take.holder,
                relook = ?relook,
                "issue.held_elsewhere"
            );
            return if take.by_key() {
                Err(why.into())
            } else {
                Ok(None)
            };
        }
        let ours = Ours {
            fence: existing_fence.as_ref(),
            closing: own_closing,
        };
        if takes_over.is_none()
            && let Some(why) = site.branch_held_elsewhere(Some(take.store), key, &branch, &ours)?
        {
            let relook = take.passed_over_as_held_elsewhere(key, shared.as_ref());
            tracing::info!(
                name: "issue.branch_held_elsewhere",
                key,
                branch,
                why,
                holder = take.holder,
                relook = ?relook,
                "issue.branch_held_elsewhere"
            );
            return if take.by_key() {
                Err(why.into())
            } else {
                Ok(None)
            };
        }
        drop(shared);
        let base = match (&existing, &existing_fence) {
            _ if let Some(tip) = &takes_over => tip.clone(),
            (Some(unit), None) => match site.remote_tip_fetched(&branch)? {
                Some(tip) => tip,
                None => match &unit.starts_from {
                    Some(from) if !site.has_commit(from)? => {
                        return self.escalate_missing_start(take, candidate, from);
                    }
                    Some(from) => from.clone(),
                    None => site.base()?,
                },
            },
            _ => site.base()?,
        };
        if let Some(brings) = take.brings
            && existing_fence.is_none()
        {
            let git = crate::git::Git::limited_to(take.git_limit);
            crate::brought::refuse_a_conflict(
                &git,
                take.checkout(),
                brings,
                &base,
                "what the unit's branch starts from",
            )
            .map_err(|refused| refused.to_string())?;
        }
        let taken_over_by = takes_over
            .as_ref()
            .and_then(|_| gh.signed_in_login(take.checkout()).ok())
            .and_then(|login| crate::claim_part::shown_login(&login));
        let fence = NewFence {
            repo: at.repo.clone(),
            issue: at.number,
            claim: site.claim_commit(key, take.holder, &base, taken_over_by.as_deref())?,
        };
        let (holder, ttl, now) = (take.holder, take.ttl, take.now);
        let claim = match take
            .tracker()
            .with_issue_people(recorded(looked.author))
            .claim_outside_fenced(holder, ttl, now, candidate, &fence)?
        {
            Ok(claim) => claim,
            Err(Wait::Empty) => return Ok(None),
            Err(wait) => return Ok(Some(Took::Nothing(wait))),
        };
        let (id, attempt) = (claim.unit.id, claim.attempt);
        let held = site.hold(take.store, &claim);
        if take.brings.is_some() && !matches!(held, Ok(Hold::Held)) {
            Tracker::new(take.store).forget_brought(id, attempt)?;
        }
        match held {
            Ok(Hold::Held) => {
                take.passed_on_github = PassedOnGithub::Nothing;
                let branch = crate::unit_branch(take.store, id)?;
                tracing::info!(
                    name: "issue.taken",
                    unit = id.0,
                    attempt,
                    key,
                    branch,
                    holder,
                    "issue.taken"
                );
                Ok(Some(Took::Claimed(Box::new(claim))))
            }
            Ok(Hold::Lost { by, why }) => {
                Tracker::new(take.store).lose_with_cause(id, attempt, &why, by.into(), now)?;
                tracing::info!(
                    name: "issue.fence_lost",
                    unit = id.0,
                    attempt,
                    key,
                    why,
                    "issue.fence_lost"
                );
                if take.by_key() {
                    Err(why.into())
                } else {
                    Ok(None)
                }
            }
            Ok(Hold::LetGo { why }) => {
                Tracker::new(take.store).set_aside_with_cause(
                    id,
                    attempt,
                    &why,
                    EndedBy::PullRequestClosed.into(),
                    now,
                )?;
                if take.by_key() {
                    Err(why.into())
                } else {
                    Ok(None)
                }
            }
            Err(error) => {
                let why = format!("taking {key} failed before any work: {error}");
                tracker::Runs::new(take.store).do_not_count_with_cause(
                    id,
                    attempt,
                    &why,
                    error.cause(),
                    now,
                )?;
                Tracker::new(take.store).let_go_with_cause(
                    id,
                    attempt,
                    &why,
                    error.cause(),
                    now,
                )?;
                Err(error.into())
            }
        }
    }

    fn escalate_missing_start(
        &self,
        take: &mut Take<'_>,
        candidate: &Outside,
        from: &str,
    ) -> Result<Option<Took>, TakeFailed> {
        let missing = |unit| Error::StartMissing {
            unit,
            commit: from.to_owned(),
        };
        let cause = missing(tracker::UnitId(0)).cause();
        settle_at_take(take, candidate, AtTake::Escalate, cause, |id| {
            missing(id).to_string()
        })
    }

    pub fn view_step(&self, number: u64) -> Run {
        self.step(
            "issue-view",
            vec![
                String::from("issue"),
                String::from("view"),
                number.to_string(),
                String::from("--repo"),
                self.repo.clone(),
                String::from("--json"),
                String::from(ISSUE_FIELDS),
            ],
        )
    }

    pub fn comment_step(&self, number: u64, body: &str) -> Run {
        self.step("issue-comment", self.comment_words(number, body))
    }

    pub fn close_step(&self, number: u64, comment: &str) -> Run {
        self.step("issue-close", self.close_words(number, comment))
    }

    fn comment_words(&self, number: u64, body: &str) -> Vec<String> {
        vec![
            String::from("issue"),
            String::from("comment"),
            number.to_string(),
            String::from("--repo"),
            self.repo.clone(),
            String::from("--body"),
            body.to_owned(),
        ]
    }

    fn close_words(&self, number: u64, comment: &str) -> Vec<String> {
        vec![
            String::from("issue"),
            String::from("close"),
            number.to_string(),
            String::from("--repo"),
            self.repo.clone(),
            String::from("--comment"),
            comment.to_owned(),
        ]
    }

    fn step(&self, name: &str, args: Vec<String>) -> Run {
        let mut command = vec![self.gh.program.to_string_lossy().into_owned()];
        command.extend(args);
        Run {
            name: name.to_owned(),
            command,
            time_limit: ISSUE_COMMAND_LIMIT,
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        }
    }
}

pub(crate) fn is_issue_step(run: &Run) -> bool {
    let [_, issue, verb, number, repo, _, flag, _] = run.command.as_slice() else {
        return false;
    };
    issue == "issue"
        && repo == "--repo"
        && number.parse::<u64>().is_ok()
        && matches!(
            (run.name.as_str(), verb.as_str(), flag.as_str()),
            ("issue-view", "view", "--json")
                | ("issue-comment", "comment", "--body")
                | ("issue-close", "close", "--comment")
        )
}

pub fn parse_issue(asked: &str, shown: &str) -> Result<Issue, Error> {
    serde_json::from_str(shown).map_err(|error| Error::GhAnswer {
        asked: asked.to_owned(),
        answer: shown.to_owned(),
        why: error.to_string(),
    })
}

pub fn issue_in_output(asked: &str, output: &str) -> Result<Issue, Error> {
    let line = output
        .lines()
        .rev()
        .find(|line| line.trim_start().starts_with('{'))
        .unwrap_or(output);
    parse_issue(asked, line)
}

#[cfg(test)]
mod tests {
    use super::{
        HELD_ELSEWHERE_RELOOK, KEEP_LISTING, Page, SignedDuration, Timestamp, write_github,
    };
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_listing_is_private_and_reused_only_during_the_minute_it_was_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("issues.json");
        let at = Timestamp::UNIX_EPOCH;
        let listing = Page {
            at,
            after: None,
            issues: Vec::new(),
            next_after: None,
        };
        write_github(&path, &listing).unwrap();
        assert_eq!(
            path.metadata().unwrap().permissions().mode() & 0o077,
            0,
            "keep issue bodies private"
        );
        let read = |seconds| {
            Page::read(
                &path,
                None,
                at + SignedDuration::from_secs(seconds),
                KEEP_LISTING,
            )
            .map(|listing| listing.issues)
        };
        assert!(
            read(-1).is_none(),
            "ignore a listing dated ahead of the clock"
        );
        assert_eq!(read(0), Some(Vec::new()));
        assert_eq!(read(59), Some(Vec::new()));
        assert!(read(60).is_none(), "list again after one minute");
        assert_eq!(
            Page::read(
                &path,
                None,
                at + SignedDuration::from_secs(299),
                HELD_ELSEWHERE_RELOOK
            ),
            Some(listing.clone()),
            "status may read an older listing than a lane takes from"
        );
        std::fs::write(&path, "{").unwrap();
        assert!(read(0).is_none(), "ask again if the file cannot be read");
    }
}

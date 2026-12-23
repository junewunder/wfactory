use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use machines::unit::State;
use rusqlite::Connection;
use serde::Deserialize;
use store::Store;
use tracker::{LabelFilter, Outside, Tracker, UnderKey, Unit, Wait};

use crate::issues::{KEEP_LISTING, issue_key, issue_of_key};
use crate::words::{NOT_THE_FACTORYS_WORDS, VIEWER_FIELD, WRITTEN_FIELDS, WordsFrom};
use crate::{FRESH_ISSUES_ENV, Issue, Issues, Listing, Take, TakeFailed, Took};

pub const TITLE_LEFT_OUT: &str =
    "title left out: another account wrote the issue or edited it last";
pub const TITLE_UNKNOWN: &str =
    "title left out: wf could not tell who wrote the issue, and its log says why";
const ASKED_AT_ONCE: usize = 100;

pub fn issue_order(priority: i64, number: u64) -> (Reverse<i64>, u64) {
    (Reverse(priority), number)
}

pub fn in_lane_order(units: Vec<Unit>, issue_kinds: &[String]) -> Vec<Unit> {
    let issue_of = |unit: &Unit| {
        issue_kinds
            .contains(&unit.kind)
            .then(|| unit.key.as_deref().and_then(issue_of_key))
            .flatten()
    };
    let mut issues: Vec<_> = units
        .iter()
        .filter_map(|unit| {
            let at = issue_of(unit)?;
            Some((
                (Reverse(unit.priority), at.repo, at.number, unit.id),
                unit.clone(),
            ))
        })
        .collect();
    issues.sort_by(|(one, _), (other, _)| one.cmp(other));
    let mut issues = issues.into_iter().map(|(_, unit)| unit);
    units
        .into_iter()
        .map(|unit| match issue_of(&unit) {
            Some(_) => issues.next().unwrap_or(unit),
            None => unit,
        })
        .collect()
}

fn queued_priorities(store: &mut Store, repo: &str) -> Result<BTreeMap<u64, i64>, tracker::Error> {
    Ok(Tracker::new(store)
        .list(Some(State::Queued))?
        .into_iter()
        .filter_map(|unit| {
            let at = issue_of_key(unit.key.as_deref()?)?;
            (at.repo == repo).then_some((at.number, unit.priority))
        })
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPullRequest {
    pub number: u64,
    pub branch: String,
    pub issue: u64,
    pub issue_title: Option<String>,
}

pub struct ListedIssues<'a> {
    pub repo: &'a str,
    pub open: &'a [Issue],
    pub pull_requests: &'a [OpenPullRequest],
    pub takeable: &'a BTreeSet<u64>,
    pub checkout: &'a Path,
    pub state_dir: &'a Path,
    pub store: &'a Connection,
}

pub type HoldsFn = fn(&ListedIssues<'_>) -> Result<BTreeMap<u64, String>, String>;

#[derive(Clone, Copy, Debug)]
pub struct IssueQueue {
    pub kind: &'static str,
    pub label: &'static str,
    pub repository: fn(&Path) -> Result<String, String>,
    pub prerequisites: Option<fn(&str) -> BTreeSet<u64>>,
    pub holds: Option<HoldsFn>,
}

#[derive(Default)]
pub struct IssueListing {
    pub open: Vec<Issue>,
    pub pull_requests: Vec<OpenPullRequest>,
    pub graph: BTreeMap<u64, BTreeSet<u64>>,
    pub holds: BTreeMap<u64, Vec<String>>,
    pub factory_holds: BTreeMap<u64, String>,
    pub complete: bool,
}

impl IssueListing {
    fn waits_on_nothing(&self, number: u64) -> bool {
        self.graph.get(&number).is_none_or(BTreeSet::is_empty)
            && !self.holds.contains_key(&number)
            && !self.factory_holds.contains_key(&number)
    }

    fn extend(&mut self, more: Self) {
        let Self {
            open,
            pull_requests,
            graph,
            holds,
            factory_holds,
            complete: _,
        } = more;
        self.open.extend(open);
        self.pull_requests.extend(pull_requests);
        self.graph.extend(graph);
        self.holds.extend(holds);
        self.factory_holds.extend(factory_holds);
    }
}

#[derive(Deserialize)]
struct Blocker {
    number: u64,
    state: String,
    #[serde(rename = "stateReason")]
    reason: Option<String>,
    repository: Repository,
}

#[derive(Deserialize)]
struct Repository {
    #[serde(rename = "nameWithOwner")]
    name: String,
}

#[derive(Deserialize)]
struct Links {
    #[serde(rename = "totalCount")]
    count: usize,
    nodes: Vec<Blocker>,
}

#[derive(Default, Deserialize)]
struct Closing {
    nodes: Vec<Option<ClosingPullRequest>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClosingPullRequest {
    number: u64,
    state: String,
    head_ref_name: String,
    is_cross_repository: bool,
    repository: Repository,
}

impl ClosingPullRequest {
    fn is_open_in(&self, repo: &str) -> bool {
        self.state == "OPEN"
            && !self.is_cross_repository
            && self.repository.name.eq_ignore_ascii_case(repo)
    }
}

#[derive(Deserialize)]
struct Record {
    #[serde(flatten)]
    issue: Issue,
    #[serde(default, rename = "closedByPullRequestsReferences")]
    closing: Closing,
    #[serde(rename = "blockedBy")]
    links: Links,
    #[serde(skip)]
    trusted: bool,
}

fn parse(raw: &str, numbers: &[u64], from: WordsFrom) -> Result<Vec<Record>, TakeFailed> {
    let mut data: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("GitHub dependencies: {e}"))?;
    if !data["errors"].is_null() {
        return Err(format!("GitHub dependencies: {}", data["errors"]).into());
    }
    let judge = from.judge(&data["data"]["viewer"])?;
    numbers
        .iter()
        .map(|&n| {
            let mut value = data["data"]["repository"][format!("i{n}")].take();
            if !value["labels"]["nodes"].is_array() {
                return Err(format!("cannot verify labels for #{n}").into());
            }
            value["labels"] = value["labels"]["nodes"].take();
            let trusted = judge.trusts(&value)?;
            let mut record: Record =
                serde_json::from_value(value).map_err(|e| format!("cannot read #{n}: {e}"))?;
            if record.issue.number != n || record.links.nodes.len() != record.links.count {
                return Err(format!("incomplete blocker list for #{n}").into());
            }
            record.trusted = trusted;
            Ok(record)
        })
        .collect()
}

fn records(issues: &Issues, batch: &[u64], fresh: bool) -> Result<Vec<Record>, TakeFailed> {
    let (owner, name) = issues
        .repo()
        .split_once('/')
        .ok_or_else(|| "expected owner/repo".to_owned())?;
    let fields: String = batch.iter().map(|n| format!(
        "i{n}:issue(number:{n}){{number title body state labels(first:100){{nodes{{name}}}} {WRITTEN_FIELDS} \
        blockedBy(first:100){{totalCount nodes{{number state stateReason repository{{nameWithOwner}}}}}} \
        closedByPullRequestsReferences(first:20){{nodes{{number state headRefName isCrossRepository repository{{nameWithOwner}}}}}}}} "
    )).collect();
    let query = format!(
        "query=query($owner:String!,$name:String!){{{VIEWER_FIELD} repository(owner:$owner,name:$name){{{fields}}}}}"
    );
    let owner = format!("owner={owner}");
    let name = format!("name={name}");
    let mut args = vec!["api", "graphql", "-f", &query, "-f", &owner, "-f", &name];
    if !fresh && std::env::var_os(FRESH_ISSUES_ENV).is_none() {
        args.extend(["--cache", "30s"]);
    }
    let raw = issues
        .gh
        .impatient()
        .run(&issues.dir, &args)
        .map_err(crate::Error::from)?;
    parse(&raw, batch, issues.gh.words_from)
}

fn trusted_among(issues: &Issues, listed: &[Issue]) -> Result<BTreeSet<u64>, TakeFailed> {
    let mut numbers: Vec<_> = listed.iter().map(|issue| issue.number).collect();
    numbers.sort_unstable();
    let mut trusted = BTreeSet::new();
    for batch in numbers.chunks(ASKED_AT_ONCE) {
        let read = records(issues, batch, false)?.into_iter();
        trusted.extend(
            read.filter(|record| record.trusted)
                .map(|record| record.issue.number),
        );
    }
    Ok(trusted)
}

impl IssueQueue {
    pub fn admits(&self, issue: &Issue) -> bool {
        issue.is_open() && issue.has_label(self.label)
    }

    pub fn search(&self) -> String {
        format!("label:{}", self.label)
    }

    pub fn listing(
        &self,
        issues: &Issues,
        store: &Store,
        now: Timestamp,
    ) -> Result<IssueListing, TakeFailed> {
        let mut pages = issues.oldest_first(&self.search(), KEEP_LISTING);
        let mut listing = IssueListing::default();
        while let Some(page) = pages.next()? {
            listing.extend(self.read(issues, &numbers_in_order(&page.issues), false)?);
        }
        listing.complete = pages.complete();
        let takeable = self.takeable(issues, store, &listing, &LabelFilter::default(), now)?;
        for (number, why) in self.held_by_factory(issues, store, &listing, &takeable)? {
            listing.factory_holds.entry(number).or_insert(why);
        }
        Ok(listing)
    }

    fn takeable(
        &self,
        issues: &Issues,
        store: &Store,
        listing: &IssueListing,
        labels: &LabelFilter,
        now: Timestamp,
    ) -> Result<BTreeSet<u64>, TakeFailed> {
        let conn = store.sql().map_err(tracker::Error::from)?;
        let mut takeable = BTreeSet::new();
        for issue in &listing.open {
            if !listing.waits_on_nothing(issue.number) {
                continue;
            }
            let key = issue_key(issues.repo(), issue.number);
            let takes = match tracker::under_key(conn, &key, now)? {
                UnderKey::NoUnit => labels.takes(&[self.label.to_owned()]),
                UnderKey::Claimable(unit) => labels.takes(&unit.labels),
                UnderKey::NotClaimable => false,
            };
            if takes {
                takeable.insert(issue.number);
            }
        }
        Ok(takeable)
    }

    pub fn listed_to_show(
        &self,
        issues: &Issues,
        kept: SignedDuration,
    ) -> Result<Listing, crate::Error> {
        let mut listing = issues.oldest_first(&self.search(), kept).into_listing()?;
        if issues.gh.words_from == WordsFrom::Everyone {
            return Ok(listing);
        }
        let (trusted, left_out) = match trusted_among(issues, &listing.issues) {
            Ok(trusted) => (trusted, TITLE_LEFT_OUT),
            Err(error) => {
                tracing::warn!(name: "issues.writers_unknown", repo = issues.repo(), why = %error, "issues.writers_unknown");
                (BTreeSet::new(), TITLE_UNKNOWN)
            }
        };
        for issue in &mut listing.issues {
            if !trusted.contains(&issue.number) {
                issue.title = left_out.to_owned();
                issue.body.clear();
            }
        }
        Ok(listing)
    }

    fn read_each_it_can(
        &self,
        issues: &Issues,
        numbers: &[u64],
        listing: &mut IssueListing,
    ) -> Result<(), TakeFailed> {
        match (self.read(issues, numbers, false), numbers) {
            (Ok(more), _) => listing.extend(more),
            (Err(TakeFailed::Tracker(why)), [number]) => tracing::warn!(
                name: "issue.prioritized_unread",
                issue = number,
                why,
                "issue.prioritized_unread"
            ),
            (Err(TakeFailed::Tracker(_)), _) => {
                for number in numbers {
                    self.read_each_it_can(issues, std::slice::from_ref(number), listing)?;
                }
            }
            (Err(error), _) => return Err(error),
        }
        Ok(())
    }

    fn held_by_factory(
        &self,
        issues: &Issues,
        store: &Store,
        listing: &IssueListing,
        takeable: &BTreeSet<u64>,
    ) -> Result<BTreeMap<u64, String>, TakeFailed> {
        let open = &listing.open;
        let Some(holds) = self.holds else {
            return Ok(BTreeMap::new());
        };
        let read_only = store.read_only().map_err(tracker::Error::from)?;
        let listed = ListedIssues {
            repo: issues.repo(),
            open,
            pull_requests: &listing.pull_requests,
            takeable,
            checkout: &issues.dir,
            state_dir: store.state_dir(),
            store: &read_only,
        };
        match holds(&listed) {
            Ok(mut held) => {
                held.retain(|number, _| open.iter().any(|issue| issue.number == *number));
                Ok(held)
            }
            Err(why) => {
                tracing::warn!(
                    name: "issue.holds_failed",
                    kind = self.kind,
                    label = self.label,
                    why,
                    "issue.holds_failed"
                );
                Ok(BTreeMap::new())
            }
        }
    }

    fn read(
        &self,
        issues: &Issues,
        numbers: &[u64],
        fresh: bool,
    ) -> Result<IssueListing, TakeFailed> {
        let mut listing = IssueListing::default();
        for batch in numbers.chunks(ASKED_AT_ONCE) {
            for record in records(issues, batch, fresh)? {
                let Record {
                    issue,
                    closing,
                    links,
                    trusted,
                } = record;
                let n = issue.number;
                if !self.admits(&issue) {
                    if fresh {
                        return Err(
                            format!("open #{n} and apply {} before taking it", self.label).into(),
                        );
                    }
                    continue;
                }
                if !trusted {
                    if fresh {
                        let key = issue_key(issues.repo(), n);
                        return Err(crate::Error::IssueByOthers { key }.into());
                    }
                    listing
                        .factory_holds
                        .insert(n, NOT_THE_FACTORYS_WORDS.to_owned());
                }
                listing.pull_requests.extend(
                    closing
                        .nodes
                        .into_iter()
                        .flatten()
                        .filter(|pull_request| pull_request.is_open_in(issues.repo()))
                        .map(|pull_request| OpenPullRequest {
                            number: pull_request.number,
                            branch: pull_request.head_ref_name,
                            issue: n,
                            issue_title: trusted.then(|| issue.title.clone()),
                        }),
                );
                let needs = listing.graph.entry(n).or_default();
                let mut extra = self
                    .prerequisites
                    .map(|f| f(&issue.body))
                    .unwrap_or_default();
                for blocker in links.nodes {
                    let repo = &blocker.repository.name;
                    let local = repo.eq_ignore_ascii_case(issues.repo());
                    if local {
                        extra.remove(&blocker.number);
                    }
                    if blocker.state == "CLOSED" && blocker.reason.as_deref() == Some("COMPLETED") {
                        continue;
                    }
                    if local && blocker.state == "OPEN" {
                        needs.insert(blocker.number);
                    } else {
                        let reason = if blocker.state == "OPEN" {
                            "open".into()
                        } else {
                            format!(
                                "closed as {}, verify completion or remove the dependency",
                                blocker
                                    .reason
                                    .as_deref()
                                    .unwrap_or("unknown")
                                    .to_lowercase()
                                    .replace('_', " ")
                            )
                        };
                        listing
                            .holds
                            .entry(n)
                            .or_default()
                            .push(format!("{repo}#{} ({reason})", blocker.number));
                    }
                }
                for p in extra {
                    let state = match prerequisite(issues, p) {
                        Ok(state) => state,
                        Err(TakeFailed::Tracker(why)) => {
                            tracing::warn!(name:"issue.unverified",issue=n,prerequisite=p,why,"issue.unverified");
                            listing
                                .holds
                                .entry(n)
                                .or_default()
                                .push(format!("#{p} (cannot verify prerequisite)"));
                            continue;
                        }
                        Err(error) => return Err(error),
                    };
                    if state["state"] == "OPEN" {
                        needs.insert(p);
                    } else if state["state"] != "CLOSED" || state["stateReason"] != "COMPLETED" {
                        listing
                            .holds
                            .entry(n)
                            .or_default()
                            .push(format!("#{p} (verify completion)"));
                    }
                }
                listing.open.push(issue);
            }
        }
        Ok(listing)
    }

    pub fn verify(&self, issues: &Issues, n: u64) -> Result<Issue, TakeFailed> {
        let mut listing = self.read(issues, &[n], true)?;
        let mut reasons = listing.holds.remove(&n).unwrap_or_default();
        reasons.extend(listing.graph[&n].iter().map(|p| format!("#{p} (open)")));
        if !reasons.is_empty() {
            return Err(format!("#{n} waits on {}", reasons.join(", ")).into());
        }
        listing
            .open
            .pop()
            .ok_or_else(|| format!("cannot verify #{n}").into())
    }

    pub(crate) fn take(&self, take: &mut Take<'_>) -> Result<Took, TakeFailed> {
        let repo = (self.repository)(take.checkout())?;
        let issues = Issues::new(take.gh, take.checkout(), &repo);
        if let Some(key) = take.only_key {
            let Some(at) = issue_of_key(key).filter(|at| at.repo == repo) else {
                return Ok(Took::Nothing(Wait::Empty));
            };
            let asked = [self.verify(&issues, at.number)?];
            let mut under_other_labels = 0;
            let took = self.take_among(take, &issues, &asked, &mut under_other_labels)?;
            return Ok(or_only_other_labels(took, under_other_labels));
        }
        let priorities = queued_priorities(take.store, &repo)?;
        let mut pages = issues.oldest_first(&self.search(), KEEP_LISTING);
        let mut listing = IssueListing::default();
        let mut untried = BTreeSet::new();
        let mut tried = BTreeSet::new();
        let mut under_other_labels = 0;
        while let Some(page) = pages.next()? {
            let mut numbers = numbers_in_order(&page.issues);
            numbers.retain(|number| !listing.graph.contains_key(number));
            let mut more = self.read(&issues, &numbers, false)?;
            if pages.on_the_first() && !pages.complete() {
                let past_the_page: Vec<u64> = priorities
                    .iter()
                    .filter(|(number, priority)| **priority > 0 && !numbers.contains(number))
                    .map(|(number, _)| *number)
                    .collect();
                self.read_each_it_can(&issues, &past_the_page, &mut more)?;
            }
            untried.extend(self.takeable(&issues, take.store, &more, take.labels, take.now)?);
            listing.extend(more);
            listing.open.sort_by_key(|issue| {
                let priority = priorities.get(&issue.number).copied().unwrap_or_default();
                issue_order(priority, issue.number)
            });
            loop {
                let held = self.held_by_factory(&issues, take.store, &listing, &untried)?;
                let candidates: Vec<Issue> = listing
                    .open
                    .iter()
                    .filter(|issue| {
                        listing.waits_on_nothing(issue.number)
                            && !held.contains_key(&issue.number)
                            && !tried.contains(&issue.number)
                    })
                    .cloned()
                    .collect();
                let took = self.take_among(take, &issues, &candidates, &mut under_other_labels)?;
                if took != Took::Nothing(Wait::Empty) {
                    return Ok(took);
                }
                tried.extend(candidates.iter().map(|issue| issue.number));
                let before = untried.len();
                untried.retain(|number| !tried.contains(number));
                if untried.is_empty() || untried.len() == before {
                    break;
                }
            }
        }
        take.listed.other += u32::try_from(untried.len()).unwrap_or(u32::MAX);
        Ok(or_only_other_labels(
            Took::Nothing(Wait::Empty),
            under_other_labels,
        ))
    }

    fn take_among(
        &self,
        take: &mut Take<'_>,
        issues: &Issues,
        candidates: &[Issue],
        under_other_labels: &mut u32,
    ) -> Result<Took, TakeFailed> {
        let (offered, refused) = self.offered(take, issues, candidates)?;
        *under_other_labels += refused;
        issues.take_first_checked(take, offered, Some(self))
    }

    fn offered(
        &self,
        take: &mut Take<'_>,
        issues: &Issues,
        candidates: &[Issue],
    ) -> Result<(Vec<Outside>, u32), TakeFailed> {
        let mut offered = Vec::new();
        let mut under_other_labels = 0;
        for issue in candidates {
            let mut outside = issues.outside(issue, self.kind);
            let unit = match crate::unit_with_key(take.store, &outside.key)? {
                Some(id) => Some(Tracker::new(take.store).show(id)?.0),
                None => None,
            };
            let claimable = unit.as_ref().is_none_or(|unit| unit.state == State::Queued);
            outside.labels = unit.map_or_else(|| vec![self.label.to_owned()], |unit| unit.labels);
            if take.labels.takes(&outside.labels) {
                offered.push(outside);
            } else if claimable {
                under_other_labels += 1;
            }
        }
        Ok((offered, under_other_labels))
    }
}

fn numbers_in_order(issues: &[Issue]) -> Vec<u64> {
    let mut numbers: Vec<u64> = issues.iter().map(|issue| issue.number).collect();
    numbers.sort_unstable();
    numbers
}

fn or_only_other_labels(took: Took, queued: u32) -> Took {
    if queued > 0 && took == Took::Nothing(Wait::Empty) {
        Took::Nothing(Wait::OnlyOtherLabels { queued })
    } else {
        took
    }
}

fn prerequisite(issues: &Issues, n: u64) -> Result<serde_json::Value, TakeFailed> {
    let answer = issues
        .gh
        .impatient()
        .run(
            &issues.dir,
            &[
                "issue",
                "view",
                &n.to_string(),
                "--repo",
                issues.repo(),
                "--json",
                "state,stateReason",
            ],
        )
        .map_err(crate::Error::from)?;
    serde_json::from_str(&answer).map_err(|e| format!("cannot verify #{n}: {e}").into())
}

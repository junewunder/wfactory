use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use machines::unit::State;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use store::Store;
use tracker::{
    ClosedIssue, IssuePeople, LabelFilter, Outside, QueuePlace, Tracker, UnderKey, Unit, Wait,
};

use crate::issue_titles::Titles;
use crate::issues::{KEEP_LISTING, OfferedBy, issue_key, issue_of_key};
use crate::labels_from::{Approval, Approvers, Edits, Labelings, LabelsFrom, missing_label};
use crate::words::{Account, NOT_THE_FACTORYS_WORDS, VIEWER_FIELD, WordsFrom};
use crate::{FRESH_ISSUES_ENV, Issue, Issues, Listing, Take, TakeFailed, Took};

pub const TITLE_LEFT_OUT: &str =
    "title left out: another account wrote the issue or edited it last";
pub const TITLE_UNKNOWN: &str =
    "title left out: wf could not tell who wrote the issue, and its log says why";
pub(crate) const ASKED_AT_ONCE: usize = 100;

pub fn issue_order(place: QueuePlace, number: u64) -> (Reverse<QueuePlace>, u64) {
    (Reverse(place), number)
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
                (Reverse(unit.queue_place()), at.repo, at.number, unit.id),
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

pub fn is_read_past_the_listing(place: QueuePlace) -> bool {
    place > QueuePlace::default()
}

pub fn places_in_line(
    store: &mut Store,
    repo: &str,
) -> Result<BTreeMap<u64, QueuePlace>, tracker::Error> {
    let tracker = Tracker::new(store);
    let kept = tracker.kept_priorities()?.into_iter();
    let queued = tracker.list(Some(State::Queued))?.into_iter();
    Ok(kept
        .map(|kept| (Some(kept.key), QueuePlace::at_priority(kept.priority)))
        .chain(queued.map(|unit| {
            let place = unit.queue_place();
            (unit.key, place)
        }))
        .filter_map(|(key, place)| {
            let at = issue_of_key(key.as_deref()?)?;
            (at.repo == repo).then_some((at.number, place))
        })
        .collect())
}

fn parked_in(store: &Store, repo: &str, now: Timestamp) -> Result<BTreeSet<u64>, tracker::Error> {
    Ok(tracker::parked_issues(store.sql()?, now)?
        .iter()
        .filter_map(|parked| issue_of_key(&parked.key))
        .filter(|at| at.repo == repo)
        .map(|at| at.number)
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueHold {
    pub cause: String,
    pub why: String,
    pub waits_on: Vec<String>,
}

impl From<String> for IssueHold {
    fn from(why: String) -> IssueHold {
        IssueHold {
            cause: why.clone(),
            waits_on: vec![why.clone()],
            why,
        }
    }
}

pub type HoldsFn = fn(&ListedIssues<'_>) -> Result<BTreeMap<u64, IssueHold>, String>;

#[derive(Clone, Copy, Debug)]
pub struct IssueQueue {
    pub kind: &'static str,
    pub label: &'static str,
    pub repository: fn(&Path) -> Result<String, String>,
    pub prerequisites: Option<fn(&str) -> BTreeSet<u64>>,
    pub holds: Option<HoldsFn>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadFor<'a> {
    Listing,
    Verify,
    Take,
    OptionalApproval(&'a str),
}

impl ReadFor<'_> {
    fn is_fresh(self) -> bool {
        !matches!(self, ReadFor::Listing)
    }
}

#[derive(Default)]
pub struct IssueListing {
    pub open: Vec<Issue>,
    pub pull_requests: Vec<OpenPullRequest>,
    pub graph: BTreeMap<u64, BTreeSet<u64>>,
    pub holds: BTreeMap<u64, Vec<String>>,
    pub assigned_elsewhere: BTreeMap<u64, String>,
    pub factory_holds: BTreeMap<u64, IssueHold>,
    pub holds_failed: bool,
    pub complete: bool,
    pub closed_before: Vec<ClosedIssue>,
}

impl IssueListing {
    fn waits_on_nothing(&self, number: u64) -> bool {
        self.graph.get(&number).is_none_or(BTreeSet::is_empty)
            && !self.holds.contains_key(&number)
            && !self.assigned_elsewhere.contains_key(&number)
            && !self.factory_holds.contains_key(&number)
    }

    fn extend(&mut self, more: Self) {
        let Self {
            open,
            pull_requests,
            graph,
            holds,
            assigned_elsewhere,
            factory_holds,
            holds_failed: _,
            complete: _,
            closed_before,
        } = more;
        self.closed_before.extend(closed_before);
        self.open.extend(open);
        self.pull_requests.extend(pull_requests);
        self.graph.extend(graph);
        self.holds.extend(holds);
        self.assigned_elsewhere.extend(assigned_elsewhere);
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

#[derive(Default, Deserialize)]
struct Closings {
    nodes: Vec<Option<ClosedEvent>>,
}

#[derive(Deserialize)]
struct ClosedEvent {
    #[serde(rename = "createdAt")]
    at: Timestamp,
}

#[derive(Deserialize)]
pub(crate) struct Record {
    #[serde(flatten)]
    pub(crate) issue: Issue,
    author: Option<Account>,
    #[serde(default, rename = "closedByPullRequestsReferences")]
    closing: Closing,
    #[serde(default, rename = "timelineItems")]
    closings: Closings,
    #[serde(default)]
    labelings: Option<Labelings>,
    #[serde(flatten)]
    edits: Edits,
    #[serde(rename = "blockedBy")]
    links: Option<Links>,
    #[serde(skip)]
    pub(crate) trusted: bool,
    #[serde(skip)]
    assigned_elsewhere: Option<String>,
    #[serde(skip)]
    operator: Option<String>,
}

impl Record {
    pub(crate) fn check_assignment(&self) -> Result<(), TakeFailed> {
        if let Some(why) = &self.assigned_elsewhere {
            return Err(format!("#{} is {why}. To take it, assign yourself or remove the other assignees on GitHub.", self.issue.number).into());
        }
        Ok(())
    }

    pub(crate) fn approval(
        &mut self,
        approvers: &mut Approvers<'_>,
    ) -> Result<Approval, TakeFailed> {
        let edits = (!self.trusted).then_some(&self.edits);
        let approved = approvers.approval(self.issue.number, self.labelings.take(), edits)?;
        self.trusted |= approvers.checks_who_applied() && matches!(approved, Approval::By(_));
        Ok(approved)
    }
}

fn parse(
    raw: &str,
    numbers: &[u64],
    issues: &Issues,
    approval: ApprovalFields,
) -> Result<Vec<Record>, TakeFailed> {
    let mut data: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("GitHub dependencies: {e}"))?;
    if !data["errors"].is_null() {
        return Err(format!("GitHub dependencies: {}", data["errors"]).into());
    }
    let operator = approval
        .mine()
        .then(|| Account::signed_in(&data["data"]["viewer"]))
        .transpose()?;
    let mut judge = issues
        .gh
        .judge(&issues.dir, Some(issues.repo()), &data["data"]["viewer"])?;
    if approval == ApprovalFields::Status {
        judge.use_recent_roles();
    }
    numbers
        .iter()
        .map(|&n| {
            let mut value = data["data"]["repository"][format!("i{n}")].take();
            if !value["labels"]["nodes"].is_array() {
                return Err(format!("cannot verify labels for #{n}").into());
            }
            value["labels"] = value["labels"]["nodes"].take();
            if value["assignees"]["nodes"].is_array() {
                value["assignees"] = value["assignees"]["nodes"].take();
            } else if issues.gh.respect_assignees {
                return Err(format!("cannot verify assignees for #{n}").into());
            }
            let trusted = judge.trusts(&value)?;
            let mut record: Record =
                serde_json::from_value(value).map_err(|e| format!("cannot read #{n}: {e}"))?;
            if record.issue.number != n {
                return Err(format!("GitHub gave the wrong issue for #{n}").into());
            }
            record.trusted = trusted;
            if issues.gh.respect_assignees && record.issue.is_open() {
                record.assigned_elsewhere = record
                    .issue
                    .assigned_elsewhere(data["data"]["viewer"]["login"].as_str());
            }
            record.operator = operator.clone();
            Ok(record)
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApprovalFields {
    None,
    Approver,
    ApproverAndAssignees,
    Status,
}

impl ApprovalFields {
    fn mine(self) -> bool {
        matches!(self, Self::ApproverAndAssignees | Self::Status)
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct ForOperator {
    issue: Issue,
    operator: String,
    approved_by: Option<String>,
}

fn approved_by_others(issue: &Issue, operator: &str, approved_by: Option<&str>) -> bool {
    approved_by.is_some_and(|login| !login.eq_ignore_ascii_case(operator))
        && !issue
            .assignees
            .iter()
            .any(|who| who.login.eq_ignore_ascii_case(operator))
}

pub(crate) fn records(
    issues: &Issues,
    batch: &[u64],
    fresh: bool,
    approval: ApprovalFields,
) -> Result<Vec<Record>, TakeFailed> {
    let asked_at = issues.gh.clock.now();
    let (owner, name) = issues
        .repo()
        .split_once('/')
        .ok_or_else(|| "expected owner/repo".to_owned())?;
    let assignees = if approval.mine() || issues.gh.respect_assignees {
        "assignees(first:100){nodes{login}} "
    } else {
        ""
    };
    let labelings = if approval == ApprovalFields::None {
        String::new()
    } else {
        issues.gh.labelings_query()
    };
    let written = issues.gh.words_from.written_fields();
    let work = if approval == ApprovalFields::Status {
        ""
    } else {
        "body blockedBy(first:100){totalCount nodes{number state stateReason repository{nameWithOwner}}} \
        timelineItems(itemTypes:[CLOSED_EVENT],last:1){nodes{... on ClosedEvent{createdAt}}} \
        closedByPullRequestsReferences(first:20){nodes{number state headRefName isCrossRepository repository{nameWithOwner}}}"
    };
    let fields: String = batch.iter().map(|n| format!(
        "i{n}:issue(number:{n}){{number title state {assignees}labels(first:100){{nodes{{name}}}} {written} {labelings}{work}}} "
    )).collect();
    let query = format!(
        "query=query IssueRecords($owner:String!,$name:String!){{{VIEWER_FIELD} repository(owner:$owner,name:$name){{{fields}}}}}"
    );
    let owner = format!("owner={owner}");
    let name = format!("name={name}");
    let mut args = vec!["api", "graphql", "-f", &query, "-f", &owner, "-f", &name];
    if !fresh
        && issues.gh.words_from != WordsFrom::WhoCanPush
        && std::env::var_os(FRESH_ISSUES_ENV).is_none()
    {
        args.extend(["--cache", "30s"]);
    }
    let raw = issues
        .gh
        .impatient()
        .asking_about("issue", batch.iter().copied())
        .run(&issues.dir, &args)
        .map_err(crate::Error::from)?;
    let read = parse(&raw, batch, issues, approval)?;
    Titles::of(issues).share(asked_at, &read);
    Ok(read)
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
            listing.extend(self.read_listing(
                issues,
                &numbers_in_order(&page.issues),
                store,
                None,
            )?);
        }
        listing.complete = pages.complete();
        let takeable = self.takeable(issues, store, &listing, &LabelFilter::default(), now)?;
        match self.held_by_factory(issues, store, &listing, &takeable)? {
            Some(held) => {
                for (number, hold) in held {
                    listing.factory_holds.entry(number).or_insert(hold);
                }
            }
            None => listing.holds_failed = true,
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
        for issue in &mut listing.issues {
            issue.body.clear();
        }
        if issues.gh.words_from == WordsFrom::Everyone {
            return Ok(listing);
        }
        let numbers = numbers_in_order(&listing.issues);
        let mut titles = Titles::of(issues).among(&numbers, kept, self.label);
        for issue in &mut listing.issues {
            issue.title = match titles.remove(&issue.number) {
                Some(Some(title)) => title,
                Some(None) => TITLE_LEFT_OUT.to_owned(),
                None => TITLE_UNKNOWN.to_owned(),
            };
        }
        Ok(listing)
    }

    pub fn listed_for_operator(
        &self,
        issues: &Issues,
        kept: SignedDuration,
    ) -> Result<(Listing, BTreeSet<u64>), TakeFailed> {
        let mut listing = issues.oldest_first(&self.search(), kept).into_listing()?;
        let numbers = numbers_in_order(&listing.issues);
        let read =
            Titles::for_label(issues, self.label)
                .with_approvals(&numbers, kept, |batch| self.status_batch(issues, batch))?;
        listing.complete &= read.len() == numbers.len();
        listing.issues.clear();
        let mut others = BTreeSet::new();
        for ForOperator {
            issue,
            operator,
            approved_by,
        } in read.into_values()
        {
            if self.admits(&issue) {
                if approved_by_others(&issue, &operator, approved_by.as_deref()) {
                    others.insert(issue.number);
                }
                listing.issues.push(issue);
            }
        }
        Ok((listing, others))
    }

    fn status_batch(
        &self,
        issues: &Issues,
        batch: &[u64],
    ) -> Result<BTreeMap<u64, ForOperator>, TakeFailed> {
        let mut approvers = Approvers::of(issues, self.label, false);
        let mut read = BTreeMap::new();
        for mut record in records(issues, batch, false, ApprovalFields::Status)? {
            let approved_by = if self.admits(&record.issue) {
                match record.approval(&mut approvers)? {
                    Approval::By(login) => Some(login),
                    Approval::Held(_) => None,
                }
            } else {
                None
            };
            let operator = record
                .operator
                .ok_or_else(|| String::from("GitHub did not name the signed-in account"))?;
            let mut issue = record.issue;
            issue.body.clear();
            if !record.trusted {
                issue.title = TITLE_LEFT_OUT.to_owned();
            }
            read.insert(
                issue.number,
                ForOperator {
                    issue,
                    operator,
                    approved_by,
                },
            );
        }
        Ok(read)
    }

    fn read_each_it_can(
        &self,
        issues: &Issues,
        numbers: &[u64],
        store: &Store,
        listing: &mut IssueListing,
        mut others: Option<&mut BTreeSet<u64>>,
    ) -> Result<(), TakeFailed> {
        match (
            self.read_listing(issues, numbers, store, others.as_deref_mut()),
            numbers,
        ) {
            (Ok(more), _) => listing.extend(more),
            (Err(TakeFailed::Tracker(why) | TakeFailed::GithubCall(why)), [number]) => {
                tracing::warn!(
                    name: "issue.prioritized_unread",
                    issue = number,
                    why,
                    "issue.prioritized_unread"
                )
            }
            (Err(TakeFailed::Tracker(_) | TakeFailed::GithubCall(_)), _) => {
                for number in numbers {
                    self.read_each_it_can(
                        issues,
                        std::slice::from_ref(number),
                        store,
                        listing,
                        others.as_deref_mut(),
                    )?;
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
    ) -> Result<Option<BTreeMap<u64, IssueHold>>, TakeFailed> {
        let open = &listing.open;
        let Some(holds) = self.holds else {
            return Ok(Some(BTreeMap::new()));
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
                Ok(Some(held))
            }
            Err(why) => {
                tracing::warn!(
                    name: "issue.holds_failed",
                    kind = self.kind,
                    label = self.label,
                    why,
                    "issue.holds_failed"
                );
                Ok(None)
            }
        }
    }

    fn read_listing(
        &self,
        issues: &Issues,
        numbers: &[u64],
        store: &Store,
        others: Option<&mut BTreeSet<u64>>,
    ) -> Result<IssueListing, TakeFailed> {
        Ok(self
            .read_with_people(issues, numbers, ReadFor::Listing, Some(store), others)?
            .0)
    }

    fn read_with_people(
        &self,
        issues: &Issues,
        numbers: &[u64],
        read_for: ReadFor<'_>,
        store: Option<&Store>,
        mut others: Option<&mut BTreeSet<u64>>,
    ) -> Result<(IssueListing, Option<IssuePeople>), TakeFailed> {
        let fresh = read_for.is_fresh();
        let mut listing = IssueListing::default();
        let mut people = None;
        let checks_approvers = issues.gh.labels_from != LabelsFrom::Anyone;
        let approval = match read_for {
            _ if others.is_some() => ApprovalFields::ApproverAndAssignees,
            ReadFor::Listing | ReadFor::Verify if !checks_approvers => ApprovalFields::None,
            _ => ApprovalFields::Approver,
        };
        let mut approvers =
            (approval != ApprovalFields::None).then(|| Approvers::of(issues, self.label, fresh));
        for batch in numbers.chunks(ASKED_AT_ONCE) {
            for mut record in records(issues, batch, fresh, approval)? {
                if record.assigned_elsewhere.is_some()
                    && let Some(store) = store
                    && let Some(unit) =
                        crate::unit_with_key(store, &issue_key(issues.repo(), record.issue.number))?
                    && tracker::has_issue_claim(store.sql().map_err(tracker::Error::from)?, unit)?
                {
                    record.assigned_elsewhere = None;
                }
                if fresh {
                    record.check_assignment()?;
                }
                let issue = &record.issue;
                let n = issue.number;
                let links = record
                    .links
                    .take()
                    .filter(|links| links.nodes.len() == links.count)
                    .ok_or_else(|| format!("incomplete blocker list for #{n}"))?;
                listing
                    .closed_before
                    .extend(
                        record
                            .closings
                            .nodes
                            .iter()
                            .flatten()
                            .map(|closed| ClosedIssue {
                                key: issue_key(issues.repo(), n),
                                at: closed.at,
                            }),
                    );
                let checks_label = checks_approvers && issue.has_label(self.label);
                if fresh && issue.is_open() && !record.trusted && !checks_label {
                    let why = if checks_approvers {
                        missing_label(self.label)
                    } else {
                        NOT_THE_FACTORYS_WORDS.to_owned()
                    };
                    return Err(crate::Error::IssueByOthers {
                        key: issue_key(issues.repo(), n),
                        why,
                    }
                    .into());
                }
                match read_for {
                    ReadFor::OptionalApproval(_) if !issue.is_open() => {
                        return Err(format!(
                            "#{n} is closed, so there is nothing to take: reopen it on GitHub first"
                        )
                        .into());
                    }
                    ReadFor::Verify | ReadFor::Take if !self.admits(issue) => {
                        return Err(
                            format!("open #{n} and apply {} before taking it", self.label).into(),
                        );
                    }
                    ReadFor::Listing if !self.admits(issue) => continue,
                    _ => {}
                }
                if let Some(why) = record.assigned_elsewhere.take() {
                    listing.assigned_elsewhere.insert(n, why);
                }
                if !record.trusted && !checks_label {
                    listing
                        .factory_holds
                        .insert(n, NOT_THE_FACTORYS_WORDS.to_owned().into());
                }
                let approved_by = match (&mut approvers, read_for) {
                    (Some(approvers), ReadFor::OptionalApproval(operator)) if record.trusted => {
                        if issue.has_label(self.label) {
                            approvers.applied_by(n, record.labelings.take())?
                        } else {
                            Some(operator.to_owned())
                        }
                    }
                    (Some(approvers), _) => match record.approval(approvers)? {
                        Approval::By(login) => Some(login),
                        Approval::Held(why) => {
                            listing.holds.entry(n).or_default().push(why);
                            None
                        }
                    },
                    (None, _) => None,
                };
                let Record {
                    mut issue,
                    author,
                    closing,
                    trusted,
                    operator,
                    ..
                } = record;
                if !trusted && checks_label {
                    issue.title = TITLE_LEFT_OUT.to_owned();
                    issue.body.clear();
                }
                if let (Some(others), Some(operator)) = (&mut others, operator)
                    && approved_by_others(&issue, &operator, approved_by.as_deref())
                {
                    others.insert(n);
                }
                if matches!(read_for, ReadFor::Take | ReadFor::OptionalApproval(_)) {
                    people = Some(crate::issues::issue_people(
                        author.map(Account::login_to_ask_about),
                        approved_by,
                    ));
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
                        Err(TakeFailed::Tracker(why) | TakeFailed::GithubCall(why)) => {
                            crate::unread::some_left_unread();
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
        Ok((listing, people))
    }

    pub fn verify(&self, issues: &Issues, n: u64) -> Result<Issue, TakeFailed> {
        let (listing, _) = self.read_with_people(issues, &[n], ReadFor::Verify, None, None)?;
        waits_on_nothing_else(listing, n)
    }

    pub(crate) fn verify_to_take(
        &self,
        take: &mut Take<'_>,
        issues: &Issues,
        n: u64,
        operator: Option<&str>,
    ) -> Result<(Issue, IssuePeople), TakeFailed> {
        let read_for = operator.map_or(ReadFor::Take, ReadFor::OptionalApproval);
        let (listing, people) = self.read_with_people(
            issues,
            &[n],
            read_for,
            Some(take.store),
            take.approved_by_others.as_mut(),
        )?;
        Tracker::new(take.store).end_kept_priorities(&listing.closed_before, take.now)?;
        let issue = waits_on_nothing_else(listing, n)?;
        Ok((
            issue,
            people.ok_or_else(|| format!("cannot verify who asked for #{n}"))?,
        ))
    }

    pub(crate) fn take(&self, take: &mut Take<'_>) -> Result<Took, TakeFailed> {
        let repo = (self.repository)(take.checkout())?;
        let issues = Issues::new(take.gh, take.checkout(), &repo);
        if let Some(key) = take.only_key {
            let Some(at) = issue_of_key(key).filter(|at| at.repo == repo) else {
                return Ok(Took::Nothing(Wait::Empty));
            };
            let role = issues.operator(take)?;
            let as_reader = !role.may_merge();
            let operator = (as_reader || take.is_of_a_wish()?).then_some(role.login.as_str());
            let (issue, people) = self.verify_to_take(take, &issues, at.number, operator)?;
            if as_reader {
                let candidate = issues.outside(&issue, self.kind);
                return issues.take_first_checked(take, [candidate], OfferedBy::Reader(&people));
            }
            let (offered, under_other_labels) = self.offered(take, &issues, &[issue])?;
            let took = issues.take_first_checked(take, offered, OfferedBy::ByKey(&people))?;
            return Ok(or_only_other_labels(took, under_other_labels));
        }
        if let Some(took) = crate::contribution::take_queued(take, &repo, self.kind)? {
            return Ok(took);
        }
        Tracker::new(take.store).end_parks_whose_time_is_up(take.now)?;
        let mut places = places_in_line(take.store, &repo)?;
        let mut pages = issues.oldest_first(&self.search(), KEEP_LISTING);
        let mut listing = IssueListing::default();
        let mut untried = BTreeSet::new();
        let mut tried = BTreeSet::new();
        let mut under_other_labels = 0;
        while let Some(page) = pages.next()? {
            let mut numbers = numbers_in_order(&page.issues);
            numbers.retain(|number| !listing.graph.contains_key(number));
            let mut more = self.read_listing(
                &issues,
                &numbers,
                take.store,
                take.approved_by_others.as_mut(),
            )?;
            if pages.on_the_first() && !pages.complete() {
                let past_the_page: Vec<u64> = places
                    .iter()
                    .filter(|(number, place)| {
                        is_read_past_the_listing(**place) && !numbers.contains(number)
                    })
                    .map(|(number, _)| *number)
                    .collect();
                self.read_each_it_can(
                    &issues,
                    &past_the_page,
                    take.store,
                    &mut more,
                    take.approved_by_others.as_mut(),
                )?;
            }
            let (closed_before, now) = (&more.closed_before, take.now);
            let mut tracker = Tracker::new(take.store);
            if !tracker.end_kept_priorities(closed_before, now)?.is_empty() {
                places = places_in_line(take.store, &repo)?;
            }
            untried.extend(self.takeable(&issues, take.store, &more, take.labels, take.now)?);
            if let Some(others) = &take.approved_by_others {
                untried.retain(|number| !others.contains(number));
                tried.extend(others);
            }
            listing.extend(more);
            listing.open.sort_by_key(|issue| {
                let place = places.get(&issue.number).copied().unwrap_or_default();
                issue_order(place, issue.number)
            });
            loop {
                let held = self
                    .held_by_factory(&issues, take.store, &listing, &untried)?
                    .unwrap_or_default();
                let parked = parked_in(take.store, &repo, take.now)?;
                let candidates: Vec<Issue> = listing
                    .open
                    .iter()
                    .filter(|issue| {
                        listing.waits_on_nothing(issue.number)
                            && !held.contains_key(&issue.number)
                            && !parked.contains(&issue.number)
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
        issues.take_first_checked(take, offered, OfferedBy::Queue(self))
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

fn waits_on_nothing_else(mut listing: IssueListing, n: u64) -> Result<Issue, TakeFailed> {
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

pub(crate) fn prerequisite(issues: &Issues, n: u64) -> Result<serde_json::Value, TakeFailed> {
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

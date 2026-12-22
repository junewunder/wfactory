use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use machines::unit::State;
use rusqlite::Connection;
use serde::Deserialize;
use store::Store;
use tracker::{Outside, Tracker, Unit, Wait};

use crate::issues::issue_of_key;
use crate::{FRESH_ISSUES_ENV, ISSUE_LIST_LIMIT, Issue, Issues, Take, TakeFailed, Took};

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

pub struct ListedIssues<'a> {
    pub open: &'a [Issue],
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

pub struct IssueListing {
    pub open: Vec<Issue>,
    pub graph: BTreeMap<u64, BTreeSet<u64>>,
    pub holds: BTreeMap<u64, Vec<String>>,
    pub factory_holds: BTreeMap<u64, String>,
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

#[derive(Deserialize)]
struct Record {
    #[serde(flatten)]
    issue: Issue,
    #[serde(rename = "blockedBy")]
    links: Links,
}

fn parse(raw: &str, numbers: &[u64]) -> Result<Vec<Record>, TakeFailed> {
    let mut data: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("GitHub dependencies: {e}"))?;
    if !data["errors"].is_null() {
        return Err(format!("GitHub dependencies: {}", data["errors"]).into());
    }
    numbers
        .iter()
        .map(|&n| {
            let mut value = data["data"]["repository"][format!("i{n}")].take();
            if !value["labels"]["nodes"].is_array() {
                return Err(format!("cannot verify labels for #{n}").into());
            }
            value["labels"] = value["labels"]["nodes"].take();
            let record: Record =
                serde_json::from_value(value).map_err(|e| format!("cannot read #{n}: {e}"))?;
            if record.issue.number != n || record.links.nodes.len() != record.links.count {
                return Err(format!("incomplete blocker list for #{n}").into());
            }
            Ok(record)
        })
        .collect()
}

impl IssueQueue {
    pub fn admits(&self, issue: &Issue) -> bool {
        issue.is_open() && issue.has_label(self.label)
    }

    pub fn search(&self) -> String {
        format!("label:{} sort:created-asc", self.label)
    }

    pub fn listing(&self, issues: &Issues, store: &Store) -> Result<IssueListing, TakeFailed> {
        let mut listing = self.read(issues, &self.numbers(issues)?, false)?;
        listing.factory_holds = self.held_by_factory(issues, store, &listing.open)?;
        Ok(listing)
    }

    fn numbers(&self, issues: &Issues) -> Result<Vec<u64>, TakeFailed> {
        let mut numbers: Vec<_> = issues
            .list(&self.search())?
            .iter()
            .map(|i| i.number)
            .collect();
        numbers.sort_unstable();
        Ok(numbers)
    }

    fn listing_by_priority(
        &self,
        issues: &Issues,
        store: &Store,
        priorities: &BTreeMap<u64, i64>,
    ) -> Result<IssueListing, TakeFailed> {
        let numbers = self.numbers(issues)?;
        let mut listing = self.read(issues, &numbers, false)?;
        if numbers.len() >= ISSUE_LIST_LIMIT as usize {
            let past_the_limit: Vec<u64> = priorities
                .iter()
                .filter(|(number, priority)| **priority > 0 && !numbers.contains(number))
                .map(|(number, _)| *number)
                .collect();
            self.read_each_it_can(issues, &past_the_limit, &mut listing)?;
        }
        listing.factory_holds = self.held_by_factory(issues, store, &listing.open)?;
        listing.open.sort_by_key(|issue| {
            let priority = priorities.get(&issue.number).copied().unwrap_or_default();
            issue_order(priority, issue.number)
        });
        Ok(listing)
    }

    fn read_each_it_can(
        &self,
        issues: &Issues,
        numbers: &[u64],
        listing: &mut IssueListing,
    ) -> Result<(), TakeFailed> {
        match (self.read(issues, numbers, false), numbers) {
            (Ok(more), _) => {
                listing.open.extend(more.open);
                listing.graph.extend(more.graph);
                listing.holds.extend(more.holds);
            }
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
        open: &[Issue],
    ) -> Result<BTreeMap<u64, String>, TakeFailed> {
        let Some(holds) = self.holds else {
            return Ok(BTreeMap::new());
        };
        let read_only = store.read_only().map_err(tracker::Error::from)?;
        let listed = ListedIssues {
            open,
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
        let mut listing = IssueListing {
            open: Vec::new(),
            graph: BTreeMap::new(),
            holds: BTreeMap::new(),
            factory_holds: BTreeMap::new(),
        };
        let (owner, name) = issues
            .repo()
            .split_once('/')
            .ok_or_else(|| "expected owner/repo".to_owned())?;
        for batch in numbers.chunks(100) {
            let fields: String = batch.iter().map(|n| format!(
                "i{n}:issue(number:{n}){{number title body state labels(first:100){{nodes{{name}}}} \
                blockedBy(first:100){{totalCount nodes{{number state stateReason repository{{nameWithOwner}}}}}}}} "
            )).collect();
            let query = format!(
                "query=query($owner:String!,$name:String!){{repository(owner:$owner,name:$name){{{fields}}}}}"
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
            for Record { issue, links } in parse(&raw, batch)? {
                let n = issue.number;
                if !self.admits(&issue) {
                    if fresh {
                        return Err(
                            format!("open #{n} and apply {} before taking it", self.label).into(),
                        );
                    }
                    continue;
                }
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
        let candidates: Vec<Issue> = if let Some(key) = take.only_key {
            let Some(at) = issue_of_key(key).filter(|at| at.repo == repo) else {
                return Ok(Took::Nothing(Wait::Empty));
            };
            vec![self.verify(&issues, at.number)?]
        } else {
            let priorities = queued_priorities(take.store, &repo)?;
            let listing = self.listing_by_priority(&issues, take.store, &priorities)?;
            listing
                .open
                .into_iter()
                .filter(|i| {
                    listing.graph[&i.number].is_empty()
                        && !listing.holds.contains_key(&i.number)
                        && !listing.factory_holds.contains_key(&i.number)
                })
                .collect()
        };
        let (offered, under_other_labels) = self.offered(take, &issues, &candidates)?;
        let took = issues.take_first_checked(take, offered, Some(self))?;
        if under_other_labels > 0 && took == Took::Nothing(Wait::Empty) {
            return Ok(Took::Nothing(Wait::OnlyOtherLabels {
                queued: under_other_labels,
            }));
        }
        Ok(took)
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

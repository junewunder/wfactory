use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use rusqlite::Connection;
use serde::Deserialize;
use store::Store;
use tracker::Outside;

use crate::issues::{issue_key, issue_of_key};
use crate::words::{NOT_THE_FACTORYS_WORDS, VIEWER_FIELD, WRITTEN_FIELDS, WordsFrom};
use crate::{FRESH_ISSUES_ENV, Issue, Issues, Take, TakeFailed, Took};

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

impl IssueQueue {
    pub fn admits(&self, issue: &Issue) -> bool {
        issue.is_open() && issue.has_label(self.label)
    }

    pub fn search(&self) -> String {
        format!("label:{} sort:created-asc", self.label)
    }

    pub fn listing(&self, issues: &Issues, store: &Store) -> Result<IssueListing, TakeFailed> {
        let mut numbers: Vec<_> = issues
            .list(&self.search())?
            .iter()
            .map(|i| i.number)
            .collect();
        numbers.sort_unstable();
        let mut listing = self.read(issues, &numbers, false)?;
        for (number, why) in self.held_by_factory(issues, store, &listing.open)? {
            listing.factory_holds.entry(number).or_insert(why);
        }
        Ok(listing)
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
                "i{n}:issue(number:{n}){{number title body state labels(first:100){{nodes{{name}}}} {WRITTEN_FIELDS} \
                blockedBy(first:100){{totalCount nodes{{number state stateReason repository{{nameWithOwner}}}}}}}} "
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
            for record in parse(&raw, batch, issues.gh.words_from)? {
                let Record {
                    issue,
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
        let candidates = if let Some(key) = take.only_key {
            let Some(at) = issue_of_key(key).filter(|at| at.repo == repo) else {
                return Ok(Took::Nothing(tracker::Wait::Empty));
            };
            vec![self.verify(&issues, at.number)?]
        } else {
            let listing = self.listing(&issues, take.store)?;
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
        issues.take_first_checked(
            take,
            candidates.iter().map(|i| Outside {
                labels: vec![self.label.into()],
                ..issues.outside(i, self.kind)
            }),
            Some(self),
        )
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

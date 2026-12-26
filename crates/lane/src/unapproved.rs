use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use serde::Deserialize;
use serde_json::Value;

use crate::Error;
use crate::issue_queue::{IssueQueue, TITLE_LEFT_OUT, prerequisite};
use crate::issues::{ISSUE_LIST_LIMIT, ISSUE_PAGES_LIMIT, IssueLabel, Issues};
use crate::words::VIEWER_FIELD;

const OPEN: &str = "OPEN";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unapproved {
    pub issues: Vec<UnapprovedIssue>,
    pub incomplete: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnapprovedIssue {
    pub number: u64,
    pub title: String,
    pub labels: Vec<String>,
    pub filed_at: Timestamp,
    pub blocked_by: Vec<String>,
    pub blockers_unread: bool,
}

#[derive(Deserialize)]
struct Nodes<T> {
    nodes: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Blockers {
    total_count: usize,
    nodes: Vec<Option<Blocker>>,
}

#[derive(Deserialize)]
struct Blocker {
    number: u64,
    state: String,
    repository: Repository,
}

#[derive(Deserialize)]
struct Repository {
    #[serde(rename = "nameWithOwner")]
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Filed {
    number: u64,
    title: String,
    body: String,
    created_at: Timestamp,
    labels: Nodes<IssueLabel>,
    blocked_by: Blockers,
    #[serde(skip)]
    trusted: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Connection {
    page_info: PageInfo,
    nodes: Vec<Value>,
}

struct FiledPage {
    issues: Vec<Filed>,
    left_out: usize,
    next: Option<String>,
}

impl Issues {
    pub fn unapproved(
        &self,
        queues: &[IssueQueue],
        since: Option<Timestamp>,
    ) -> Result<Unapproved, Error> {
        let before_since = |filed: &Filed| {
            since.is_some_and(|since| filed.created_at.as_second() < since.as_second())
        };
        let mut read = Vec::new();
        let mut left_out = 0;
        let mut pages = 0;
        let mut after = None;
        let mut incomplete = loop {
            let page = match self.filed_page(after.as_deref()) {
                Ok(page) => page,
                Err(error) if pages > 0 => {
                    break Some(format!(
                        "the issues filed before these were not read: {error}"
                    ));
                }
                Err(error) => return Err(error),
            };
            pages += 1;
            left_out += page.left_out;
            let reached_since = page.issues.iter().any(before_since);
            read.extend(page.issues);
            after = page.next;
            if reached_since || after.is_none() {
                break None;
            }
            if pages == ISSUE_PAGES_LIMIT {
                break Some(format!(
                    "wf reads at most {} open issues, and the older ones were not read",
                    ISSUE_PAGES_LIMIT * ISSUE_LIST_LIMIT
                ));
            }
        };
        if incomplete.is_none() && left_out > 0 {
            incomplete = Some(format!("GitHub left out {left_out} of the open issues"));
        }
        if let Some(why) = &incomplete {
            tracing::warn!(name: "issues.unapproved_cut_short", repo = self.repo(), why, "issues.unapproved_cut_short");
        }
        let mut is_open: BTreeMap<u64, Option<bool>> = read
            .iter()
            .map(|filed| (filed.number, Some(true)))
            .collect();
        read.retain(|filed| {
            !before_since(filed)
                && !queues
                    .iter()
                    .any(|queue| filed.labels.nodes.iter().any(|on| on.name == queue.label))
        });
        read.sort_by_key(|filed| std::cmp::Reverse((filed.created_at, filed.number)));
        let issues = read
            .into_iter()
            .map(|filed| self.waiting(filed, queues, &mut is_open))
            .collect();
        Ok(Unapproved { issues, incomplete })
    }

    fn waiting(
        &self,
        filed: Filed,
        queues: &[IssueQueue],
        is_open: &mut BTreeMap<u64, Option<bool>>,
    ) -> UnapprovedIssue {
        let mut unread =
            filed.blocked_by.nodes.iter().flatten().count() < filed.blocked_by.total_count;
        let mut here = BTreeSet::new();
        let mut elsewhere = BTreeSet::new();
        for blocker in filed.blocked_by.nodes.into_iter().flatten() {
            if blocker.state != OPEN {
                continue;
            }
            let repo = blocker.repository.name;
            if repo.eq_ignore_ascii_case(self.repo()) {
                here.insert(blocker.number);
            } else {
                elsewhere.insert(format!("{repo}#{}", blocker.number));
            }
        }
        let named = queues
            .iter()
            .filter_map(|queue| queue.prerequisites)
            .flat_map(|named_in| named_in(&filed.body));
        for number in named.collect::<BTreeSet<u64>>() {
            let open = *is_open
                .entry(number)
                .or_insert_with(|| self.prerequisite_is_open(number));
            match open {
                Some(true) => {
                    here.insert(number);
                }
                Some(false) => {}
                None => unread = true,
            }
        }
        UnapprovedIssue {
            number: filed.number,
            title: if filed.trusted {
                filed.title
            } else {
                TITLE_LEFT_OUT.to_owned()
            },
            labels: filed.labels.nodes.into_iter().map(|on| on.name).collect(),
            filed_at: filed.created_at,
            blocked_by: here
                .into_iter()
                .map(|number| format!("#{number}"))
                .chain(elsewhere)
                .collect(),
            blockers_unread: unread,
        }
    }

    fn prerequisite_is_open(&self, number: u64) -> Option<bool> {
        match prerequisite(self, number) {
            Ok(state) => state["state"].as_str().map(|state| state == OPEN),
            Err(error) => {
                tracing::warn!(name: "issue.unverified", prerequisite = number, why = %error, "issue.unverified");
                None
            }
        }
    }

    fn filed_page(&self, after: Option<&str>) -> Result<FiledPage, Error> {
        let asked = "api graphql for the open issues, newest first";
        let (owner, name) = self.repo().split_once('/').ok_or_else(|| Error::GhAnswer {
            asked: asked.to_owned(),
            answer: self.repo().to_owned(),
            why: String::from("the factory's issue lane must name its repository as owner/name"),
        })?;
        let written = self.gh.words_from.written_fields();
        let query = format!(
            "query=query OpenIssues($owner:String!,$name:String!,$after:String){{{VIEWER_FIELD} \
            repository(owner:$owner,name:$name){{issues(first:{ISSUE_LIST_LIMIT},after:$after,states:OPEN,\
            orderBy:{{field:CREATED_AT,direction:DESC}}){{pageInfo{{hasNextPage endCursor}} \
            nodes{{number title body createdAt labels(first:100){{nodes{{name}}}} {written} \
            blockedBy(first:100){{totalCount nodes{{number state repository{{nameWithOwner}}}}}}}}}}}}}}"
        );
        let owner = format!("owner={owner}");
        let name = format!("name={name}");
        let after = after.map(|after| format!("after={after}"));
        let mut args = vec!["api", "graphql", "-f", &query, "-f", &owner, "-f", &name];
        if let Some(after) = &after {
            args.extend(["-f", after]);
        }
        let shown = self.gh.impatient().run(&self.dir, &args)?;
        let unreadable = |why: String| Error::GhAnswer {
            asked: asked.to_owned(),
            answer: self.gh.answer_in_an_error(&shown),
            why,
        };
        let mut answer: Value =
            serde_json::from_str(&shown).map_err(|error| unreadable(error.to_string()))?;
        if !answer["errors"].is_null() {
            return Err(unreadable(String::from("GitHub answered with errors")));
        }
        let mut judge = self
            .gh
            .judge(&self.dir, Some(self.repo()), &answer["data"]["viewer"])?;
        let page = answer["data"]["repository"]["issues"].take();
        let page: Connection =
            serde_json::from_value(page).map_err(|error| unreadable(error.to_string()))?;
        let next = match page.page_info {
            PageInfo {
                has_next_page: false,
                ..
            } => None,
            PageInfo {
                end_cursor: Some(cursor),
                ..
            } => Some(cursor),
            PageInfo {
                end_cursor: None, ..
            } => {
                return Err(unreadable(String::from(
                    "it has a next page and no cursor to ask for it by",
                )));
            }
        };
        let listed = page.nodes.len();
        let issues = page
            .nodes
            .into_iter()
            .filter(|node| !node.is_null())
            .map(|node| {
                let trusted = judge.trusts(&node)?;
                let filed: Filed =
                    serde_json::from_value(node).map_err(|error| unreadable(error.to_string()))?;
                Ok(Filed { trusted, ..filed })
            })
            .collect::<Result<Vec<Filed>, Error>>()?;
        Ok(FiledPage {
            left_out: listed - issues.len(),
            issues,
            next,
        })
    }
}

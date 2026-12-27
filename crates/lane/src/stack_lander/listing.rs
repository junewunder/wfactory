use std::collections::BTreeMap;

use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::{Finished, StackLander};
use crate::Error;
use crate::hand_over::HAND_OVER_LABEL;
use crate::pull_request::{CheckState, Review};

const HEADS: &str = "query=query StackHeads($search:String!,$after:String){search(query:$search,type:ISSUE,first:100,after:$after){issueCount pageInfo{hasNextPage endCursor} nodes{... on PullRequest{number headRefName headRefOid isCrossRepository isDraft createdAt}}}}";
const SEARCH_LIMIT: usize = 1000;
const BATCH: usize = 20;
const DETAILS: &str = "number url title state isDraft isCrossRepository baseRefName headRefName headRefOid mergeable reviewDecision \
    opinions:reviews(first:100,after:$reviews,states:[CHANGES_REQUESTED,APPROVED,DISMISSED]){pageInfo{hasNextPage endCursor} nodes{id author{login} state commit{oid}}} \
    commits(last:1){nodes{commit{oid statusCheckRollup{contexts(first:100,after:$checks){pageInfo{hasNextPage endCursor} nodes{\
    ...on CheckRun{name status conclusion startedAt checkSuite{workflowRun{workflow{name}}}} \
    ...on StatusContext{context state targetUrl createdAt}}}}}}}";

#[derive(Deserialize)]
struct Answer<T> {
    data: T,
}

#[derive(Deserialize)]
struct Search {
    search: Found,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Found {
    issue_count: usize,
    #[serde(flatten)]
    page: Page<Head>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Head {
    number: u64,
    head_ref_name: String,
    head_ref_oid: String,
    is_draft: bool,
    is_cross_repository: bool,
    created_at: jiff::Timestamp,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page<T> {
    page_info: PageInfo,
    nodes: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

fn incomplete(why: impl Into<String>) -> Error {
    Error::Unanswered {
        asked: String::from("the stack lander's list of pull requests"),
        why: why.into(),
    }
}

impl PageInfo {
    fn next(self, after: Option<&str>) -> Result<Option<String>, Error> {
        if !self.has_next_page {
            return Ok(None);
        }
        self.end_cursor
            .filter(|cursor| !cursor.is_empty() && Some(cursor.as_str()) != after)
            .map(Some)
            .ok_or_else(|| incomplete("GitHub did not say how to read the next page"))
    }
}

#[derive(Deserialize)]
struct Details {
    repository: BTreeMap<String, Detail>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Detail {
    base_ref_name: String,
    opinions: Page<Review>,
    commits: Commits,
    #[serde(flatten)]
    one: Finished,
}

#[derive(Deserialize)]
struct Commits {
    nodes: Vec<Last>,
}

#[derive(Deserialize)]
struct Last {
    commit: Commit,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Commit {
    oid: String,
    #[serde(deserialize_with = "Option::deserialize")]
    status_check_rollup: Option<Rollup>,
}

#[derive(Deserialize)]
struct Rollup {
    contexts: Page<Check>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Check {
    check_suite: Option<serde_json::Value>,
    created_at: Option<String>,
    #[serde(flatten)]
    state: CheckState,
}

impl Check {
    fn into_state(mut self) -> CheckState {
        self.state.started_at = self.state.started_at.or(self.created_at);
        self.state.workflow_name = self.check_suite.and_then(|suite| {
            suite["workflowRun"]["workflow"]["name"]
                .as_str()
                .map(str::to_owned)
        });
        self.state
    }
}

impl StackLander {
    fn read<T: DeserializeOwned>(&self, args: &[&str]) -> Result<T, Error> {
        let shown = self.gh.run(&self.repo.root, args)?;
        let answer: Answer<T> = serde_json::from_str(&shown).map_err(|error| Error::GhAnswer {
            asked: crate::gh_log::shown(args),
            answer: self.gh.answer_in_an_error(&shown),
            why: error.to_string(),
        })?;
        Ok(answer.data)
    }

    pub(super) fn open_pull_requests(&self) -> Result<Vec<Finished>, Error> {
        let mut heads = BTreeMap::new();
        self.search(
            &format!("head:{}", tracker::BRANCH_PREFIX),
            false,
            &mut heads,
        )?;
        self.search(
            &format!("label:{HAND_OVER_LABEL} draft:false"),
            true,
            &mut heads,
        )?;
        let mut candidates = Vec::new();
        let mut drafts = Vec::new();
        for head in heads.into_values() {
            if head.is_draft {
                drafts.push(Finished {
                    title: String::new(),
                    is_draft: true,
                    is_cross_repository: head.is_cross_repository,
                    head_ref_name: head.head_ref_name,
                    viewed: crate::pull_request::Viewed {
                        number: head.number,
                        state: String::from("OPEN"),
                        head_ref_oid: head.head_ref_oid,
                        ..Default::default()
                    },
                });
            } else {
                candidates.push(head.number);
            }
        }
        let mut open = self.details(&candidates)?;
        open.extend(drafts);
        Ok(open)
    }

    fn search(
        &self,
        filter: &str,
        handed_over: bool,
        heads: &mut BTreeMap<u64, Head>,
    ) -> Result<(), Error> {
        let base = serde_json::to_string(&self.repo.branch)?;
        let query = format!(
            "search=repo:{{owner}}/{{repo}} is:pr is:open base:{base} {filter} sort:created-asc"
        );
        let mut since = None;
        let mut after = None;
        let mut seen = 0;
        loop {
            let search = match since {
                None => query.clone(),
                Some(time) => format!("{query} created:>={time}"),
            };
            let mut args = vec!["api", "graphql", "-f", HEADS, "-F", &search];
            let cursor = after.as_ref().map(|at| format!("after={at}"));
            if let Some(cursor) = &cursor {
                args.extend(["-f", cursor]);
            }
            let Search {
                search: Found { issue_count, page },
            } = self.read(&args)?;
            seen += page.nodes.len();
            let last = page.nodes.last().map(|head| head.created_at);
            for head in page.nodes {
                if !head.is_cross_repository
                    && (handed_over || head.head_ref_name.starts_with(tracker::BRANCH_PREFIX))
                {
                    heads.insert(head.number, head);
                }
            }
            if seen >= SEARCH_LIMIT && issue_count > seen {
                if last <= since {
                    return Err(incomplete(
                        "too many pull requests were opened in the same second to read them all",
                    ));
                }
                since = last;
                seen = 0;
                after = None;
                continue;
            }
            after = page.page_info.next(after.as_deref())?;
            if after.is_none() {
                if seen < issue_count {
                    return Err(incomplete(format!(
                        "GitHub listed only {seen} of {issue_count} pull requests"
                    )));
                }
                return Ok(());
            }
        }
    }

    fn batch(
        &self,
        numbers: &[u64],
        reviews: Option<&str>,
        checks: Option<&str>,
    ) -> Result<Vec<Detail>, Error> {
        let fields: String = numbers
            .iter()
            .map(|n| format!("p{n}:pullRequest(number:{n}){{{DETAILS}}} "))
            .collect();
        let query = format!(
            "query=query StackDetails($owner:String!,$name:String!,$reviews:String,$checks:String){{repository(owner:$owner,name:$name){{{fields}}}}}"
        );
        let mut args = vec![
            "api",
            "graphql",
            "-f",
            &query,
            "-F",
            "owner={owner}",
            "-F",
            "name={repo}",
        ];
        let reviews = reviews.map(|at| format!("reviews={at}"));
        let checks = checks.map(|at| format!("checks={at}"));
        for cursor in reviews.iter().chain(&checks) {
            args.extend(["-f", cursor]);
        }
        let Details { mut repository } = self.read(&args)?;
        numbers
            .iter()
            .map(|n| {
                repository
                    .remove(&format!("p{n}"))
                    .filter(|detail| detail.one.number() == *n)
                    .ok_or_else(|| {
                        incomplete(format!("GitHub omitted pull request #{n} from the details"))
                    })
            })
            .collect()
    }

    fn with_all_pages(&self, mut detail: Detail) -> Result<Finished, Error> {
        let mut one = detail.one;
        let number = one.number();
        let mut reviews = None;
        let mut checks = None;
        let mut first = true;
        loop {
            if first || reviews.is_some() {
                one.viewed.reviews.extend(detail.opinions.nodes);
                reviews = detail.opinions.page_info.next(reviews.as_deref())?;
            }
            let commit = detail.commits.nodes.pop().map(|last| last.commit);
            let Some(commit) = commit.filter(|commit| commit.oid == one.head()) else {
                return Err(incomplete(format!(
                    "GitHub did not give the checks of the current head of #{number}"
                )));
            };
            if first || checks.is_some() {
                if let Some(rollup) = commit.status_check_rollup {
                    one.viewed
                        .status_check_rollup
                        .extend(rollup.contexts.nodes.into_iter().map(Check::into_state));
                    checks = rollup.contexts.page_info.next(checks.as_deref())?;
                } else if checks.is_some() {
                    return Err(incomplete(format!(
                        "the checks of #{number} disappeared while reading them"
                    )));
                }
            }
            if reviews.is_none() && checks.is_none() {
                return Ok(one);
            }
            first = false;
            detail = self
                .batch(&[number], reviews.as_deref(), checks.as_deref())?
                .pop()
                .ok_or_else(|| incomplete(format!("no next page for #{number}")))?;
            if detail.one.head() != one.head()
                || detail.one.is_draft != one.is_draft
                || detail.one.is_cross_repository
                || detail.one.viewed.state != "OPEN"
                || detail.base_ref_name != self.repo.branch
            {
                return Err(incomplete(format!(
                    "#{number} changed while reading its checks and reviews"
                )));
            }
        }
    }

    pub(super) fn details(&self, numbers: &[u64]) -> Result<Vec<Finished>, Error> {
        let mut open = Vec::new();
        for batch in numbers.chunks(BATCH) {
            for detail in self.batch(batch, None, None)? {
                if detail.one.viewed.state == "OPEN"
                    && !detail.one.is_cross_repository
                    && detail.base_ref_name == self.repo.branch
                {
                    open.push(self.with_all_pages(detail)?);
                }
            }
        }
        let reviews = open.iter().flat_map(|one| {
            one.viewed
                .reviews
                .iter()
                .map(|review| (one.number(), review.id.as_str()))
        });
        let trusted = self.gh.trusted_among(&self.repo.root, "pr", reviews)?;
        for one in &mut open {
            if one.is_handed_over() {
                one.a_merge_tells_whether_it_conflicts();
            }
            one.viewed
                .reviews
                .retain(|review| trusted.comment(&review.id));
        }
        Ok(open)
    }
}

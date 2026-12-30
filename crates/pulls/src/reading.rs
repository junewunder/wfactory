use std::path::Path;

use anyhow::{Context, bail};
use lane::{Gh, ToolError};
use serde::Deserialize;
use serde::de::DeserializeOwned;

pub const MOST_PAGES: usize = 20;
const APP_ENDING: &str = "[bot]";

const PULL_REQUEST: &str = "query=query PullRequestShown($owner:String!,$name:String!,$number:Int!,$checks:String,$threads:String,$reviews:String,$asked:String){\
    viewer{login} repository(owner:$owner,name:$name){pullRequest(number:$number){\
    id number url title body state isDraft mergeable mergeStateStatus reviewDecision headRefOid headRefName baseRefName baseRef{target{oid}} author{__typename login} \
    reviewRequests(first:100,after:$asked){totalCount pageInfo{hasNextPage endCursor} nodes{requestedReviewer{__typename ...on User{login} ...on Bot{login} ...on Mannequin{login} ...on Team{combinedSlug}}}} \
    latestOpinionatedReviews(first:100,after:$reviews,writersOnly:true){totalCount pageInfo{hasNextPage endCursor} nodes{state url author{__typename login} commit{oid}}} \
    reviewThreads(first:100,after:$threads){totalCount pageInfo{hasNextPage endCursor} nodes{isResolved isOutdated path line opening:comments(first:1){nodes{id url body author{__typename login}}} latest:comments(last:1){nodes{author{__typename login}}}}} \
    commits(last:1){nodes{commit{statusCheckRollup{contexts(first:100,after:$checks){totalCount pageInfo{hasNextPage endCursor} nodes{__typename \
    ...on CheckRun{id name status conclusion startedAt detailsUrl isRequired(pullRequestNumber:$number) checkSuite{app{slug} workflowRun{event workflow{name}}}} \
    ...on StatusContext{id context state targetUrl isRequired(pullRequestNumber:$number)}}}}}}}}}}";

const REQUIRED_CHECKS: &str = "query=query RequiredChecks($owner:String!,$name:String!,$number:Int!,$rules:String){\
    repository(owner:$owner,name:$name){pullRequest(number:$number){baseRef{refUpdateRule{requiredStatusCheckContexts} \
    rules(first:100,after:$rules){totalCount pageInfo{hasNextPage endCursor} nodes{parameters{__typename ...on RequiredStatusChecksParameters{requiredStatusChecks{context}}}}}}}}}";

const DESCRIBED: &str = "query=query PullRequestDescribed($owner:String!,$name:String!,$number:Int!){\
    repository(owner:$owner,name:$name){pullRequest(number:$number){number url title body isDraft baseRefName}}}";

#[derive(Deserialize)]
struct Answered<T> {
    data: T,
}

#[derive(Deserialize)]
pub struct OfRepository<T> {
    pub repository: T,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfPullRequest<T> {
    pub pull_request: T,
}

pub type About<T> = OfRepository<OfPullRequest<T>>;

#[derive(Deserialize)]
struct Viewer {
    login: String,
}

#[derive(Deserialize)]
struct Shown {
    viewer: Viewer,
    repository: OfPullRequest<Answer>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    total_count: u64,
    page_info: PageInfo,
    nodes: Vec<Option<T>>,
}

#[derive(Deserialize)]
pub struct Nodes<T> {
    pub nodes: Vec<Option<T>>,
}

impl<T> Nodes<T> {
    pub fn one(&self) -> Option<&T> {
        self.nodes.iter().flatten().next()
    }
}

pub struct List<T> {
    pub items: Vec<T>,
    after: Option<String>,
    more: bool,
    entries: u64,
    total: u64,
}

impl<T> List<T> {
    pub fn unread() -> List<T> {
        List {
            items: Vec::new(),
            after: None,
            more: true,
            entries: 0,
            total: 0,
        }
    }

    pub fn takes(&mut self, page: Option<Page<T>>) {
        if !self.more {
            return;
        }
        let Some(page) = page else {
            self.more = false;
            return;
        };
        self.entries += page.nodes.iter().flatten().count() as u64;
        self.items.extend(page.nodes.into_iter().flatten());
        self.total = page.total_count;
        self.more = page.page_info.has_next_page;
        self.after = page.page_info.end_cursor.or(self.after.take());
    }

    pub fn is_unfinished(&self) -> bool {
        self.more
    }

    pub fn has_none(&self) -> bool {
        !self.more && self.total == 0
    }

    pub fn cursor(&self, variable: &str) -> Option<String> {
        self.after
            .as_ref()
            .map(|after| format!("{variable}={after}"))
    }

    pub fn missing(&self) -> Option<String> {
        (self.more || self.entries < self.total)
            .then(|| format!("only {} of {} were read", self.entries, self.total))
    }

    pub fn cut(&self, what: &str) -> Option<String> {
        self.more.then(|| {
            format!(
                "the list of {what} was cut: {} of {} were read",
                self.entries, self.total
            )
        })
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Account {
    #[serde(rename = "__typename")]
    kind: String,
    pub login: String,
}

impl Account {
    pub fn is_an_app(&self) -> bool {
        self.kind == "Bot"
    }

    pub fn is_an_organization(&self) -> bool {
        self.kind == "Organization"
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Requested {
    requested_reviewer: Option<Reviewer>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reviewer {
    login: Option<String>,
    combined_slug: Option<String>,
}

impl Requested {
    pub fn name(&self) -> Option<&str> {
        let reviewer = self.requested_reviewer.as_ref()?;
        reviewer
            .login
            .as_deref()
            .or(reviewer.combined_slug.as_deref())
    }
}

#[derive(Clone, Deserialize)]
pub struct Commit {
    pub oid: String,
}

#[derive(Deserialize)]
pub struct Review {
    pub state: String,
    pub url: String,
    pub author: Option<Account>,
    pub commit: Option<Commit>,
}

#[derive(Deserialize)]
pub struct Opening {
    pub id: String,
    pub url: String,
    pub body: String,
    pub author: Option<Account>,
}

#[derive(Deserialize)]
pub struct Latest {
    pub author: Option<Account>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    pub is_resolved: bool,
    pub is_outdated: bool,
    pub path: String,
    pub line: Option<u64>,
    pub opening: Nodes<Opening>,
    pub latest: Nodes<Latest>,
}

#[derive(Deserialize)]
struct App {
    slug: String,
}

#[derive(Deserialize)]
struct Workflow {
    name: String,
}

#[derive(Deserialize)]
struct WorkflowRun {
    event: String,
    workflow: Workflow,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Suite {
    app: Option<App>,
    workflow_run: Option<WorkflowRun>,
}

#[derive(Deserialize)]
#[serde(tag = "__typename")]
pub enum Check {
    #[serde(rename_all = "camelCase")]
    CheckRun {
        id: String,
        name: String,
        status: String,
        conclusion: Option<String>,
        started_at: Option<String>,
        details_url: Option<String>,
        #[serde(default)]
        is_required: bool,
        check_suite: Suite,
    },
    #[serde(rename_all = "camelCase")]
    StatusContext {
        id: String,
        context: String,
        state: String,
        target_url: Option<String>,
        #[serde(default)]
        is_required: bool,
    },
}

#[derive(PartialEq, Eq)]
pub struct SameCheck<'a> {
    app: Option<&'a str>,
    workflow: Option<&'a str>,
    event: Option<&'a str>,
    name: &'a str,
}

impl Check {
    pub fn id(&self) -> &str {
        match self {
            Check::CheckRun { id, .. } | Check::StatusContext { id, .. } => id,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Check::CheckRun { name, .. } => name,
            Check::StatusContext { context, .. } => context,
        }
    }

    pub fn is_required(&self) -> bool {
        match self {
            Check::CheckRun { is_required, .. } | Check::StatusContext { is_required, .. } => {
                *is_required
            }
        }
    }

    pub fn url(&self) -> Option<&str> {
        match self {
            Check::CheckRun { details_url, .. } => details_url.as_deref(),
            Check::StatusContext { target_url, .. } => target_url.as_deref(),
        }
    }

    pub fn conclusion(&self) -> Option<&str> {
        match self {
            Check::CheckRun { conclusion, .. } => conclusion.as_deref(),
            Check::StatusContext { .. } => None,
        }
    }

    pub fn is_the_same_whatever_started_it(&self, other: &Check) -> bool {
        let whatever_started_it = |check| SameCheck {
            event: None,
            ..Check::same(check)
        };
        whatever_started_it(self) == whatever_started_it(other)
    }

    pub fn same(&self) -> SameCheck<'_> {
        let suite = match self {
            Check::CheckRun { check_suite, .. } => Some(check_suite),
            Check::StatusContext { .. } => None,
        };
        let run = suite.and_then(|suite| suite.workflow_run.as_ref());
        SameCheck {
            app: suite.and_then(|suite| suite.app.as_ref().map(|app| app.slug.as_str())),
            workflow: run.map(|run| run.workflow.name.as_str()),
            event: run.map(|run| run.event.as_str()),
            name: self.name(),
        }
    }

    pub fn workflow(&self) -> Option<&str> {
        self.same().workflow
    }

    pub fn began(&self) -> (bool, &str) {
        match self {
            Check::CheckRun { started_at, .. } => (
                started_at.is_none(),
                started_at.as_deref().unwrap_or_default(),
            ),
            Check::StatusContext { .. } => (false, ""),
        }
    }
}

#[derive(Deserialize)]
struct Rollup {
    contexts: Page<Check>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Head {
    status_check_rollup: Option<Rollup>,
}

#[derive(Deserialize)]
struct HeadCommit {
    commit: Head,
}

#[derive(Clone, Deserialize)]
pub struct BaseTip {
    pub target: Commit,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Facts {
    pub id: String,
    pub number: u64,
    pub url: String,
    pub title: String,
    pub body: String,
    pub state: String,
    pub is_draft: bool,
    pub mergeable: String,
    pub merge_state_status: String,
    pub review_decision: Option<String>,
    pub head_ref_oid: String,
    pub head_ref_name: String,
    pub base_ref_name: String,
    pub base_ref: Option<BaseTip>,
    pub author: Option<Account>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Answer {
    #[serde(flatten)]
    facts: Facts,
    review_requests: Option<Page<Requested>>,
    latest_opinionated_reviews: Option<Page<Review>>,
    review_threads: Page<Thread>,
    commits: Nodes<HeadCommit>,
}

pub struct Read {
    pub signed_in: String,
    pub facts: Facts,
    pub asked: List<Requested>,
    pub reviews: List<Review>,
    pub threads: List<Thread>,
    pub checks: List<Check>,
}

impl Read {
    pub fn tells_whether_it_conflicts(&self) -> bool {
        matches!(self.facts.mergeable.as_str(), "MERGEABLE" | "CONFLICTING")
    }

    pub fn is_open(&self) -> bool {
        self.facts.state == "OPEN"
    }

    pub fn is_merged(&self) -> bool {
        self.facts.state == "MERGED"
    }

    pub fn open_threads(&self) -> impl Iterator<Item = &Thread> {
        self.threads
            .items
            .iter()
            .filter(|thread| !thread.is_resolved)
    }

    pub fn texts(&self) -> Vec<&str> {
        self.open_threads()
            .filter_map(|thread| thread.opening.one())
            .map(|opening| opening.id.as_str())
            .chain([self.facts.id.as_str()])
            .collect()
    }

    pub fn latest_checks(&self) -> Vec<&Check> {
        latest_of(&self.checks.items)
    }

    pub fn cut(&self) -> Vec<String> {
        [
            self.checks.cut("checks"),
            self.reviews.cut("reviews"),
            self.asked.cut("reviewers asked"),
            self.threads.cut("threads"),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

pub fn latest_of(checks: &[Check]) -> Vec<&Check> {
    let mut latest: Vec<&Check> = Vec::new();
    for check in checks {
        match latest.iter_mut().find(|seen| seen.same() == check.same()) {
            Some(seen) if seen.began() <= check.began() => *seen = check,
            Some(_) => {}
            None => latest.push(check),
        }
    }
    latest
}

fn naming_the_query(mut error: ToolError, query: &str) -> ToolError {
    let name = query.split([' ', '(']).nth(1).unwrap_or_default();
    match &mut error {
        ToolError::SignIn { .. } | ToolError::UnclearTrees(_) => {}
        ToolError::Spawn { args, .. }
        | ToolError::TimedOut { args, .. }
        | ToolError::RateLimited { args, .. }
        | ToolError::Failed { args, .. } => *args = format!("api graphql {name}"),
    }
    error
}

pub const OF_THIS_CHECKOUT: [&str; 4] = ["-F", "owner={owner}", "-F", "name={repo}"];

pub fn asked<T: DeserializeOwned>(
    gh: &Gh,
    root: &Path,
    query: &str,
    variables: &[&str],
    cursors: &[Option<String>],
) -> anyhow::Result<T> {
    asked_of(gh, root, query, &OF_THIS_CHECKOUT, variables, cursors)
}

pub fn asked_of<T: DeserializeOwned>(
    gh: &Gh,
    root: &Path,
    query: &str,
    repository: &[&str],
    variables: &[&str],
    cursors: &[Option<String>],
) -> anyhow::Result<T> {
    let mut args = vec!["api", "graphql", "-f", query];
    args.extend(repository);
    args.extend(variables);
    args.extend(
        cursors
            .iter()
            .flatten()
            .flat_map(|cursor| ["-f", cursor.as_str()]),
    );
    let answer = gh
        .run(root, &args)
        .map_err(|error| naming_the_query(error, query))?;
    let answered: Answered<T> = serde_json::from_str(&answer).map_err(|error| {
        anyhow::anyhow!(
            "GitHub's answer of {} bytes does not have the fields asked for: it stops making sense at line {} column {}",
            answer.len(),
            error.line(),
            error.column()
        )
    })?;
    Ok(answered.data)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Described {
    pub number: u64,
    pub url: String,
    pub title: String,
    pub body: String,
    pub is_draft: bool,
    pub base_ref_name: String,
}

pub fn described(gh: &Gh, root: &Path, number: u64) -> anyhow::Result<Described> {
    let of = format!("number={number}");
    let answer: About<Described> = asked(gh, root, DESCRIBED, &["-F", &of], &[])?;
    Ok(answer.repository.pull_request)
}

pub fn changed(gh: &Gh, root: &Path, mutation: &str, fields: &[&str]) -> anyhow::Result<()> {
    let mut args = vec!["api", "graphql", "-f", mutation];
    args.extend(fields.iter().flat_map(|field| ["-f", field]));
    gh.run(root, &args)
        .map_err(|error| naming_the_query(error, mutation))?;
    Ok(())
}

pub fn read(gh: &Gh, root: &Path, number: u64) -> anyhow::Result<Read> {
    let of = format!("number={number}");
    let mut read: Option<Read> = None;
    for _ in 0..MOST_PAGES {
        let cursors = match &read {
            None => Vec::new(),
            Some(read) => vec![
                read.checks.cursor("checks"),
                read.threads.cursor("threads"),
                read.reviews.cursor("reviews"),
                read.asked.cursor("asked"),
            ],
        };
        let shown: Shown = asked(gh, root, PULL_REQUEST, &["-F", &of], &cursors)?;
        let answer = shown.repository.pull_request;
        let so_far = read.get_or_insert_with(|| Read {
            signed_in: shown.viewer.login.trim_end_matches(APP_ENDING).to_owned(),
            facts: answer.facts.clone(),
            asked: List::unread(),
            reviews: List::unread(),
            threads: List::unread(),
            checks: List::unread(),
        });
        if so_far.facts.head_ref_oid != answer.facts.head_ref_oid {
            bail!(
                "commits were pushed to pull request #{number} while it was read, so its pages do not belong together: ask again"
            );
        }
        let checks = answer
            .commits
            .nodes
            .into_iter()
            .flatten()
            .next()
            .and_then(|head| head.commit.status_check_rollup)
            .map(|rollup| rollup.contexts);
        so_far.checks.takes(checks);
        so_far.threads.takes(Some(answer.review_threads));
        so_far.reviews.takes(answer.latest_opinionated_reviews);
        so_far.asked.takes(answer.review_requests);
        let unfinished = so_far.checks.is_unfinished()
            || so_far.threads.is_unfinished()
            || so_far.reviews.is_unfinished()
            || so_far.asked.is_unfinished();
        if !unfinished {
            break;
        }
    }
    read.context("no page of the pull request was asked for")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Base {
    base_ref: Option<BaseRef>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BaseRef {
    ref_update_rule: Option<Protection>,
    rules: Option<Page<Rule>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Protection {
    required_status_check_contexts: Option<Vec<Option<String>>>,
}

#[derive(Deserialize)]
struct Rule {
    parameters: Option<Parameters>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Parameters {
    #[serde(default)]
    required_status_checks: Vec<RequiredCheck>,
}

#[derive(Deserialize)]
struct RequiredCheck {
    context: String,
}

pub fn required_checks(gh: &Gh, root: &Path, number: u64) -> anyhow::Result<Vec<String>> {
    let of = format!("number={number}");
    let mut rules = List::unread();
    let mut names = Vec::new();
    for _ in 0..MOST_PAGES {
        let cursors = [rules.cursor("rules")];
        let answer: About<Base> = asked(gh, root, REQUIRED_CHECKS, &["-F", &of], &cursors)?;
        let Some(base) = answer.repository.pull_request.base_ref else {
            break;
        };
        names.extend(
            base.ref_update_rule
                .and_then(|protection| protection.required_status_check_contexts)
                .into_iter()
                .flatten()
                .flatten(),
        );
        rules.takes(base.rules);
        if !rules.is_unfinished() {
            break;
        }
    }
    if let Some(cut) = rules.cut("the branch's rules") {
        bail!(cut);
    }
    names.extend(
        rules
            .items
            .into_iter()
            .filter_map(|rule: Rule| rule.parameters)
            .flat_map(|parameters| parameters.required_status_checks)
            .map(|check| check.context),
    );
    names.sort();
    names.dedup();
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_that_tests_share_has_every_field_asked_for_here() {
        let answer = test_github::answer_with_one_of_each();
        for query in [PULL_REQUEST, REQUIRED_CHECKS, DESCRIBED] {
            let lacking = test_github::fields_lacking(query, &answer);
            assert!(
                lacking.is_empty(),
                "{} asks GitHub for fields that the answer shared by the tests lacks: add {} in {}, and no test needs an answer of its own",
                file!(),
                lacking.join(", "),
                test_github::PULL_REQUEST_ANSWER_FILE
            );
        }
    }
}

use std::path::Path;

use anyhow::{Context, bail};
use failures::Named;
use lane::{Gh, failures_in_job};
use serde::{Deserialize, Serialize};
use wf::{SignedDuration, Timestamp};

use crate::failed::here::{ActionsJob, Outcome};
use crate::reading::{
    Check, Commit, List, MOST_PAGES, Nodes, OfRepository, Page, asked, latest_of,
};
use crate::text::one_line;

pub const DAYS_LOOKED_BACK: i64 = 7;
const COMPARED_PER_CHECK: usize = 3;
const NAMES_SHOWN: usize = 5;
const SHORT: usize = 9;

const ON_COMMIT: &str = "query=query ChecksOnCommit($owner:String!,$name:String!,$commit:GitObjectID!,$checks:String){\
    repository(owner:$owner,name:$name){object(oid:$commit){...on Commit{statusCheckRollup{contexts(first:100,after:$checks){totalCount pageInfo{hasNextPage endCursor} nodes{__typename \
    ...on CheckRun{id name status conclusion startedAt detailsUrl checkSuite{app{slug} workflowRun{event workflow{name}}}} \
    ...on StatusContext{id context state targetUrl}}}}}}}}";

const ON_OTHERS: &str = "query=query ChecksOnOpenPullRequests($owner:String!,$name:String!,$number:Int!){\
    repository(owner:$owner,name:$name){pullRequest(number:$number){isCrossRepository} \
    pullRequests(states:OPEN,first:30,orderBy:{field:UPDATED_AT,direction:DESC}){nodes{number url updatedAt headRefOid \
    commits(last:1){nodes{commit{statusCheckRollup{contexts(first:100){totalCount pageInfo{hasNextPage endCursor} nodes{__typename \
    ...on CheckRun{id name status conclusion startedAt detailsUrl checkSuite{app{slug} workflowRun{event workflow{name}}}} \
    ...on StatusContext{id context state targetUrl}}}}}}}}}}}";

#[derive(Deserialize)]
struct Rollup {
    contexts: Page<Check>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Checked {
    status_check_rollup: Option<Rollup>,
}

#[derive(Deserialize)]
struct ObjectOf {
    object: Option<Checked>,
}

#[derive(Deserialize)]
struct Tip {
    commit: Checked,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Itself {
    is_cross_repository: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Other {
    number: u64,
    url: String,
    updated_at: Timestamp,
    head_ref_oid: String,
    commits: Nodes<Tip>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenOnes {
    pull_request: Itself,
    pull_requests: Nodes<Other>,
}

fn all_checks_on(gh: &Gh, root: &Path, commit: &str) -> anyhow::Result<Vec<Check>> {
    let of = format!("commit={commit}");
    let mut checks = List::unread();
    for _ in 0..MOST_PAGES {
        let cursors = [checks.cursor("checks")];
        let answer: OfRepository<ObjectOf> = asked(gh, root, ON_COMMIT, &["-f", &of], &cursors)?;
        let object = answer.repository.object;
        let on_it = object.with_context(|| format!("GitHub does not show the commit {commit}"))?;
        checks.takes(on_it.status_check_rollup.map(|rollup| rollup.contexts));
        if !checks.is_unfinished() {
            break;
        }
    }
    if let Some(cut) = checks.cut("its checks") {
        bail!(cut);
    }
    Ok(checks.items)
}

#[derive(Deserialize)]
struct Compared {
    began: String,
    commits: Vec<String>,
    total: usize,
}

pub struct OwnCommits {
    pub began: String,
    commits: Vec<String>,
    are_all_known: bool,
}

impl OwnCommits {
    pub fn read(gh: &Gh, root: &Path, base: &str, head: &str) -> anyhow::Result<OwnCommits> {
        let path = format!("repos/{{owner}}/{{repo}}/compare/{base}...{head}");
        let fields =
            "{began: .merge_base_commit.sha, commits: [.commits[].sha], total: .total_commits}";
        let answer = gh.run(root, &["api", &path, "--jq", fields])?;
        let compared: Compared = serde_json::from_str(&answer)
            .context("GitHub's comparison of the branch with its base makes no sense")?;
        Ok(OwnCommits {
            began: compared.began,
            are_all_known: compared.commits.len() == compared.total,
            commits: compared.commits,
        })
    }

    fn are_partly_in(&self, gh: &Gh, root: &Path, own: &str, other: &str) -> anyhow::Result<bool> {
        let path = format!("repos/{{owner}}/{{repo}}/compare/{own}...{other}");
        let shared = gh.run(root, &["api", &path, "--jq", ".merge_base_commit.sha"])?;
        let is_own = self.commits.contains(&shared);
        if !is_own && !self.are_all_known {
            bail!("this pull request has more commits than GitHub lists");
        }
        Ok(is_own)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "ran", rename_all = "snake_case")]
pub enum Ran {
    NotRun,
    Unfinished,
    NoResult,
    NotRead {
        why: String,
    },
    Passed {
        url: Option<String>,
    },
    FailedTheSame {
        url: Option<String>,
        failures: Option<Vec<String>>,
    },
    FailedOtherwise {
        url: Option<String>,
        only_here: Option<Vec<String>>,
    },
    FailedNotCompared {
        url: Option<String>,
        why: String,
    },
    HoldsThisChange {
        url: Option<String>,
    },
}

fn listed(names: Option<&Vec<String>>) -> String {
    let Some(names) = names else {
        return String::new();
    };
    let more = names.len().saturating_sub(NAMES_SHOWN);
    let more = (more > 0).then(|| format!(" and {more} more"));
    let shown = names[..names.len().min(NAMES_SHOWN)].join(", ");
    format!(": {shown}{}", more.unwrap_or_default())
}

impl Ran {
    pub fn tells_of_the_check(&self) -> bool {
        !matches!(
            self,
            Ran::NotRun | Ran::Unfinished | Ran::NoResult | Ran::NotRead { .. }
        )
    }

    fn url(&self) -> Option<&str> {
        match self {
            Ran::NotRun | Ran::Unfinished | Ran::NoResult | Ran::NotRead { .. } => None,
            Ran::Passed { url }
            | Ran::FailedTheSame { url, .. }
            | Ran::FailedOtherwise { url, .. }
            | Ran::FailedNotCompared { url, .. }
            | Ran::HoldsThisChange { url } => url.as_deref(),
        }
    }

    fn says(&self) -> String {
        const UNKNOWN: &str = "so whether it fails there is not known";
        match self {
            Ran::NotRun => format!("this check has no run there, {UNKNOWN}"),
            Ran::Unfinished => format!("its run there has not ended, {UNKNOWN}"),
            Ran::NoResult => {
                format!("its run there was skipped or ended without a result, {UNKNOWN}")
            }
            Ran::NotRead { why } => format!("its checks could not be read, {UNKNOWN}: {why}"),
            Ran::Passed { .. } => String::from("it passed"),
            Ran::FailedTheSame { failures, .. } => {
                format!(
                    "it failed with the same failures{}",
                    listed(failures.as_ref())
                )
            }
            Ran::FailedOtherwise { only_here, .. } => format!(
                "it failed too, but without failures seen here{}",
                listed(only_here.as_ref())
            ),
            Ran::FailedNotCompared { why, .. } => {
                format!("it failed too, but whether in the same way is not known: {why}")
            }
            Ran::HoldsThisChange { .. } => {
                String::from("it failed too, but that branch holds commits of this one")
            }
        }
    }

    fn human(&self) -> String {
        match self.url() {
            Some(url) => format!("{}. {url}", self.says()),
            None => self.says(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Which {
    Newest,
    WhereTheBranchBegan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OnBase {
    pub which: Which,
    pub commit: String,
    #[serde(flatten)]
    pub ran: Ran,
}

impl OnBase {
    pub fn human(&self, base: &str) -> String {
        let commit = &self.commit[..self.commit.floor_char_boundary(SHORT)];
        let place = match self.which {
            Which::Newest => format!("On {commit}, the newest commit of {base}"),
            Which::WhereTheBranchBegan => format!("On {commit}, where this branch left {base}"),
        };
        format!("{place}: {}", self.ran.human())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OnPullRequest {
    pub number: u64,
    pub pull_request_url: String,
    #[serde(flatten)]
    pub ran: Ran,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct OtherPullRequests {
    pub passed: usize,
    pub failed: Vec<OnPullRequest>,
    pub failed_and_not_compared: usize,
}

impl OtherPullRequests {
    pub fn human(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .failed
            .iter()
            .map(|on| {
                format!(
                    "On pull request #{} ({}): {}",
                    on.number,
                    on.pull_request_url,
                    on.ran.human()
                )
            })
            .collect();
        let of_the_rest = match self.failed_and_not_compared {
            0 => String::new(),
            more => format!(", and it failed on {more} more, which were not compared"),
        };
        lines.push(match (self.passed, self.failed.is_empty()) {
            (0, true) => format!(
                "On other open pull requests of the last {DAYS_LOOKED_BACK} days: it neither passed nor failed"
            ),
            (passed, _) => format!(
                "On other open pull requests of the last {DAYS_LOOKED_BACK} days: it passed on {passed}{of_the_rest}"
            ),
        });
        lines
    }
}

type Failures = Result<Vec<Named>, String>;

pub struct FailedHere<'a> {
    pub check: &'a Check,
    pub job: Option<ActionsJob>,
    pub names_are_read: bool,
    read: Option<Failures>,
}

impl<'a> FailedHere<'a> {
    pub fn new(check: &'a Check, job: Option<ActionsJob>, names_are_read: bool) -> FailedHere<'a> {
        FailedHere {
            check,
            job,
            names_are_read,
            read: None,
        }
    }

    fn failures(&mut self, gh: &Gh, root: &Path) -> &Failures {
        let job = self.job;
        self.read
            .get_or_insert_with(|| failures_of(gh, root, job, "here"))
    }
}

fn failures_of(gh: &Gh, root: &Path, job: Option<ActionsJob>, place: &str) -> Failures {
    let Some(ActionsJob { job, .. }) = job else {
        return Err(format!(
            "the check {place} is no job of GitHub Actions, so there is no log to compare"
        ));
    };
    match failures_in_job(gh, root, job) {
        Ok(failures) if failures.is_empty() => Err(format!("the log {place} names no failure")),
        Ok(failures) => Ok(failures),
        Err(error) => Err(format!(
            "the log {place} could not be read: {}",
            one_line(&error.to_string())
        )),
    }
}

fn compared(here: &Failures, there: &Failures, url: Option<String>, names_are_read: bool) -> Ran {
    let (here, there) = match (here, there) {
        (Ok(here), Ok(there)) => (here, there),
        (Err(why), _) | (_, Err(why)) => {
            return Ran::FailedNotCompared {
                url,
                why: why.clone(),
            };
        }
    };
    let named = |failures: Vec<&Named>| {
        let mut names: Vec<String> = failures
            .into_iter()
            .map(|failure| one_line(&failure.name))
            .collect();
        names.dedup();
        names_are_read.then_some(names)
    };
    let only_here: Vec<&Named> = here
        .iter()
        .filter(|failure| !there.iter().any(|other| failure.may_be(other)))
        .collect();
    match only_here.is_empty() {
        true => Ran::FailedTheSame {
            url,
            failures: named(here.iter().collect()),
        },
        false => Ran::FailedOtherwise {
            url,
            only_here: named(only_here),
        },
    }
}

fn url_of(check: &Check) -> Option<String> {
    check.url().filter(|url| !url.is_empty()).map(one_line)
}

fn ran_among(gh: &Gh, root: &Path, here: &mut FailedHere<'_>, checks: &[Check]) -> Ran {
    let latest: Vec<&Check> = latest_of(checks)
        .into_iter()
        .filter(|check| here.check.is_the_same_whatever_started_it(check))
        .collect();
    let with = |outcome: Outcome| {
        latest
            .iter()
            .copied()
            .filter(move |check| Outcome::of(check) == outcome)
    };
    let names_are_read = here.names_are_read;
    let mut failed = None;
    for check in with(Outcome::Failed) {
        let url = url_of(check);
        let ran = match here.failures(gh, root) {
            Err(why) => Ran::FailedNotCompared {
                url,
                why: why.clone(),
            },
            known => {
                let there = failures_of(gh, root, ActionsJob::of(check), "there");
                compared(known, &there, url, names_are_read)
            }
        };
        if matches!(ran, Ran::FailedTheSame { .. }) {
            return ran;
        }
        failed.get_or_insert(ran);
    }
    if let Some(failed) = failed {
        return failed;
    }
    if let Some(passed) = with(Outcome::Passed).next() {
        return Ran::Passed {
            url: url_of(passed),
        };
    }
    if with(Outcome::Unfinished).next().is_some() {
        return Ran::Unfinished;
    }
    match latest.is_empty() {
        true => Ran::NotRun,
        false => Ran::NoResult,
    }
}

struct CommitOfTheBase {
    which: Which,
    commit: String,
    checks: Result<Vec<Check>, String>,
}

pub struct Elsewhere<'a> {
    gh: &'a Gh,
    root: &'a Path,
    head: &'a str,
    base: Vec<CommitOfTheBase>,
    own: Option<OwnCommits>,
    others: Vec<(Other, Vec<Check>)>,
    pub comes_from_another_repository: bool,
    pub not_known: Vec<String>,
}

impl<'a> Elsewhere<'a> {
    pub fn read(
        gh: &'a Gh,
        root: &'a Path,
        number: u64,
        head: &'a str,
        base: Option<&Commit>,
    ) -> Elsewhere<'a> {
        let mut read = Elsewhere {
            gh,
            root,
            head,
            base: Vec::new(),
            own: None,
            others: Vec::new(),
            comes_from_another_repository: true,
            not_known: Vec::new(),
        };
        match base {
            Some(base) => read.base(&base.oid),
            None => read.not_known.push(String::from(
                "how the base stands, since its branch is gone",
            )),
        }
        if let Err(error) = read.others(number) {
            read.not_known.push(format!(
                "how other open pull requests stand: {}",
                one_line(&format!("{error:#}"))
            ));
        }
        read
    }

    fn base(&mut self, newest: &str) {
        self.base_at(Which::Newest, newest);
        match OwnCommits::read(self.gh, self.root, newest, self.head) {
            Ok(own) => {
                if own.began != newest {
                    self.base_at(Which::WhereTheBranchBegan, &own.began);
                }
                self.own = Some(own);
            }
            Err(error) => self.not_known.push(format!(
                "where the branch left its base: {}",
                one_line(&format!("{error:#}"))
            )),
        }
    }

    fn base_at(&mut self, which: Which, commit: &str) {
        self.base.push(CommitOfTheBase {
            which,
            commit: commit.to_owned(),
            checks: all_checks_on(self.gh, self.root, commit)
                .map_err(|error| one_line(&format!("{error:#}"))),
        });
    }

    fn others(&mut self, number: u64) -> anyhow::Result<()> {
        let of = format!("number={number}");
        let answer: OfRepository<OpenOnes> =
            asked(self.gh, self.root, ON_OTHERS, &["-F", &of], &[])?;
        self.comes_from_another_repository = answer.repository.pull_request.is_cross_repository;
        let since = self.gh.clock.now() - SignedDuration::from_hours(24 * DAYS_LOOKED_BACK);
        let open = answer.repository.pull_requests.nodes.into_iter().flatten();
        for mut other in open.filter(|other| other.number != number && other.updated_at >= since) {
            let tips = std::mem::take(&mut other.commits.nodes);
            let mut checks = List::unread();
            let rollup = tips
                .into_iter()
                .flatten()
                .next()
                .and_then(|tip| tip.commit.status_check_rollup);
            checks.takes(rollup.map(|rollup| rollup.contexts));
            if checks.is_unfinished() {
                self.not_known.push(format!(
                    "every check of pull request #{}, which has more than one page of them",
                    other.number
                ));
            }
            self.others.push((other, checks.items));
        }
        Ok(())
    }

    pub fn on_the_base(&self, here: &mut FailedHere<'_>) -> Vec<OnBase> {
        self.base
            .iter()
            .map(|at| OnBase {
                which: at.which,
                commit: at.commit.clone(),
                ran: match &at.checks {
                    Ok(checks) => ran_among(self.gh, self.root, here, checks),
                    Err(why) => Ran::NotRead { why: why.clone() },
                },
            })
            .collect()
    }

    pub fn on_others(&self, here: &mut FailedHere<'_>) -> OtherPullRequests {
        let mut found = OtherPullRequests::default();
        for (other, checks) in &self.others {
            let same: Vec<&Check> = latest_of(checks)
                .into_iter()
                .filter(|check| here.check.is_the_same_whatever_started_it(check))
                .collect();
            let ended = |outcome| same.iter().any(|check| Outcome::of(check) == outcome);
            if !ended(Outcome::Failed) {
                found.passed += usize::from(ended(Outcome::Passed));
            } else if found.failed.len() == COMPARED_PER_CHECK {
                found.failed_and_not_compared += 1;
            } else {
                let ran = ran_among(self.gh, self.root, here, checks);
                found.failed.push(OnPullRequest {
                    number: other.number,
                    pull_request_url: other.url.clone(),
                    ran: self.unless_it_holds_this_change(ran, other),
                });
            }
        }
        found
    }

    fn unless_it_holds_this_change(&self, ran: Ran, other: &Other) -> Ran {
        let Ran::FailedTheSame { url, failures } = ran else {
            return ran;
        };
        let holds = match &self.own {
            None => Err(anyhow::anyhow!(
                "where this branch left its base is not known"
            )),
            Some(own) => own.are_partly_in(self.gh, self.root, self.head, &other.head_ref_oid),
        };
        match holds {
            Ok(false) => Ran::FailedTheSame { url, failures },
            Ok(true) => Ran::HoldsThisChange { url },
            Err(error) => Ran::FailedNotCompared {
                url,
                why: format!(
                    "whether that branch holds commits of this one could not be told: {}",
                    one_line(&format!("{error:#}"))
                ),
            },
        }
    }
}

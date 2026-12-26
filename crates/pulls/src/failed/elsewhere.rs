use std::collections::HashSet;
use std::path::Path;

use anyhow::{Context, bail};
use failures::AllThatFailed;
use lane::{Gh, Trusted, failures_in_job};
use serde::{Deserialize, Serialize};
use wf::{SignedDuration, Timestamp};

use crate::failed::here::{ActionsJob, Links, Outcome, RunHere};
use crate::reading::{
    About, Check, Commit, List, MOST_PAGES, Nodes, OfRepository, Page, Read, asked, latest_of,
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

const ON_OTHERS: &str = "query=query ChecksOnOpenPullRequests($owner:String!,$name:String!,$number:Int!,$others:String){\
    repository(owner:$owner,name:$name){pullRequest(number:$number){isCrossRepository} \
    pullRequests(states:OPEN,first:30,after:$others,orderBy:{field:UPDATED_AT,direction:DESC}){totalCount pageInfo{hasNextPage endCursor} nodes{id number url updatedAt headRefOid \
    commits(last:1){nodes{commit{statusCheckRollup{contexts(first:100){totalCount pageInfo{hasNextPage endCursor} nodes{__typename \
    ...on CheckRun{id name status conclusion startedAt detailsUrl checkSuite{app{slug} workflowRun{event workflow{name}}}} \
    ...on StatusContext{id context state targetUrl}}}}}}}}}}}";

const HOW_MERGED: &str = "query=query HowItWasMerged($owner:String!,$name:String!,$number:Int!){\
    repository(owner:$owner,name:$name){pullRequest(number:$number){baseRefOid mergeCommit{oid}}}}";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HowMerged {
    base_ref_oid: String,
    merge_commit: Option<Commit>,
}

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
    id: String,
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
    pull_requests: Page<Other>,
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
    merged_as: Option<String>,
}

fn latest_shared(gh: &Gh, root: &Path, one: &str, other: &str) -> anyhow::Result<String> {
    let path = format!("repos/{{owner}}/{{repo}}/compare/{one}...{other}");
    let shared = gh.run(root, &["api", &path, "--jq", ".merge_base_commit.sha"])?;
    Ok(shared.trim().to_owned())
}

fn holds(gh: &Gh, root: &Path, commit: &str, other: &str) -> anyhow::Result<bool> {
    Ok(commit == other || latest_shared(gh, root, commit, other)? == commit)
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
            merged_as: None,
        })
    }

    fn are_partly_in(&self, gh: &Gh, root: &Path, own: &str, other: &str) -> anyhow::Result<bool> {
        if let Some(merge) = &self.merged_as
            && holds(gh, root, merge, other)?
        {
            return Ok(true);
        }
        let shared = latest_shared(gh, root, own, other)?;
        let is_own = shared == own || self.commits.contains(&shared);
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
    BeforeTheMerge,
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
            Which::BeforeTheMerge => format!("On {commit}, {base} as it was before the merge"),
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

type Failures = Result<AllThatFailed, String>;

pub struct FailedHere<'a> {
    pub check: &'a Check,
    pub last: Option<RunHere>,
    pub names_are_read: bool,
    read: Option<Failures>,
}

impl<'a> FailedHere<'a> {
    pub fn new(check: &'a Check, last: Option<&RunHere>, names_are_read: bool) -> FailedHere<'a> {
        FailedHere {
            check,
            last: last.cloned(),
            names_are_read,
            read: None,
        }
    }

    fn failures(&mut self, gh: &Gh, root: &Path) -> &Failures {
        let job = self.last.as_ref().and_then(|run| run.job);
        let timed_out = self.last.as_ref().is_some_and(|run| run.timed_out);
        self.read.get_or_insert_with(|| {
            let mut read = failures_of(gh, root, job, "here")?;
            if timed_out && read.not_finished.is_empty() {
                read.without_a_name += 1;
            }
            Ok(read)
        })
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
    let named = |all: &AllThatFailed| {
        let failed = all.failed.iter().map(|failure| one_line(&failure.name));
        let not_finished = all
            .not_finished
            .iter()
            .map(|test| format!("{} (never finished)", one_line(&test.name)));
        let mut names: Vec<String> = failed.chain(not_finished).collect();
        names.dedup();
        names_are_read.then_some(names)
    };
    let only_here = here.not_in(there);
    let has_a_name_only_here = !(only_here.failed.is_empty() && only_here.not_finished.is_empty());
    let not_all_named = |place: &str| Ran::FailedNotCompared {
        url: url.clone(),
        why: format!("the log {place} does not name everything that failed or never finished"),
    };
    match has_a_name_only_here {
        true if there.without_a_name > 0 => not_all_named("there"),
        true => Ran::FailedOtherwise {
            url,
            only_here: named(&only_here),
        },
        false if here.without_a_name > 0 => not_all_named("here"),
        false => Ran::FailedTheSame {
            url,
            failures: named(here),
        },
    }
}

fn ran_among(
    gh: &Gh,
    root: &Path,
    here: &mut FailedHere<'_>,
    checks: &[Check],
    links: Links<'_>,
) -> Ran {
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
        let url = links.to(check);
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
            url: links.to(passed),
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
    pull_request_url: &'a str,
    others: Vec<(Other, Vec<Check>)>,
    trusted: Option<Trusted>,
    pub comes_from_another_repository: bool,
    pub not_known: Vec<String>,
}

impl<'a> Elsewhere<'a> {
    pub fn read(gh: &'a Gh, root: &'a Path, pull_request: &'a Read) -> Elsewhere<'a> {
        let facts = &pull_request.facts;
        let mut read = Elsewhere {
            gh,
            root,
            head: &facts.head_ref_oid,
            base: Vec::new(),
            own: None,
            pull_request_url: &facts.url,
            others: Vec::new(),
            trusted: None,
            comes_from_another_repository: true,
            not_known: Vec::new(),
        };
        match &facts.base_ref {
            _ if pull_request.is_merged() => {
                if let Err(error) = read.base_before_the_merge(facts.number) {
                    read.not_known.push(format!(
                        "how the base stood before the merge: {}",
                        one_line(&format!("{error:#}"))
                    ));
                }
            }
            Some(base) => read.base(&base.target.oid),
            None => read.not_known.push(String::from(
                "how the base stands, since its branch is gone",
            )),
        }
        if let Err(error) = read.others(facts.number) {
            read.not_known.push(format!(
                "how all other open pull requests stand: {}",
                one_line(&format!("{error:#}"))
            ));
        }
        read
    }

    fn base(&mut self, newest: &str) {
        let own = OwnCommits::read(self.gh, self.root, newest, self.head);
        if own.as_ref().is_ok_and(|own| own.began == self.head) {
            self.not_known.push(String::from(
                "how the base stands without this change, since it holds the newest commit of this pull request",
            ));
            return;
        }
        self.base_at(Which::Newest, newest);
        match own {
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

    fn base_before_the_merge(&mut self, number: u64) -> anyhow::Result<()> {
        let of = format!("number={number}");
        let answer: About<HowMerged> = asked(self.gh, self.root, HOW_MERGED, &["-F", &of], &[])?;
        let HowMerged {
            base_ref_oid: before,
            merge_commit,
        } = answer.repository.pull_request;
        let merge = merge_commit
            .context("GitHub does not say as which commit it was merged")?
            .oid;
        let own = OwnCommits::read(self.gh, self.root, &before, self.head)?;
        if own.began == self.head || holds(self.gh, self.root, &merge, &before)? {
            bail!("{before}, which GitHub gives for it, holds this change already");
        }
        self.base_at(Which::BeforeTheMerge, &before);
        if own.began != before {
            self.base_at(Which::WhereTheBranchBegan, &own.began);
        }
        self.own = Some(OwnCommits {
            merged_as: Some(merge),
            ..own
        });
        Ok(())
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
        let since = self.gh.clock.now() - SignedDuration::from_hours(24 * DAYS_LOOKED_BACK);
        let is_past_them = |open: &List<Other>| {
            let oldest = open.items.last();
            oldest.is_some_and(|oldest| oldest.updated_at < since)
        };
        let mut open: List<Other> = List::unread();
        let mut read = Ok(());
        for _ in 0..MOST_PAGES {
            let cursors = [open.cursor("others")];
            let answer: OfRepository<OpenOnes> =
                match asked(self.gh, self.root, ON_OTHERS, &["-F", &of], &cursors) {
                    Ok(answer) => answer,
                    Err(error) => {
                        read = Err(error);
                        break;
                    }
                };
            self.comes_from_another_repository = answer.repository.pull_request.is_cross_repository;
            open.takes(Some(answer.repository.pull_requests));
            if is_past_them(&open) || !open.is_unfinished() {
                break;
            }
        }
        if read.is_ok() && !is_past_them(&open) {
            self.not_known.extend(open.cut(&format!(
                "other open pull requests of the last {DAYS_LOOKED_BACK} days"
            )));
        }
        let mut seen = HashSet::from([number]);
        let recent: Vec<Other> = open
            .items
            .into_iter()
            .filter(|other| other.updated_at >= since && seen.insert(other.number))
            .collect();
        let texts = recent.iter().map(|other| (other.number, other.id.as_str()));
        self.trusted = Some(self.gh.trusted_among(self.root, crate::NAME, texts)?);
        for mut other in recent {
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
        read
    }

    pub fn on_the_base(&self, here: &mut FailedHere<'_>) -> Vec<OnBase> {
        self.base
            .iter()
            .map(|at| OnBase {
                which: at.which,
                commit: at.commit.clone(),
                ran: match &at.checks {
                    Ok(checks) => ran_among(
                        self.gh,
                        self.root,
                        here,
                        checks,
                        Links {
                            pull_request_url: self.pull_request_url,
                            texts_are_read: true,
                        },
                    ),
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
                let links = Links {
                    pull_request_url: &other.url,
                    texts_are_read: self
                        .trusted
                        .as_ref()
                        .is_some_and(|trusted| trusted.text(&other.id)),
                };
                let ran = ran_among(self.gh, self.root, here, checks, links);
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

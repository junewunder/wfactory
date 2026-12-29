use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use jiff::SignedDuration;
use serde::{Deserialize, Serialize};
use tracker::{
    Cause, On, PULL_REQUEST_LANDED_STEP, PULL_REQUEST_STEP, PULL_REQUEST_SYNC_STEP, Probe,
    RequestedAction, Stands, UnitId,
};

use crate::base_commits::{BaseCommits, listed_under_each_file, of_the_merge_under_way};
use crate::being_checked::is_in_hand;
use crate::brings_back::lost_in;
use crate::check::{Check, Checked, Findings, RedAtBase, Verdict};
use crate::check_reports::ReportsAt;
use crate::clock::{Clock, SharedClock};
use crate::contribution::Contribution;
use crate::ending::EndedBy;
use crate::fence::closes_line;
use crate::fork::Head;
use crate::git::{Ran, Tool, ToolError, failed_running, ran_with_limit};
use crate::github::Backoff;
use crate::job_log::{FailedJob, in_the_logs};
use crate::labels_from::LabelsFrom;
use crate::latest_checks::{holding_a_landing, latest_of};
use crate::merge_ended::{MergeAsk, MergeEnded};
use crate::remarks_heard::{
    Hearing, REMARKS_QUIET_FOR, ToldRemark, forget_remarks_heard, heard_in_arg, more_may_follow,
    remarks_shown, remarks_told, unheard, without_wfs_mark, written_by_wf,
};
use crate::repair_note::{is_a_repair_note, shown_to_the_repair};
use crate::resolver::{CleanMerge, Resolver, mend_a_clean_merge, number_after_the_base};
use crate::review::{REVIEW_STEP, ReviewAsk, Reviewed};
use crate::session::{Ask, Candidate, Said, SessionRef};
use crate::stack_lander::{STACK_LANDER_STATUS, failed_onto};
use crate::wait_on::Wait;
use crate::words::{GITHUBS_NAME_FOR_A_DELETED_ACCOUNT, JobSaid, WordsFrom};
use crate::workspace::Workspace;
use crate::{Cx, Error, Landed, Outcome, Repo, Stop, unit_branch};

pub const PR_PROBE: &str = "pr";
pub const OWNER_PR_PROBE: &str = tracker::OWNER_PR_PROBE;
pub const STACK_LANDER_PR_PROBE: &str = "stack-lander-pr";
pub const DEFAULT_GH_PROGRAM: &str = "gh";
pub const DEFAULT_GH_LIMIT: Duration = Duration::from_secs(60);
pub const PUSH_ROUNDS: u32 = 3;
pub const UNDECIDED_MERGE_TRIES: u32 = 3;
const MERGE_BASE_LOOKS: u32 = 3;
const MERGE_BASE_PAUSE: SignedDuration = SignedDuration::from_secs(5);
pub const STALE_HEAD_PAUSE: SignedDuration = SignedDuration::from_secs(10);
pub const UNANSWERED_MERGE_PAUSE: SignedDuration = SignedDuration::from_secs(10);
pub const AFTER_REVIEW_TRIES: u32 = 3;
pub const AFTER_REVIEW_PAUSE: SignedDuration = SignedDuration::from_secs(10);
pub const LOG_TAIL_CHARS: usize = 8 * 1024;
pub const PR_FIELDS: &str = "number,url,state,mergeCommit,headRefName,headRefOid,mergeable,statusCheckRollup,reviewDecision,reviews,comments";
const ASKED_REVIEWERS_FIELDS: &str = "reviewRequests,author";
pub(crate) const AWAITS_A_REVIEW: &str = "waits for an approving review";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gh {
    pub program: PathBuf,
    pub token_command: Option<Vec<String>>,
    pub limit: Duration,
    pub backoff: Backoff,
    pub words_from: WordsFrom,
    pub labels_from: LabelsFrom,
    pub respect_assignees: bool,
    pub approval_for: Option<(crate::IssueRef, &'static str)>,
    pub about: Option<String>,
    pub factory: Option<String>,
    pub project: Option<String>,
    pub clock: SharedClock,
}

impl Gh {
    pub fn on(clock: impl Clock + Send + Sync + 'static) -> Gh {
        Gh {
            program: PathBuf::from(DEFAULT_GH_PROGRAM),
            token_command: None,
            limit: DEFAULT_GH_LIMIT,
            backoff: Backoff::default(),
            words_from: WordsFrom::default(),
            labels_from: LabelsFrom::default(),
            respect_assignees: false,
            approval_for: None,
            about: None,
            factory: None,
            project: None,
            clock: SharedClock::new(clock),
        }
    }

    pub fn impatient(&self) -> Gh {
        Gh {
            backoff: Backoff {
                patience: Duration::ZERO,
                ..self.backoff.clone()
            },
            ..self.clone()
        }
    }

    pub fn asking_about(
        &self,
        noun: &str,
        numbers: impl IntoIterator<Item = impl std::fmt::Display>,
    ) -> Gh {
        let words: Vec<String> = std::iter::once(noun.to_owned())
            .chain(numbers.into_iter().map(|number| number.to_string()))
            .collect();
        Gh {
            about: Some(words.join(" ")),
            ..self.clone()
        }
    }

    pub fn ran(&self, dir: &Path, args: &[&str]) -> Result<Ran, ToolError> {
        crate::github::ran(self, dir, args, &[])
    }

    pub(crate) fn ran_once(
        &self,
        dir: &Path,
        args: &[&str],
        extra: &[(&str, &str)],
    ) -> Result<Ran, ToolError> {
        let project = self.project_named(dir)?;
        let mut env = vec![("GH_PROMPT_DISABLED", "1"), ("GH_NO_UPDATE_NOTIFIER", "1")];
        env.extend_from_slice(extra);
        env.extend(project.as_deref().map(|project| ("GH_REPO", project)));
        if let Some(command) = &self.token_command {
            return self
                .with_token(dir, args, &env, command, |env| {
                    crate::git::ran_bytes(Tool::gh(&self.program), dir, args, self.limit, env, None)
                })
                .map(Ran::from);
        }
        let ran = ran_with_limit(Tool::gh(&self.program), dir, args, self.limit, &env)?;
        crate::gh_log::ran(dir, args, self.about.as_deref(), ran.code);
        Ok(ran)
    }

    pub fn run(&self, dir: &Path, args: &[&str]) -> Result<String, ToolError> {
        self.run_with_env(dir, args, &[])
    }

    pub(crate) fn run_with_env(
        &self,
        dir: &Path,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> Result<String, ToolError> {
        let ran = crate::github::ran(self, dir, args, env)?;
        if ran.code == Some(0) {
            Ok(ran.stdout.trim_end().to_owned())
        } else {
            Err(failed_running(Tool::gh(&self.program), dir, args, &ran))
        }
    }

    pub fn view(&self, dir: &Path, number: u64) -> Result<Viewed, Error> {
        let asking = self.asking_about("pr", [number]);
        let number = number.to_string();
        let shown = self.run(dir, &["pr", "view", &number, "--json", PR_FIELDS])?;
        let mut viewed: Viewed = serde_json::from_str(&shown).map_err(|error| Error::GhAnswer {
            asked: format!("pr view {number}"),
            answer: self.answer_in_an_error(&shown),
            why: error.to_string(),
        })?;
        let reviews = viewed.reviews.iter().map(|review| review.id.as_str());
        let comments = viewed.comments.iter().map(|comment| comment.id.as_str());
        let trusted = asking.trusted(dir, &reviews.chain(comments).collect::<Vec<_>>())?;
        viewed.reviews.retain(|review| trusted.comment(&review.id));
        viewed
            .comments
            .retain(|comment| trusted.comment(&comment.id));
        Ok(viewed)
    }

    fn asked_to_review(&self, dir: &Path, number: u64) -> Result<AskedReviewers, String> {
        let number = number.to_string();
        let args = ["pr", "view", &number, "--json", ASKED_REVIEWERS_FIELDS];
        let shown = self.run(dir, &args).map_err(|error| error.to_string())?;
        serde_json::from_str(&shown).map_err(|error| error.to_string())
    }

    fn viewer_teams(&self, dir: &Path) -> Result<Vec<String>, Error> {
        #[derive(Deserialize)]
        struct Team {
            organization: Author,
            slug: String,
        }

        let shown = self.run(dir, &["api", "user/teams?per_page=100", "--paginate"])?;
        let mut teams = Vec::new();
        for page in serde_json::Deserializer::from_str(&shown).into_iter::<Vec<Team>>() {
            for team in page? {
                teams.push(format!("{}/{}", team.organization.login, team.slug));
            }
        }
        if shown.trim().is_empty() {
            return Err(Error::GhAnswer {
                asked: String::from("api user/teams"),
                answer: shown,
                why: String::from("expected a list of teams"),
            });
        }
        Ok(teams)
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AskedReviewers {
    author: Option<Author>,
    review_requests: Vec<AskedReviewer>,
}

impl AskedReviewers {
    fn asks_directly(&self, login: &str) -> bool {
        self.review_requests.iter().any(|reviewer| {
            reviewer
                .login
                .as_deref()
                .is_some_and(|asked| asked.eq_ignore_ascii_case(login))
        })
    }

    fn asks_viewer(&self, gh: &Gh, dir: &Path, login: &str) -> Result<bool, Error> {
        if self
            .author
            .as_ref()
            .is_some_and(|author| author.login.eq_ignore_ascii_case(login))
        {
            return Ok(false);
        }
        if self.asks_directly(login) {
            return Ok(true);
        }
        let teams: Vec<_> = self
            .review_requests
            .iter()
            .filter_map(|request| request.slug.as_deref())
            .collect();
        if teams.is_empty() {
            return Ok(false);
        }
        let memberships = gh.viewer_teams(dir)?;
        let member = |name: &str| {
            memberships
                .iter()
                .any(|slug| slug.eq_ignore_ascii_case(name))
        };
        if teams.iter().any(|team| member(team)) {
            return Ok(true);
        }
        if memberships.is_empty() || teams.iter().all(|team| team.contains('/')) {
            return Ok(false);
        }
        let repository = crate::github_ask::repository_asked(gh, dir)?;
        let owner = repository.split('/').next().unwrap_or_default();
        Ok(teams.iter().any(|team| member(&format!("{owner}/{team}"))))
    }

    fn including_changes(mut self, viewed: &Viewed) -> Self {
        for login in viewed.still_ask_for_changes() {
            if !self.asks_directly(login) {
                self.review_requests.push(AskedReviewer {
                    login: Some(login.to_owned()),
                    slug: None,
                });
            }
        }
        self
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = self
            .review_requests
            .iter()
            .filter_map(|reviewer| reviewer.login.as_ref().or(reviewer.slug.as_ref()))
            .cloned()
            .collect();
        names.sort_by_key(|name| name.to_ascii_lowercase());
        names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        names
    }
}

#[derive(Deserialize)]
struct AskedReviewer {
    login: Option<String>,
    slug: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Merges {
    #[deprecated(note = "use Merges::Project")]
    #[serde(rename = "owner")]
    Owner,
    Factory,
    StackLander,
}

impl Merges {
    #[expect(
        deprecated,
        non_upper_case_globals,
        reason = "keep the original variant importable by factories that use Merges::Owner directly"
    )]
    pub const Project: Self = Self::Owner;

    fn when_opened(self) -> Merges {
        match self {
            Merges::StackLander => Merges::Factory,
            other => other,
        }
    }

    pub fn probe(self) -> &'static str {
        match self {
            Merges::Project => OWNER_PR_PROBE,
            Merges::Factory => PR_PROBE,
            Merges::StackLander => STACK_LANDER_PR_PROBE,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeMethod {
    #[default]
    Squash,
    Merge,
    Rebase,
}

impl MergeMethod {
    pub fn flag(self) -> &'static str {
        match self {
            MergeMethod::Squash => "--squash",
            MergeMethod::Merge => "--merge",
            MergeMethod::Rebase => "--rebase",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "base_moved", rename_all = "snake_case")]
pub enum BaseMoved {
    #[default]
    MergesAsChecked,
    Rechecks {
        times: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    pub title: String,
    pub body: String,
    pub merges: Merges,
    pub method: MergeMethod,
    pub fix: Ask,
    pub review: Option<ReviewAsk>,
    pub gate: Vec<Check>,
    pub after_review: Vec<Check>,
    pub rounds: u32,
    pub base_moved: BaseMoved,
    pub conflict_rounds: u32,
    pub resolvers: Vec<Resolver>,
    pub remarks_send_it_back: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixGate {
    pub checks: Vec<Check>,
    pub told_to_the_reviewer: Option<String>,
}

pub type GateOrWhyNone = Result<FixGate, String>;

#[derive(Clone)]
pub(crate) struct GatesFixes(Arc<ChoosesGate>);

type ChoosesGate = dyn Fn(&mut Cx<'_>, &Workspace, &Candidate, &SessionRef) -> Result<GateOrWhyNone, Stop>
    + Send
    + Sync;

impl PullRequest {
    fn has_checks(&self) -> bool {
        !self.gate.is_empty() || !self.after_review.is_empty()
    }
}

impl Contribution {
    fn credit(&self) -> String {
        format!(
            "Continues {} by @{} at `{}`.",
            self.url, self.author, self.head
        )
    }

    fn squash_body(&self) -> String {
        let trailers = self
            .co_authors
            .iter()
            .map(|author| format!("Co-authored-by: {author}"))
            .collect::<Vec<_>>()
            .join("\n");
        format!("{}\n\n{trailers}", self.credit())
    }

    fn tell_original(
        &self,
        gh: &Gh,
        repo: &Repo,
        commit: &str,
        pull_request: Option<u64>,
    ) -> Result<(), Error> {
        let gh = Gh {
            project: Some(repo.remote.clone()),
            ..gh.clone()
        };
        let original = gh.view(&repo.root, self.number)?;
        if original.number != self.number || !original.url.eq_ignore_ascii_case(&self.url) {
            return Err(Error::GhAnswer {
                asked: format!("pr view {}", self.number),
                answer: original.url,
                why: format!("expected the original pull request {}", self.url),
            });
        }
        let project = original
            .url
            .trim_end_matches(&format!("/pull/{}", self.number));
        let link = match pull_request {
            Some(number) => format!("{project}/pull/{number}"),
            None => format!("{project}/commit/{commit}"),
        };
        let body = written_by_wf(&format!(
            "Thank you for the contribution at `{}`. It landed in {link}.",
            self.head
        ));
        let number = self.number.to_string();
        if !original
            .comments
            .iter()
            .any(|comment| comment.body.trim_end() == body)
        {
            gh.run(&repo.root, &["pr", "comment", &number, "--body", &body])?;
        }
        if original.state.eq_ignore_ascii_case("OPEN") {
            gh.run(&repo.root, &["pr", "close", &number])?;
        }
        Ok(())
    }
}

pub(crate) fn close_original(
    store: &store::Store,
    unit: &tracker::Unit,
    gh: &Gh,
    repo: &Repo,
    commit: &str,
    pull_request: Option<u64>,
) {
    let Some(original) = Contribution::of(unit) else {
        return;
    };
    let _span = tracing::info_span!(
        "contribution",
        unit = unit.id.0,
        number = original.number,
        commit
    )
    .entered();
    let close = || -> Result<(), Error> {
        let git = crate::Git::limited_to(crate::DEFAULT_GIT_LIMIT);
        let project = crate::fork::repository_on(&git, &repo.root, &repo.remote)?;
        let branch = unit_branch(store, unit.id)?;
        let key = unit.key.as_deref().unwrap_or_default();
        if !project.eq_ignore_ascii_case(&original.repo)
            || branch != tracker::branch_from_key(key)
            || pull_request == Some(original.number)
        {
            return Err(Error::Worker(format!(
                "{} is not the original of branch {branch} in {project}",
                original.url
            )));
        }
        original.tell_original(gh, repo, commit, pull_request)
    };
    match close() {
        Ok(()) => tracing::info!(name: "contribution.closed", "contribution.closed"),
        Err(why) => {
            tracing::warn!(name: "contribution.not_closed", why = %why, url = original.url, "contribution.not_closed")
        }
    }
}

pub const BASE_SYNC_STEP: &str = "pull_request_base_sync";
pub const PULL_REQUEST_PUSH_STEP: &str = "pull_request_push";
pub const PULL_REQUEST_FINDINGS_STEP: &str = "pull_request_findings";
pub(crate) const PREVIOUS_REMOVAL_STEP: &str = "pull_request_previous_removal";
pub const PULL_REQUEST_MERGE_STEP: &str = "pull_request_merge";
const CONTRIBUTION_STEP: &str = "pull_request_contribution";
pub const MERGED_ALREADY_STEP: &str = "pull_request_merged_already";
pub const IN_A_STACK_STEP: &str = "pull_request_in_a_stack";

pub const CONFLICT_ROUNDS: u32 = 8;
pub const MOVED_BASE_ROUNDS: u32 = 8;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Viewed {
    pub number: u64,
    #[serde(default)]
    pub url: String,
    pub state: String,
    #[serde(default)]
    pub merge_commit: Option<Oid>,
    #[serde(default)]
    pub head_ref_name: String,
    #[serde(default)]
    pub head_ref_oid: String,
    #[serde(default)]
    pub mergeable: String,
    #[serde(default)]
    pub status_check_rollup: Vec<CheckState>,
    #[serde(default)]
    pub review_decision: Option<String>,
    #[serde(default)]
    pub reviews: Vec<Review>,
    #[serde(default)]
    pub comments: Vec<Comment>,
}

impl Viewed {
    pub(crate) fn awaits_a_review(&self) -> bool {
        self.review_decision
            .as_deref()
            .is_some_and(|decision| !decision.is_empty() && decision != "APPROVED")
    }

    fn still_ask_for_changes(&self) -> impl Iterator<Item = &str> {
        latest_opinions(&self.reviews)
            .filter(|review| review.asks_for_changes())
            .filter_map(Review::reviewer)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Oid {
    pub oid: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckState {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub context: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub conclusion: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub details_url: Option<String>,
    #[serde(default)]
    pub target_url: Option<String>,
    #[serde(default)]
    pub workflow_name: Option<String>,
    #[serde(default)]
    pub started_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Standing {
    Pending,
    Cancelled,
    NeedsApproval,
    Passed,
    Skipped,
    Failed,
}

impl CheckState {
    pub(crate) fn standing(&self) -> Standing {
        let word = |text: &Option<String>| text.as_deref().unwrap_or_default().to_uppercase();
        if let Some(state) = &self.state {
            return match state.to_uppercase().as_str() {
                "SUCCESS" => Standing::Passed,
                "FAILURE" | "ERROR" => Standing::Failed,
                _ => Standing::Pending,
            };
        }
        if word(&self.status) != "COMPLETED" {
            return Standing::Pending;
        }
        match word(&self.conclusion).as_str() {
            "SUCCESS" => Standing::Passed,
            "NEUTRAL" | "SKIPPED" => Standing::Skipped,
            "CANCELLED" => Standing::Cancelled,
            "ACTION_REQUIRED" => Standing::NeedsApproval,
            "STALE" => Standing::Pending,
            _ => Standing::Failed,
        }
    }

    pub(crate) fn named(&self) -> String {
        self.name
            .clone()
            .or_else(|| self.context.clone())
            .unwrap_or_else(|| String::from("a check"))
    }

    pub(crate) fn link(&self) -> Option<String> {
        self.details_url.clone().or_else(|| self.target_url.clone())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub author: Option<Author>,
    #[serde(default)]
    pub body: String,
    pub state: String,
    #[serde(default)]
    pub commit: Option<Oid>,
}

impl Review {
    fn reviewer(&self) -> Option<&str> {
        let login = self.author.as_ref()?.login.trim();
        (!login.is_empty() && !login.eq_ignore_ascii_case(GITHUBS_NAME_FOR_A_DELETED_ACCOUNT))
            .then_some(login)
    }

    fn asks_for_changes(&self) -> bool {
        self.state.eq_ignore_ascii_case("CHANGES_REQUESTED")
    }

    fn approves(&self) -> bool {
        self.state.eq_ignore_ascii_case("APPROVED")
    }
}

fn latest_opinions<'a>(
    reviews: impl IntoIterator<Item = &'a Review>,
) -> impl Iterator<Item = &'a Review> {
    let mut latest = BTreeMap::new();
    let mut anonymous = Vec::new();
    for review in reviews {
        if review.asks_for_changes()
            || review.approves()
            || review.state.eq_ignore_ascii_case("DISMISSED")
        {
            if let Some(login) = review.reviewer() {
                latest.insert(login.to_ascii_lowercase(), review);
            } else {
                anonymous.push(review);
            }
        }
    }
    latest.into_values().chain(anonymous)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Author {
    pub login: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Comment {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub author: Option<Author>,
    #[serde(default)]
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedCheck {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "pr", rename_all = "snake_case")]
pub enum PrSaid {
    Merged {
        commit: String,
    },
    Closed {
        comment: String,
    },
    Moved {
        head: String,
    },
    Conflicts {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        failed: Vec<FailedCheck>,
    },
    ChecksFailed {
        checks: Vec<FailedCheck>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        moved_base: Option<String>,
    },
    QueueEntry {
        commit: String,
        previous_removal: String,
    },
    QueueChecksFailed {
        commit: String,
        checks: Vec<FailedCheck>,
    },
    QueueRemoved {
        reason: String,
        retry_at: jiff::Timestamp,
    },
    ChangesRequested {
        reviews: Vec<String>,
    },
    Remarks {
        links: Vec<String>,
    },
    ChecksPassed,
    HoldsLostCommits,
}

impl PrSaid {
    const CONFLICTS_ALONE: PrSaid = PrSaid::Conflicts { failed: Vec::new() };

    pub(crate) fn failed_checks(&self) -> &[FailedCheck] {
        match self {
            PrSaid::ChecksFailed { checks, .. }
            | PrSaid::QueueChecksFailed { checks, .. }
            | PrSaid::Conflicts { failed: checks } => checks,
            _ => &[],
        }
    }

    fn fails_on_the_base(&self) -> bool {
        self.failed_checks()
            .iter()
            .any(|check| check.name == STACK_LANDER_STATUS)
    }

    fn moved_base(&self) -> Option<&str> {
        match self {
            PrSaid::ChecksFailed { moved_base, .. } => moved_base.as_deref(),
            _ => None,
        }
    }
}

fn by(author: Option<&Author>) -> String {
    author.map_or_else(|| String::from("someone"), |author| author.login.clone())
}

pub const MERGED_WITHOUT_COMMIT: &str =
    "GitHub reports the pull request merged but names no merge commit yet";

pub fn pr_said(viewed: &Viewed, head: &str, merges: Merges) -> Result<Option<PrSaid>, String> {
    if !viewed.state.eq_ignore_ascii_case("MERGED") {
        return Ok(said_of_open(viewed, head, merges));
    }
    let commit = viewed
        .merge_commit
        .as_ref()
        .map(|merged| merged.oid.clone())
        .filter(|oid| !oid.is_empty())
        .ok_or_else(|| String::from(MERGED_WITHOUT_COMMIT))?;
    Ok(Some(PrSaid::Merged { commit }))
}

pub(crate) fn said_of_open(viewed: &Viewed, head: &str, merges: Merges) -> Option<PrSaid> {
    if viewed.state.eq_ignore_ascii_case("CLOSED") {
        return Some(PrSaid::Closed {
            comment: viewed
                .comments
                .last()
                .map(|comment| format!("{}: {}", by(comment.author.as_ref()), comment.body))
                .unwrap_or_default(),
        });
    }
    if !viewed.head_ref_oid.is_empty() && viewed.head_ref_oid != head {
        return Some(PrSaid::Moved {
            head: viewed.head_ref_oid.clone(),
        });
    }
    if viewed.mergeable.eq_ignore_ascii_case("CONFLICTING") {
        return Some(PrSaid::Conflicts {
            failed: failed_checks_of(&viewed.status_check_rollup),
        });
    }
    let checks = latest_of(&viewed.status_check_rollup);
    let standings: Vec<Standing> = checks.iter().map(|check| check.standing()).collect();
    let all_ended = standings.iter().all(|standing| {
        matches!(
            standing,
            Standing::Passed | Standing::Skipped | Standing::Failed
        )
    });
    if all_ended && standings.contains(&Standing::Failed) {
        return Some(PrSaid::ChecksFailed {
            checks: failed_checks_of(&viewed.status_check_rollup),
            moved_base: None,
        });
    }
    let asked_for_changes = changes_asked_for(viewed, head);
    if !asked_for_changes.is_empty() {
        return Some(PrSaid::ChangesRequested {
            reviews: asked_for_changes,
        });
    }
    let all_passed = every_check_passed(&standings);
    let mergeable = viewed.mergeable.eq_ignore_ascii_case("MERGEABLE");
    let reviewed = !viewed.awaits_a_review();
    (merges == Merges::Factory && all_passed && mergeable && reviewed)
        .then_some(PrSaid::ChecksPassed)
}

pub(crate) fn every_check_passed(standings: &[Standing]) -> bool {
    standings.contains(&Standing::Passed)
        && standings
            .iter()
            .all(|standing| matches!(standing, Standing::Passed | Standing::Skipped))
}

fn failed_checks_of(checks: &[CheckState]) -> Vec<FailedCheck> {
    latest_of(checks)
        .into_iter()
        .filter(|check| check.standing() == Standing::Failed)
        .map(|check| FailedCheck {
            name: check.named(),
            link: check.link(),
        })
        .collect()
}

pub(crate) fn changes_asked_for(viewed: &Viewed, head: &str) -> Vec<String> {
    let on_head = viewed.reviews.iter().filter(|review| {
        review
            .commit
            .as_ref()
            .is_some_and(|commit| commit.oid == head)
    });
    let mut requests = Vec::new();
    let mut approvals = Vec::new();
    for review in latest_opinions(on_head) {
        let who = review.reviewer().unwrap_or("someone");
        if review.asks_for_changes() {
            requests.push(format!("{who}: {}", review.body));
        } else if review.approves() {
            approvals.push(format!("{who} approved"));
        }
    }
    if !requests.is_empty() {
        requests.extend(approvals);
    }
    requests
}

pub const PR_ARG_SHAPE: &str = "a pull request probe's argument is <number>@<head commit>/<asker>, such as 12@0123abc/t7.a2 for unit 7's second attempt, or <number>@<head commit> as written before attempts asked apart";

pub fn pr_arg(number: u64, head: &str, unit: UnitId, attempt: u32) -> String {
    format!("{number}@{head}/{}", pr_asker(unit, attempt))
}

pub fn pr_asker(unit: UnitId, attempt: u32) -> String {
    format!("t{unit}.a{attempt}")
}

pub fn unit_of_pr_arg(arg: &str) -> Option<UnitId> {
    let (_, asker) = arg.rsplit_once('/')?;
    let (unit, _) = asker.strip_prefix('t')?.split_once(".a")?;
    unit.parse().ok().map(UnitId)
}

pub fn parse_pr_arg(arg: &str) -> Result<(u64, &str), String> {
    let (number, head) = arg
        .split_once('@')
        .ok_or_else(|| format!("{arg:?}: {PR_ARG_SHAPE}"))?;
    let head = match head.split_once('/') {
        Some((head, asker)) if !asker.is_empty() => head,
        Some(_) => return Err(format!("{arg:?}: {PR_ARG_SHAPE}")),
        None => head,
    };
    let number = number
        .parse()
        .map_err(|_| format!("{arg:?}: {PR_ARG_SHAPE}"))?;
    if head.is_empty() {
        return Err(format!("{arg:?}: {PR_ARG_SHAPE}"));
    }
    Ok((number, head))
}

pub fn ask_github(
    gh: &Gh,
    repo: &Repo,
    arg: &str,
    merges: Merges,
) -> Result<tracker::Probing, String> {
    let (number, head) = parse_pr_arg(arg)?;
    let dir = &repo.root;
    let git = crate::git::Git::limited_to(gh.limit);
    let mut viewed = gh.view(dir, number).map_err(|error| error.to_string())?;
    let mut said = pr_said(&viewed, head, merges)?;
    let in_the_stack_landers_hand = matches!(said, Some(PrSaid::Conflicts { .. }))
        && merges == Merges::StackLander
        && is_in_hand(&git, dir, repo, head, gh.clock.now()).map_err(|error| error.to_string())?;
    if in_the_stack_landers_hand {
        viewed.mergeable.clear();
        said = pr_said(&viewed, head, merges)?;
    }
    if let Some(PrSaid::ChecksFailed { checks, moved_base }) = &mut said {
        *moved_base = moved_base_it_failed_on(gh, &git, repo, number, head, checks)
            .map_err(|error| error.to_string())?;
    }
    if said.is_none() {
        let lost = git
            .run(dir, &["fetch", "-q", &repo.remote])
            .and_then(|_| lost_in(&git, dir, repo, &viewed.head_ref_name, &[head], Vec::new()));
        said = lost
            .map_err(|error| error.to_string())?
            .map(|_| PrSaid::HoldsLostCommits);
    }
    let mut queue_wait = None;
    if merges == Merges::Project
        && viewed.state.eq_ignore_ascii_case("OPEN")
        && viewed.head_ref_oid == head
        && matches!(
            said,
            None | Some(PrSaid::Conflicts { .. } | PrSaid::ChecksFailed { .. })
        )
        && let Some(entry) = arg.split('.').find_map(|part| part.strip_prefix(QUEUE_ARG))
    {
        let queue = ask_merge_queue(gh, dir, number, head, entry, said.as_ref())
            .map_err(|error| error.to_string())?;
        match queue {
            tracker::Probing::NeedsAPerson { .. } => {
                let reviews = changes_asked_for(&viewed, head);
                said = (!reviews.is_empty()).then_some(PrSaid::ChangesRequested { reviews });
            }
            tracker::Probing::Met { .. } if said.is_some() => return Ok(queue),
            _ => {}
        }
        queue_wait = Some(queue);
    }
    if matches!(said, None | Some(PrSaid::ChecksPassed))
        && let Some(heard) = heard_in_arg(arg)
    {
        let unheard = unheard(gh, dir, number, &heard).map_err(|error| error.to_string())?;
        if more_may_follow(&unheard, gh.clock.now()) {
            return Ok(tracker::Probing::GoesOn {
                why: more_remarks_may_follow(number, unheard.len()),
            });
        }
        if !unheard.is_empty() {
            said = Some(PrSaid::Remarks {
                links: unheard.into_iter().map(|remark| remark.url).collect(),
            });
        }
    }
    match said {
        Some(PrSaid::Moved { head: reported }) if behind(&git, dir, &reported, head) => {
            Ok(tracker::Probing::GoesOn {
                why: still_reports_earlier_head(number, &reported, head),
            })
        }
        Some(said) => serde_json::to_string(&said)
            .map(|detail| tracker::Probing::Met { detail })
            .map_err(|error| error.to_string()),
        None if let Some(queue) = queue_wait => Ok(queue),
        None if in_the_stack_landers_hand => Ok(tracker::Probing::NotYet {
            why: format!(
                "GitHub says pull request #{number} conflicts, but the stack lander has it in hand: it is in a stack being checked, or the stack lander settles its conflict"
            ),
        }),
        None => waiting_at_github(gh, dir, &viewed, number, merges),
    }
}

fn waiting_at_github(
    gh: &Gh,
    dir: &Path,
    viewed: &Viewed,
    number: u64,
    merges: Merges,
) -> Result<tracker::Probing, String> {
    if merges == Merges::Project
        && let Some(why) =
            goes_on_at_github(gh, dir, viewed, number).map_err(|error| error.to_string())?
    {
        return Ok(tracker::Probing::GoesOn { why });
    }
    let standings: Vec<Standing> = latest_of(&viewed.status_check_rollup)
        .into_iter()
        .map(CheckState::standing)
        .collect();
    let held_check = standings
        .iter()
        .any(|standing| matches!(standing, Standing::Cancelled | Standing::NeedsApproval));
    let needs_person = merges == Merges::Project
        || (!standings.contains(&Standing::Pending)
            && viewed.mergeable.eq_ignore_ascii_case("MERGEABLE")
            && (held_check || (viewed.awaits_a_review() && every_check_passed(&standings))));
    let (why, reviewers) = if viewed.awaits_a_review() {
        let (asked, unread) = match gh.asked_to_review(dir, number) {
            Ok(asked) => (asked, None),
            Err(error) => (AskedReviewers::default(), Some(error)),
        };
        let asked = asked.including_changes(viewed);
        let names = asked.names();
        let why = awaited_review(viewed, number, &names, unread.as_deref(), merges);
        if needs_person && unread.is_some() {
            return Err(why);
        }
        (why, Some((asked, names)))
    } else {
        (not_yet(viewed, number, merges), None)
    };
    if !needs_person {
        return Ok(if standings.is_empty() {
            tracker::Probing::NothingReported { why }
        } else {
            tracker::Probing::NotYet { why }
        });
    }
    let asking = gh.asking_about("pr", [number]);
    let role = asking
        .signed_in_here(dir)
        .map_err(|error| format!("{why}. {error}"))?;
    if role.may == crate::May::Unknown {
        return Err(format!("{why}. {}", role.why));
    }
    let (action, why, people, you) = match reviewers {
        Some((asked, mut names)) => {
            if names.is_empty() {
                names.push(String::from("a reviewer"));
            }
            let you = role.may_approve()
                && asked
                    .asks_viewer(&asking, dir, &role.login)
                    .map_err(|error| {
                        format!(
                            "{why}. Could not read team membership for {}: {error}",
                            role.login
                        )
                    })?;
            (RequestedAction::Review, why, names, you)
        }
        None if held_check => (
            RequestedAction::RunChecks,
            why,
            vec![String::from("anyone who may run the checks")],
            role.may_merge(),
        ),
        None => {
            let who = "anyone who may merge";
            (
                RequestedAction::Merge,
                format!("pull request #{number} waits for a merge by {who}"),
                vec![String::from(who)],
                role.may_merge(),
            )
        }
    };
    Ok(tracker::Probing::WaitsFor {
        action,
        why,
        people,
        you,
    })
}

fn more_remarks_may_follow(number: u64, unheard: usize) -> String {
    let remarks = match unheard {
        1 => String::from("a new remark"),
        many => format!("{many} new remarks"),
    };
    format!(
        "pull request #{number} has {remarks}; a session gets all of them at once when none has followed for {REMARKS_QUIET_FOR:#}"
    )
}

const QUEUE_ARG: &str = "queue:";
const QUEUE_RETRY_PAUSE: SignedDuration = SignedDuration::from_secs(10);
const MERGE_QUEUE: &str =
    "query=query MergeQueueEntryForPullRequest($owner:String!,$name:String!,$number:Int!){
    repository(owner:$owner,name:$name){pullRequest(number:$number){
        state headRefOid isInMergeQueue autoMergeRequest{enabledAt} mergeQueueEntry{headCommit{oid}}
        timelineItems(last:1,itemTypes:[REMOVED_FROM_MERGE_QUEUE_EVENT]){
            nodes{... on RemovedFromMergeQueueEvent{id reason actor{login} beforeCommit{oid}}}
        }
    }}
}";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueueReading {
    state: String,
    head_ref_oid: String,
    is_in_merge_queue: bool,
    auto_merge_request: Option<serde::de::IgnoredAny>,
    merge_queue_entry: Option<QueueEntry>,
    timeline_items: Removals,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueueEntry {
    head_commit: Option<Oid>,
}

#[derive(Deserialize)]
struct Removals {
    nodes: Vec<Removal>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Removal {
    id: String,
    before_commit: Option<Oid>,
    reason: Option<String>,
    actor: Option<Author>,
}

impl QueueReading {
    fn removed_since(&self, previous: &str) -> Option<&Removal> {
        self.timeline_items
            .nodes
            .last()
            .filter(|event| event.id != previous)
    }
}

fn queue_reading(gh: &Gh, dir: &Path, number: u64) -> Result<QueueReading, Error> {
    let answer = gh.run(
        dir,
        &[
            "api",
            "graphql",
            "-f",
            MERGE_QUEUE,
            "-F",
            "owner={owner}",
            "-F",
            "name={repo}",
            "-F",
            &format!("number={number}"),
        ],
    )?;
    let unread = |error| {
        crate::github_ask::not_as_asked(gh, &format!("merge queue for #{number}"), &answer, &error)
    };
    let page: serde_json::Value = serde_json::from_str(&answer).map_err(unread)?;
    QueueReading::deserialize(&page["data"]["repository"]["pullRequest"]).map_err(unread)
}

fn ask_merge_queue(
    gh: &Gh,
    dir: &Path,
    number: u64,
    head: &str,
    entry: &str,
    repair: Option<&PrSaid>,
) -> Result<tracker::Probing, Error> {
    use tracker::Probing;
    let _span = tracing::info_span!("merge_queue", number, head).entered();
    let asking = gh.asking_about("pr", [number]);
    let reading = queue_reading(&asking, dir, number)?;
    if reading.state != "OPEN" || reading.head_ref_oid != head {
        return Ok(Probing::GoesOn {
            why: format!("pull request #{number} changed while reading the merge queue"),
        });
    }
    let met = |said: PrSaid| {
        Ok(Probing::Met {
            detail: serde_json::to_string(&said)?,
        })
    };
    let seen = entry.split_once(':');
    if let Some(current) = reading.merge_queue_entry {
        let commit = current.head_commit.map(|head| head.oid).unwrap_or_default();
        let previous = reading
            .timeline_items
            .nodes
            .last()
            .map_or("", |event| event.id.as_str());
        if seen.is_none_or(|(was, _)| !commit.is_empty() && was != commit) {
            return met(PrSaid::QueueEntry {
                commit,
                previous_removal: previous.to_owned(),
            });
        }
        return Ok(Probing::GoesOn {
            why: format!("pull request #{number} is in GitHub's merge queue"),
        });
    }
    let Some((commit, removed)) =
        seen.filter(|_| !reading.is_in_merge_queue)
            .and_then(|(commit, previous)| {
                reading.removed_since(previous).map(|event| (commit, event))
            })
    else {
        if !reading.is_in_merge_queue && seen.is_some_and(|(commit, _)| !commit.is_empty()) {
            return Ok(Probing::NotYet {
                why: format!(
                    "GitHub shows no removal of pull request #{number} from this merge queue entry yet"
                ),
            });
        }
        return Ok(Probing::GoesOn {
            why: format!(
                "waiting for GitHub to show the merge queue entry for pull request #{number}"
            ),
        });
    };
    let reason = removed.reason.as_deref().unwrap_or("UNKNOWN");
    match reason {
        "MANUAL" => Ok(Probing::NeedsAPerson {
            why: format!(
                "{} removed pull request #{number} from the merge queue",
                by(removed.actor.as_ref())
            ),
        }),
        "CI_FAILURE" | "CHECKS_FAILED" => {
            let commit = removed
                .before_commit
                .as_ref()
                .map_or(commit, |before| before.oid.as_str());
            let checks = if commit.is_empty() {
                Vec::new()
            } else {
                failed_checks_of(&asking.checks_of(dir, commit)?)
            };
            met(PrSaid::QueueChecksFailed {
                commit: commit.to_owned(),
                checks,
            })
        }
        _ if let Some(repair) = repair => met(repair.clone()),
        _ => met(PrSaid::QueueRemoved {
            reason: reason.to_owned(),
            retry_at: gh
                .clock
                .now()
                .saturating_add(QUEUE_RETRY_PAUSE)
                .map_err(|error| Error::Worker(error.to_string()))?,
        }),
    }
}

const IS_IN_THE_MERGE_QUEUE: &str = "query=query InMergeQueue($owner:String!,$name:String!,$number:Int!){repository(owner:$owner,name:$name){pullRequest(number:$number){isInMergeQueue}}}";

fn goes_on_at_github(
    gh: &Gh,
    dir: &Path,
    viewed: &Viewed,
    number: u64,
) -> Result<Option<String>, Error> {
    let running: Vec<String> = latest_of(&viewed.status_check_rollup)
        .into_iter()
        .filter(|check| check.standing() == Standing::Pending)
        .map(|check| check.named_with_what_it_waits_for())
        .collect();
    if !running.is_empty() {
        return Ok(Some(format!(
            "{}; these checks still run: {}",
            not_yet(viewed, number, Merges::Project),
            running.join(", ")
        )));
    }
    let queued = !viewed.awaits_a_review() && is_in_the_merge_queue(gh, dir, number)?;
    Ok(queued.then(|| {
        format!(
            "pull request #{number} is in GitHub's merge queue, and GitHub merges it once the queue's checks pass"
        )
    }))
}

fn is_in_the_merge_queue(gh: &Gh, dir: &Path, number: u64) -> Result<bool, Error> {
    let asked = gh.asking_about("pr", [number]).run(
        dir,
        &[
            "api",
            "graphql",
            "-f",
            IS_IN_THE_MERGE_QUEUE,
            "-F",
            "owner={owner}",
            "-F",
            "name={repo}",
            "-F",
            &format!("number={number}"),
            "--jq",
            ".data.repository.pullRequest.isInMergeQueue",
        ],
    );
    match asked.map_err(Error::from) {
        Ok(said) => Ok(said.trim() == "true"),
        Err(error) if may_be_read_later(&error) => Err(error),
        Err(error) => {
            tracing::warn!(
                name: "pull_request.merge_queue_unknown",
                number,
                error = %error,
                "pull_request.merge_queue_unknown"
            );
            Ok(false)
        }
    }
}

pub(crate) fn may_be_read_later(error: &Error) -> bool {
    error.says_nothing_about_the_work() || matches!(error, Error::SignedInUnknown { .. })
}

fn moved_base_it_failed_on(
    gh: &Gh,
    git: &crate::git::Git,
    repo: &Repo,
    number: u64,
    head: &str,
    checks: &[FailedCheck],
) -> Result<Option<String>, Error> {
    let [
        FailedCheck {
            name,
            link: Some(link),
        },
    ] = checks
    else {
        return Ok(None);
    };
    let Some(comment) = comment_of_link(link).filter(|_| name == STACK_LANDER_STATUS) else {
        return Ok(None);
    };
    let dir = &repo.root;
    let read = linked_comment(gh, dir, number, comment).and_then(|comment| {
        let Some(base) = failed_onto(&comment, head, &repo.branch) else {
            return Ok(None);
        };
        git.run(dir, &["fetch", "-q", &repo.remote])?;
        Ok((!is_ancestor(git, dir, base, head)?).then(|| base.to_owned()))
    });
    match read {
        Err(error) if !may_be_read_later(&error) => {
            tracing::warn!(
                name: "pull_request.failed_base_unknown",
                number,
                head,
                error = %error,
                "pull_request.failed_base_unknown"
            );
            Ok(None)
        }
        read => read,
    }
}

pub(crate) fn behind(git: &crate::git::Git, dir: &Path, reported: &str, pushed: &str) -> bool {
    is_ancestor(git, dir, reported, pushed).unwrap_or_else(|error| {
        tracing::warn!(
            name: "pull_request.head_ancestry_unknown",
            reported,
            pushed,
            dir = %dir.display(),
            error = %error,
            "pull_request.head_ancestry_unknown"
        );
        false
    })
}

pub fn still_reports_earlier_head(number: u64, reported: &str, pushed: &str) -> String {
    format!(
        "GitHub still reports {reported}, an earlier commit than {pushed}, as the head of pull request #{number}; the lane asks again until GitHub reports the head it pushed"
    )
}

fn awaited_review(
    viewed: &Viewed,
    number: u64,
    names: &[String],
    unread: Option<&str>,
    merges: Merges,
) -> String {
    let whose = match (names.is_empty(), unread) {
        (false, None) => format!(" by {}", names.join(", ")),
        (false, Some(why)) => format!(
            " by {}, and by whom else could not be read: {why}",
            names.join(", ")
        ),
        (true, None) => String::from(", and GitHub names nobody who is asked for one"),
        (true, Some(why)) => format!(", and whose could not be read: {why}"),
    };
    let waits = format!("pull request #{number} {AWAITS_A_REVIEW}{whose}");
    let standings: Vec<Standing> = latest_of(&viewed.status_check_rollup)
        .into_iter()
        .map(CheckState::standing)
        .collect();
    let all_passed = every_check_passed(&standings);
    if all_passed {
        return waits;
    }
    format!("{waits}; {}", not_yet(viewed, number, merges))
}

pub(crate) fn not_yet(viewed: &Viewed, number: u64, merges: Merges) -> String {
    let checks = latest_of(&viewed.status_check_rollup);
    let (once_one_passes, once_all_pass) = match merges {
        Merges::Project => {
            let need_a_person: Vec<String> = checks
                .iter()
                .filter(|check| {
                    matches!(
                        check.standing(),
                        Standing::Cancelled | Standing::NeedsApproval
                    )
                })
                .map(|check| check.named_with_what_it_waits_for())
                .collect();
            let open = format!("pull request #{number} is open and not merged yet");
            return match need_a_person.is_empty() {
                true => open,
                false => format!(
                    "{open}; these checks have not passed: {}",
                    need_a_person.join(", ")
                ),
            };
        }
        Merges::Factory => (
            "the factory merges once one passes",
            "the factory merges once all pass",
        ),
        Merges::StackLander => (
            "the stack lander takes it once the gate's status passes",
            match holding_a_landing(&viewed.status_check_rollup).is_empty() {
                true => "the stack lander takes it once the gate's status passes",
                false => "the stack lander takes it once these and the gate's status pass",
            },
        ),
    };
    if checks.is_empty() {
        return format!("no check has reported on pull request #{number}; {once_one_passes}");
    }
    if checks
        .iter()
        .all(|check| check.standing() == Standing::Skipped)
    {
        let skipped: Vec<_> = checks.iter().map(|check| check.named()).collect();
        return format!(
            "all checks on pull request #{number} were skipped or neutral: {}; the factory needs at least one passing check",
            skipped.join(", ")
        );
    }
    let not_passed: Vec<String> = checks
        .iter()
        .filter(|check| {
            matches!(
                check.standing(),
                Standing::Pending | Standing::Cancelled | Standing::NeedsApproval
            )
        })
        .map(|check| check.named_with_what_it_waits_for())
        .collect();
    if !not_passed.is_empty() {
        return format!(
            "checks on pull request #{number} have not passed yet: {}; {once_all_pass}",
            not_passed.join(", ")
        );
    }
    if merges == Merges::StackLander {
        return format!("pull request #{number} waits for the stack lander to land it");
    }
    format!(
        "GitHub has not said pull request #{number} merges cleanly yet (mergeable: {}); the factory merges once it does",
        if viewed.mergeable.is_empty() {
            "unknown"
        } else {
            viewed.mergeable.as_str()
        }
    )
}

pub fn pull_request_probes(gh: &Gh, repo: &Repo, every: SignedDuration) -> Vec<Probe> {
    [Merges::Factory, Merges::Project, Merges::StackLander]
        .into_iter()
        .map(|merges| {
            let gh = gh.impatient();
            let repo = repo.clone();
            Probe::new(merges.probe(), every, move |arg| {
                ask_github(&gh, &repo, arg, merges)
            })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opened {
    pub number: u64,
    pub url: String,
    pub head: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redo: Option<String>,
}

#[derive(Serialize)]
struct OpenInput<'a> {
    commit: &'a str,
    branch: &'a str,
    base: &'a str,
    title: &'a str,
    merges: Merges,
}

#[derive(Serialize)]
struct NumberedInput<'a> {
    number: u64,
    head: &'a str,
}

#[derive(Serialize)]
struct FindingsInput<'a> {
    number: u64,
    head: &'a str,
    said: &'a PrSaid,
}

#[derive(Serialize)]
struct MergeInput<'a> {
    number: u64,
    head: &'a str,
    method: MergeMethod,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "merge", rename_all = "snake_case")]
enum MergeStepEnded {
    CheckContribution,
    RemarkUnheard,
    #[serde(untagged)]
    Asked(MergeEnded),
}

#[derive(Serialize)]
struct LandedInput<'a> {
    number: u64,
    commit: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergedFiles {
    SameAsGated,
    DifferentFromGated,
    Unknown,
}

impl MergedFiles {
    pub fn name(self) -> &'static str {
        match self {
            MergedFiles::SameAsGated => "same_as_gated",
            MergedFiles::DifferentFromGated => "different_from_gated",
            MergedFiles::Unknown => "unknown",
        }
    }

    fn compared(
        git: &crate::git::Git,
        dir: &Path,
        merge: &str,
        gated: Option<&str>,
    ) -> MergedFiles {
        let tree_of = |commit: &str| {
            let tree = format!("{commit}^{{tree}}");
            git.run(dir, &["rev-parse", "--verify", "--end-of-options", &tree])
        };
        let Some(gated) = gated else {
            tracing::warn!(
                name: "pull_request.merged_files_unknown",
                merge,
                error = "no gate passed on any head of the pull request",
                "pull_request.merged_files_unknown"
            );
            return MergedFiles::Unknown;
        };
        match tree_of(merge).and_then(|merged| Ok(merged == tree_of(gated)?)) {
            Ok(true) => MergedFiles::SameAsGated,
            Ok(false) => MergedFiles::DifferentFromGated,
            Err(error) => {
                tracing::warn!(
                    name: "pull_request.merged_files_unknown",
                    merge,
                    gated,
                    error = %error,
                    "pull_request.merged_files_unknown"
                );
                MergedFiles::Unknown
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum LandedResult {
    Compared { commit: String, files: MergedFiles },
    BeforeFilesWereCompared(String),
}

impl From<LandedResult> for (String, MergedFiles) {
    fn from(result: LandedResult) -> (String, MergedFiles) {
        match result {
            LandedResult::Compared { commit, files } => (commit, files),
            LandedResult::BeforeFilesWereCompared(commit) => (commit, MergedFiles::Unknown),
        }
    }
}

#[derive(Serialize)]
struct SyncInput<'a> {
    number: u64,
    head: &'a str,
    merge_base_branch: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Synced {
    pub(crate) head: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) conflicted: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) base: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) base_commits: Vec<BaseCommits>,
}

impl Synced {
    fn at(head: String) -> Synced {
        Synced {
            head,
            conflicted: Vec::new(),
            base: None,
            base_commits: Vec::new(),
        }
    }
}

#[derive(Serialize)]
struct RedAtBaseInput<'a> {
    number: u64,
    head: &'a str,
    red_at_base: &'a [RedAtBase],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Commented {
    number: u64,
}

pub const PULL_REQUEST_COMMENT_STEP: &str = "pull_request_comment";
pub const RED_AT_BASE_COMMENT: &str = "The harness's gate passed this head although a check fails on it, because the check fails at the base branch too:";

enum Gated {
    Fails(String),
    HandsBack { by: EndedBy, why: String },
}

#[derive(Clone, Copy)]
enum Gating {
    Reviewed,
    Fix,
    PushedHead,
    BaseMergedIn,
}

impl Gating {
    fn fails(self, commit: &str, failed: &Findings) -> Gated {
        let subject = match self {
            Gating::Reviewed => format!("The reviewed commit {commit}"),
            Gating::Fix => String::from("The fix"),
            Gating::PushedHead => format!("The head the harness pushed, {commit},"),
            Gating::BaseMergedIn => {
                format!("The pull request with the base merged in and nothing else, {commit},")
            }
        };
        Gated::Fails(format!(
            "{subject} fails the check {} ({}):\n{}",
            failed.check,
            failed.why,
            failed.output()
        ))
    }

    fn no_verdict(self, commit: &str, check: &str, why: &str) -> Gated {
        let subject = match self {
            Gating::Reviewed => format!("the reviewed commit {commit}"),
            Gating::Fix => String::from("the fix"),
            Gating::PushedHead => format!("the head the harness pushed, {commit}"),
            Gating::BaseMergedIn => {
                format!("the pull request with the base merged in and nothing else, {commit}")
            }
        };
        Gated::HandsBack {
            by: EndedBy::NoCheckVerdict,
            why: format!("the check {check} gave no verdict on {subject}: {why}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "pushed", rename_all = "snake_case")]
enum Pushed {
    To { head: String },
    Conflicts { ours: String },
}

pub const FIX_HEADING: &str = "## What the pull request needs";
pub const CONFLICT_FINDINGS: &str = "The pull request's branch conflicts with the branch it lands on. The harness started merging that branch in, and these files hold conflict markers: resolve each one, keeping what both sides meant.";
pub const STACK_FINDINGS: &str = "The stack lander merged this pull request onto the branch it lands on, and the gate failed on the two together. The harness merged that branch in, so the work tree now holds both: fix what fails there.";
pub const FAILED_BEFORE_FINDINGS: &str = "An earlier head of this pull request failed the check below, and no later head has passed what failed there:";
pub const PUSH_CONFLICT_FINDINGS: &str = "While the last fix was made, commits were pushed to the pull request's branch that conflict with it. The work tree now holds the branch as pushed; make the fix again on top of it. The fix that conflicted is commit";
pub const REFUSED_FIX_FINDINGS: &str = "A review refused an earlier fix, so the harness has not pushed it. The work tree holds that fix and every change made to it since: correct it there. The review's findings:";

impl Cx<'_> {
    pub fn gate_fixes_with(
        &mut self,
        choose: impl Fn(&mut Cx<'_>, &Workspace, &Candidate, &SessionRef) -> Result<GateOrWhyNone, Stop>
        + Send
        + Sync
        + 'static,
    ) {
        self.gates_fixes = Some(GatesFixes(Arc::new(choose)));
    }

    pub fn limit_moved_base_rounds(&mut self, rounds: u32) {
        self.moved_base_rounds = rounds;
    }

    fn gate_of_the_fix(
        &mut self,
        workspace: &Workspace,
        candidate: &Candidate,
        session: &SessionRef,
        before: &[Check],
    ) -> Result<GateOrWhyNone, Stop> {
        match self.gates_fixes.clone() {
            Some(GatesFixes(choose)) => choose(self, workspace, candidate, session),
            None => Ok(Ok(FixGate {
                checks: before.to_vec(),
                told_to_the_reviewer: None,
            })),
        }
    }

    pub fn land_by_pull_request(
        &mut self,
        workspace: &Workspace,
        checked: Checked,
        pull_request: &PullRequest,
    ) -> Result<Outcome, Stop> {
        if self.scopes.is_some() && self.fence == crate::Fence::Claim {
            return Err(Error::LandsThroughItsScope {
                called: "cx.land_by_pull_request",
            }
            .into());
        }
        let left_to_the_project = self.repo.fork.is_some().then(|| PullRequest {
            merges: Merges::Project,
            ..pull_request.clone()
        });
        let pull_request = left_to_the_project.as_ref().unwrap_or(pull_request);
        let branch = self.pull_request_branch()?;
        let mut hearing = self.hears_remarks(
            &branch,
            pull_request.remarks_send_it_back,
            pull_request.merges == Merges::StackLander,
        )?;
        let input = OpenInput {
            commit: checked.commit(),
            branch: &branch,
            base: &self.repo.branch,
            title: &pull_request.title,
            merges: pull_request.merges.when_opened(),
        };
        let opened: Opened = self.step(PULL_REQUEST_STEP, &input, |cx, in_flight| {
            let opened = cx.open_pull_request(workspace, pull_request, in_flight.resuming)?;
            if hearing.is_none() && pull_request.merges == Merges::StackLander {
                forget_remarks_heard(&cx.git(), cx.repo, &branch).map_err(Error::from)?;
            }
            Ok(opened)
        })?;
        tracing::info!(
            name: "pull_request.opened",
            unit = self.unit.id.0,
            attempt = self.attempt,
            number = opened.number,
            url = opened.url,
            "pull_request.opened"
        );
        if opened.redo.is_none() && opened.head == checked.commit() {
            self.say_red_at_base(workspace, &opened, &opened.head, checked.red_at_base())?;
        }
        let mut head = opened.head.clone();
        let mut gated = (!checked.checks().is_empty()).then(|| checked.commit().to_owned());
        let mut queued = None;
        let mut fixes = 0;
        let mut rounds = pull_request.rounds;
        let mut conflicts = 0;
        let mut moved_bases = 0;
        let mut undecided = 0;
        let mut retried_queue = false;
        let mut rechecks = 0;
        let mut again = 0;
        let mut refused: Option<RefusedFix> = None;
        let mut unpushed_fix: Option<String> = None;
        let mut failed_fix: Option<FailedFix> = None;
        let mut failed_gate: Option<String> = None;
        let mut more_than_the_gate_stands_against: Option<String> = None;
        let mut gate = pull_request.gate.clone();
        let mut let_through_by: Option<Vec<Check>> = None;
        let mut findings: Option<Fix> = opened.redo.as_deref().map(Fix::made_again);
        let mut contributed = None;
        let mut ungated =
            (opened.redo.is_none() && opened.head != checked.commit()).then(|| opened.head.clone());
        loop {
            if findings.is_none()
                && contributed.as_ref() == Some(&head)
                && self.can_sync_contribution()?
            {
                let number = opened.number;
                let synced = self.step(
                    CONTRIBUTION_STEP,
                    &NumberedInput {
                        number,
                        head: &head,
                    },
                    |cx, _| {
                        let viewed = cx.settings.gh.view(&cx.repo.root, number)?;
                        if !viewed.state.eq_ignore_ascii_case("OPEN") {
                            return Ok(None);
                        }
                        Ok(Some(cx.sync(workspace, false, &[])?.head))
                    },
                )?;
                if let Some(synced) = synced {
                    head = synced;
                    contributed = None;
                    gate.clone_from(&pull_request.gate);
                    ungated = Some(head.clone());
                }
            }
            if findings.is_none()
                && let Some(pushed) = ungated.take()
            {
                if let Some(commit) = self.merged_already(&opened, &pushed)? {
                    return self.landed(&opened, &commit, gated.as_deref(), hearing.as_ref());
                }
                let gate =
                    self.with_what_failed(workspace, &Candidate::of(pushed.clone()), &gate)?;
                let gating = Gating::PushedHead;
                match self.gate_pushed(workspace, &pushed, pull_request, &gate, gating)? {
                    Ok(red_at_base) => {
                        if pull_request.has_checks() {
                            gated = Some(pushed.clone());
                        }
                        self.say_red_at_base(workspace, &opened, &pushed, &red_at_base)?;
                    }
                    Err(Gated::Fails(found)) => {
                        findings = Some(Fix::Findings(found));
                        failed_gate = Some(pushed);
                    }
                    Err(Gated::HandsBack { by, why }) => return Ok(self.hand_back(by, why)),
                }
            }
            let merges = if queued.is_some() {
                Merges::Project
            } else {
                pull_request.merges
            };
            let said = match findings.take() {
                Some(found) => found,
                None => match self.wait_on_pull_request(
                    &opened,
                    &head,
                    merges,
                    again,
                    hearing.as_ref(),
                    queued.as_deref(),
                )? {
                    PrSaid::Conflicts { .. } if self.in_a_stack(&opened, &head, merges)? => {
                        again += 1;
                        continue;
                    }
                    PrSaid::Merged { commit } => {
                        return self.landed(&opened, &commit, gated.as_deref(), hearing.as_ref());
                    }
                    PrSaid::Closed { comment } => {
                        let its_claim_forgets_them =
                            tracker::fence_of(self.store.sql()?, self.unit.id)
                                .map_err(Error::from)?
                                .is_some();
                        if let Some(hearing) = hearing.filter(|_| !its_claim_forgets_them) {
                            self.hears_no_more_remarks(&hearing);
                        }
                        return Ok(self
                            .endings
                            .aside(EndedBy::PullRequestClosed, closed_note(&opened, &comment)));
                    }
                    PrSaid::Moved { head: moved } => {
                        queued = None;
                        contributed = (pull_request.merges == Merges::Factory
                            && pull_request.has_checks())
                        .then(|| moved.clone());
                        head = moved;
                        continue;
                    }
                    PrSaid::QueueRemoved { reason, retry_at } => {
                        if retried_queue || fixes == rounds {
                            let why = format!(
                                "GitHub removed pull request {} from the merge queue ({reason}). The unit has no queue retries left.",
                                opened.url
                            );
                            return Ok(self.hand_back(EndedBy::MergeRefused, why));
                        }
                        self.wait_on(Wait::on([On::Time(retry_at)]))?;
                        fixes += 1;
                        retried_queue = true;
                        again += 1;
                        queued = None;
                        continue;
                    }
                    PrSaid::ChecksPassed => match self.base_before_merge(
                        workspace,
                        &opened,
                        &head,
                        match self.base_moved_by_the_journal(pull_request)? {
                            Some(base_moved) => base_moved,
                            None => continue,
                        },
                        &pull_request.resolvers,
                    )? {
                        BaseSeen::MergedAlready { commit } => {
                            return self.landed(
                                &opened,
                                &commit,
                                gated.as_deref(),
                                hearing.as_ref(),
                            );
                        }
                        BaseSeen::Conflicts => Fix::Said(PrSaid::CONFLICTS_ALONE),
                        BaseSeen::MergedIn { merged } => {
                            if let BaseMoved::Rechecks { times } = pull_request.base_moved
                                && pull_request.merges != Merges::StackLander
                                && rechecks == times
                            {
                                return Ok(self.give_up(
                                    Cause::BaseKeptMoving,
                                    base_kept_moving(&opened.url, &self.repo.branch, rechecks),
                                ));
                            }
                            rechecks += 1;
                            head = self.push_fix(
                                workspace,
                                &opened,
                                &merged,
                                &pull_request.resolvers,
                                &mut findings,
                            )?;
                            ungated = Some(head.clone());
                            queued = None;
                            continue;
                        }
                        BaseSeen::Contained
                            if pull_request.merges == Merges::StackLander
                                && !matches!(
                                    self.next_step_kind()?.as_deref(),
                                    Some(PREVIOUS_REMOVAL_STEP | PULL_REQUEST_MERGE_STEP)
                                ) =>
                        {
                            continue;
                        }
                        BaseSeen::Contained => {
                            if contributed.as_ref() == Some(&head)
                                && self.can_sync_contribution()?
                            {
                                continue;
                            }
                            let previous_removal =
                                self.previous_removal(&opened, &head, pull_request.merges)?;
                            if contributed.as_ref() == Some(&head)
                                && self.can_sync_contribution()?
                            {
                                continue;
                            }
                            let ended = match self.merge(
                                &opened,
                                &head,
                                pull_request,
                                contributed.as_ref() == Some(&head),
                                hearing.as_ref(),
                                &previous_removal,
                            )? {
                                MergeStepEnded::Asked(ended) => ended,
                                MergeStepEnded::CheckContribution => continue,
                                MergeStepEnded::RemarkUnheard => {
                                    again += 1;
                                    continue;
                                }
                            };
                            match ended {
                                MergeEnded::Merged { commit } => {
                                    return self.landed(
                                        &opened,
                                        &commit,
                                        gated.as_deref(),
                                        hearing.as_ref(),
                                    );
                                }
                                MergeEnded::Moved { head: moved } => {
                                    contributed = (pull_request.merges == Merges::Factory
                                        && pull_request.has_checks())
                                    .then(|| moved.clone());
                                    head = moved;
                                    continue;
                                }
                                MergeEnded::Queued => {
                                    queued =
                                        (merges == Merges::Factory).then_some(previous_removal);
                                    continue;
                                }
                                MergeEnded::Conflicts => Fix::Said(PrSaid::CONFLICTS_ALONE),
                                MergeEnded::Undecided { why } => {
                                    undecided += 1;
                                    if undecided == UNDECIDED_MERGE_TRIES {
                                        if let Some(why) = crate::outage::unanswered_in(&why) {
                                            return Err(Error::Unanswered {
                                                asked: format!("gh pr merge {}", opened.number),
                                                why,
                                            }
                                            .into());
                                        }
                                        let why = format!(
                                            "GitHub refused to merge pull request {} {undecided} times while it had not decided whether the pull request can merge: {why}",
                                            opened.url
                                        );
                                        return Ok(self.cant(EndedBy::MergeUndecided, why));
                                    }
                                    continue;
                                }
                                MergeEnded::AwaitsAReview => {
                                    again += 1;
                                    continue;
                                }
                                MergeEnded::Refused { why } => {
                                    let why = format!(
                                        "GitHub refused to merge pull request {}: {why}",
                                        opened.url
                                    );
                                    return Ok(self.cant(EndedBy::MergeRefused, why));
                                }
                            }
                        }
                    },
                    said => Fix::Said(said),
                },
            };
            if let Some(commit) = self.merged_already(&opened, &head)? {
                return self.landed(&opened, &commit, gated.as_deref(), hearing.as_ref());
            }
            if matches!(said, Fix::Said(PrSaid::HoldsLostCommits)) {
                self.refuse_if_the_pull_request_brings_back(workspace, &head, None)?;
                let why = format!(
                    "pull request {} held commits {} dropped when wf looked, and no longer does or was let through since: the next attempt waits on it afresh",
                    opened.url, self.repo.branch
                );
                return Ok(self.hand_back(Cause::brings_back(), why));
            }
            let mut remarks = Vec::new();
            if let (Some(hearing), Fix::Said(_)) = (&mut hearing, &said) {
                remarks = self.reads_remarks(opened.number, &head, hearing)?;
            }
            let only_remarks_ask = matches!(said, Fix::Said(PrSaid::Remarks { .. }));
            if only_remarks_ask && remarks.is_empty() {
                again += 1;
                continue;
            }
            let conflicts_with_the_base = matches!(said, Fix::Said(PrSaid::Conflicts { .. }));
            let fails_on_the_base = matches!(&said, Fix::Said(said) if said.fails_on_the_base());
            let queue_failed = matches!(said, Fix::Said(PrSaid::QueueChecksFailed { .. }));
            let merge_base_branch = conflicts_with_the_base || fails_on_the_base || queue_failed;
            if conflicts_with_the_base {
                if conflicts == pull_request.conflict_rounds {
                    if let Fix::Said(said) = &said {
                        self.keep_what_failed(workspace, &opened, &head, said, &remarks)?;
                    }
                    self.refuse_if_the_pull_request_brings_back(workspace, &head, None)?;
                    return Ok(self.give_up(
                        Cause::ConflictRounds,
                        format!(
                            "pull request {} still conflicts with {} after merging it in {conflicts} times: the base branch keeps moving into the same files, so land what conflicts with it first",
                            opened.url, self.repo.branch
                        ),
                    ));
                }
                conflicts += 1;
            } else if let Fix::Said(said) = &said
                && let Some(base) = said.moved_base()
            {
                if moved_bases == self.moved_base_rounds {
                    self.refuse_if_the_pull_request_brings_back(workspace, &head, None)?;
                    let found = self.findings(workspace, &opened, &head, said, &remarks)?;
                    return Ok(self.give_up(
                        Cause::MovedBaseRounds,
                        failed_on_each_moved_base(
                            &opened.url,
                            &self.repo.branch,
                            moved_bases,
                            &found,
                        ),
                    ));
                }
                moved_bases += 1;
                tracing::info!(
                    name: "pull_request.failed_on_a_moved_base",
                    unit = self.unit.id.0,
                    attempt = self.attempt,
                    number = opened.number,
                    head,
                    base,
                    round = moved_bases,
                    "pull_request.failed_on_a_moved_base"
                );
            } else {
                if fixes == rounds {
                    if let Fix::Said(said) = &said {
                        self.keep_what_failed(workspace, &opened, &head, said, &remarks)?;
                    }
                    self.refuse_if_the_pull_request_brings_back(
                        workspace,
                        &head,
                        unpushed_fix.as_deref(),
                    )?;
                    return Ok(self.give_up(
                        Cause::FixRounds,
                        format!(
                            "pull request {} still needs fixing after {fixes} rounds{}",
                            opened.url,
                            refused
                                .as_ref()
                                .map(RefusedFix::left_unpushed)
                                .unwrap_or_default()
                        ),
                    ));
                }
                fixes += 1;
            }
            contributed = None;
            let gate_failed_on = failed_gate.take();
            let failed_fix_in_the_tree = match failed_fix.take() {
                Some(failed) if !self.journal_starts_over_from_the_branch()? => Some(failed),
                _ => None,
            };
            let synced = match (&refused, &failed_fix_in_the_tree) {
                (Some(refused), _) => Synced::at(refused.commit.clone()),
                (None, Some(failed)) => Synced::at(failed.started_from.clone()),
                (None, None) => {
                    let synced: Synced = self.step(
                        PULL_REQUEST_SYNC_STEP,
                        &SyncInput {
                            number: opened.number,
                            head: &head,
                            merge_base_branch,
                        },
                        |cx, _| {
                            Ok(cx.sync(workspace, merge_base_branch, &pull_request.resolvers)?)
                        },
                    )?;
                    self.resolve_conflicts(
                        workspace,
                        opened.number,
                        synced,
                        &pull_request.resolvers,
                    )?
                }
            };
            match &said {
                Fix::Findings(_) | Fix::Said(PrSaid::Remarks { .. }) => {}
                Fix::Said(_) if merge_base_branch => {
                    more_than_the_gate_stands_against = Some(head.clone());
                }
                Fix::Said(_) | Fix::MadeAgain(_) => {
                    more_than_the_gate_stands_against = Some(synced.head.clone());
                }
            }
            let notes = match &said {
                Fix::Said(_) => self.repair_notes(opened.number, &head)?,
                Fix::Findings(_) | Fix::MadeAgain(_) => Vec::new(),
            };
            let failed_as_well = match &said {
                Fix::Findings(_) if refused.is_none() => self.failure_to_show_again()?,
                _ => None,
            };
            let mut found = match said {
                Fix::Findings(found) => match failed_as_well {
                    Some(failed) => format!("{found}\n\n{FAILED_BEFORE_FINDINGS}\n\n{failed}"),
                    None => found,
                },
                Fix::MadeAgain(found) => found,
                Fix::Said(said @ PrSaid::Conflicts { .. })
                    if synced.conflicted.is_empty() && notes.is_empty() && remarks.is_empty() =>
                {
                    if synced.head == head {
                        let why = format!(
                            "GitHub says pull request {} conflicts, but merging {} into it changes nothing",
                            opened.url, self.repo.branch
                        );
                        return Ok(self.cant(EndedBy::ConflictNotFound, why));
                    }
                    self.keep_what_failed(workspace, &opened, &head, &said, &remarks)?;
                    head = self.push_fix(
                        workspace,
                        &opened,
                        &synced.head,
                        &pull_request.resolvers,
                        &mut findings,
                    )?;
                    ungated = Some(head.clone());
                    queued = None;
                    continue;
                }
                Fix::Said(PrSaid::Conflicts { failed })
                    if failed.is_empty() && !synced.conflicted.is_empty() && remarks.is_empty() =>
                {
                    conflict_findings(&synced)
                }
                Fix::Said(PrSaid::Conflicts { failed })
                    if failed.is_empty() && remarks.is_empty() =>
                {
                    String::new()
                }
                Fix::Said(said) => {
                    let found = self.findings(workspace, &opened, &head, &said, &remarks)?;
                    let mut parts = Vec::new();
                    if let PrSaid::QueueChecksFailed { commit, checks } = &said {
                        let on = if commit.is_empty() {
                            String::new()
                        } else {
                            format!(" at {commit}")
                        };
                        parts.push(format!("GitHub removed this pull request from the merge queue because checks failed on the combined changes{on}. The harness merged {} into the work tree. Fix the failure there.", self.repo.branch));
                        if checks.is_empty() {
                            parts.push(String::from("GitHub did not show a failed check for this merge queue entry, so no failure log was available."));
                        }
                    } else if fails_on_the_base && !found.is_empty() {
                        parts.push(String::from(STACK_FINDINGS));
                    }
                    if !found.is_empty() {
                        parts.push(found);
                    }
                    if !synced.conflicted.is_empty() {
                        parts.push(conflict_findings(&synced));
                    }
                    parts.join("\n\n")
                }
            };
            if let Some(hearing) = &hearing {
                let to_settle = &hearing.to_settle;
                if !found.contains(&remarks_shown(to_settle)) {
                    let told = remarks_told(&opened.url, to_settle);
                    found = format!("{found}\n\n{told}");
                }
            }
            if !notes.is_empty() {
                let notes = shown_to_the_repair(&notes);
                found = match found.is_empty() {
                    true => notes,
                    false => format!("{found}\n\n{notes}"),
                };
            } else if fails_on_the_base
                && !queue_failed
                && synced.conflicted.is_empty()
                && synced.head != head
                && remarks.is_empty()
            {
                let merged = Candidate::of(synced.head.clone());
                let joined = self.joined_by_what_failed(workspace, &merged, &gate)?;
                if let Some(joined) =
                    joined.filter(|joined| let_through_by.as_ref() != Some(joined))
                {
                    let gating = Gating::BaseMergedIn;
                    match self.gate_pushed(
                        workspace,
                        &synced.head,
                        pull_request,
                        &joined,
                        gating,
                    )? {
                        Ok(red_at_base) => {
                            let_through_by = Some(joined);
                            head = self.push_fix(
                                workspace,
                                &opened,
                                &synced.head,
                                &pull_request.resolvers,
                                &mut findings,
                            )?;
                            if head == synced.head {
                                if findings.is_none() && pull_request.has_checks() {
                                    gated = Some(head.clone());
                                }
                                self.say_red_at_base(workspace, &opened, &head, &red_at_base)?;
                            }
                            ungated = (head != synced.head).then(|| head.clone());
                            queued = None;
                            continue;
                        }
                        Err(Gated::Fails(still)) => found = format!("{found}\n\n{still}"),
                        Err(Gated::HandsBack { by, why }) => return Ok(self.hand_back(by, why)),
                    }
                }
            }
            let ask = Ask {
                prompt: format!("{}\n\n{FIX_HEADING}\n\n{found}", pull_request.fix.prompt),
                may_prove: match synced.conflicted.is_empty() {
                    true => pull_request.fix.may_prove.clone(),
                    false => Vec::new(),
                },
                asks_once_for: Vec::new(),
                ..pull_request.fix.clone()
            };
            let said = self.repair_until_settled(workspace, &ask, pull_request.rounds)?;
            let (candidate, session) = match said {
                Said::Done {
                    candidate, session, ..
                } => (candidate, session),
                Said::Cant { why, .. } => return Ok(self.cant(EndedBy::RepairGaveUp, why)),
                Said::Needs { question, .. } => return Ok(Outcome::Needs { question }),
                Said::HandsBack { why, .. } => {
                    return Ok(self.hand_back(EndedBy::RepairHandedBack, why));
                }
                Said::Lost { how } => {
                    return Ok(self.hand_back(
                        EndedBy::RepairLost,
                        format!("the fix session for {} was lost: {how}", opened.url),
                    ));
                }
                other => {
                    return Ok(self.hand_back(
                        EndedBy::RepairWithoutAnswer,
                        format!("the fix session for {} ended {}", opened.url, other.name()),
                    ));
                }
            };
            unpushed_fix = Some(candidate.commit().to_owned());
            let settled_a_conflict_beside_remarks =
                conflicts_with_the_base && synced.conflicted.is_empty() && !remarks.is_empty();
            let merged_the_base_in =
                ((fails_on_the_base || queue_failed || settled_a_conflict_beside_remarks)
                    && synced.head != head)
                    || failed_fix_in_the_tree.is_some_and(|failed| failed.merged_the_base_in);
            let chosen = self.gate_of_the_fix(workspace, &candidate, &session, &gate)?;
            let nothing_was_chosen = chosen.is_err();
            let (gated_fix, told_to_the_reviewer) = match chosen {
                Ok(chosen) => {
                    gate = chosen.checks;
                    let joined = self.with_what_failed(workspace, &candidate, &gate)?;
                    let gated = self.gate_fix(workspace, &candidate, &joined)?;
                    (gated, chosen.told_to_the_reviewer)
                }
                Err(why) => (Err(Gated::Fails(why)), None),
            };
            let checked = match gated_fix {
                Ok(checked) => checked,
                Err(Gated::Fails(mut found)) => {
                    match &refused {
                        Some(refused) => found = format!("{found}\n\n{}", refused.findings()),
                        None => {
                            failed_fix = Some(FailedFix {
                                started_from: synced.head,
                                merged_the_base_in,
                            });
                        }
                    }
                    findings = Some(Fix::Findings(found));
                    failed_gate = if nothing_was_chosen {
                        gate_failed_on
                    } else {
                        Some(candidate.commit().to_owned())
                    };
                    continue;
                }
                Err(Gated::HandsBack { by, why }) => return Ok(self.hand_back(by, why)),
            };
            let a_session_changed_it = checked.commit() != synced.head;
            let a_session_chose_other_checks =
                refused.as_ref().is_some_and(|refused| refused.gate != gate);
            let a_session_corrected_it = a_session_changed_it || a_session_chose_other_checks;
            let only_the_gate_was_against_it = refused.is_none()
                && gate_failed_on.is_some()
                && more_than_the_gate_stands_against.as_deref() != Some(checked.commit());
            let something_still_stands_against_it = !a_session_corrected_it
                && !merged_the_base_in
                && !only_the_gate_was_against_it
                && !only_remarks_ask;
            if something_still_stands_against_it {
                tracing::info!(
                    name: "pull_request.fix_changed_nothing",
                    unit = self.unit.id.0,
                    attempt = self.attempt,
                    number = opened.number,
                    head = checked.commit(),
                    "pull_request.fix_changed_nothing"
                );
                let why = match &refused {
                    Some(refused) => format!(
                        "the fix session for pull request {} changed nothing{}",
                        opened.url,
                        refused.left_unpushed()
                    ),
                    None => format!(
                        "the fix session for pull request {} changed nothing, so GitHub would say the same again",
                        opened.url
                    ),
                };
                return Ok(self.cant(EndedBy::RepairChangedNothing, why));
            }
            if gate_failed_on.as_deref() == Some(checked.commit())
                && self.next_step_kind()?.is_none()
            {
                tracing::warn!(
                    name: "pull_request.gate_failed_without_fault",
                    unit = self.unit.id.0,
                    attempt = self.attempt,
                    number = opened.number,
                    head = checked.commit(),
                    "pull_request.gate_failed_without_fault"
                );
            }
            if let Some(review) = &pull_request.review
                && a_session_corrected_it
                && !self.journal_goes_on_without_a_review()?
            {
                let mut review = review.clone();
                if let Some(told) = told_to_the_reviewer {
                    review.prompt = format!("{} {told}", review.prompt);
                }
                match self.review(workspace, &candidate, &review)? {
                    Reviewed::Pass { .. } => {}
                    Reviewed::Fix { findings: asked } => {
                        if fixes == rounds
                            && rounds == pull_request.rounds
                            && self.has_named_the_last_fixes(&review)?
                        {
                            rounds += 1;
                        }
                        let fix = RefusedFix {
                            commit: candidate.commit().to_owned(),
                            gate: gate.clone(),
                            asked,
                        };
                        findings = Some(Fix::Findings(fix.findings()));
                        refused = Some(fix);
                        continue;
                    }
                    Reviewed::AnotherApproach { why } => {
                        let why = format!(
                            "the review of the fix for pull request {} asked for another approach: {why}",
                            opened.url
                        );
                        return Ok(self.cant(EndedBy::AnotherApproachAsked, why));
                    }
                    Reviewed::NoVerdict { why } => {
                        let why = format!(
                            "the review of the fix for pull request {} gave no verdict: {why}",
                            opened.url
                        );
                        return Ok(self.hand_back(EndedBy::NoReviewVerdict, why));
                    }
                }
            }
            refused = None;
            let mut red_at_base = checked.red_at_base().to_vec();
            match self.check_after_review(
                workspace,
                &candidate,
                &pull_request.after_review,
                Gating::Fix,
            )? {
                Ok(red) => red_at_base.extend(red),
                Err(Gated::Fails(found)) => {
                    findings = Some(Fix::Findings(found));
                    failed_fix = Some(FailedFix {
                        started_from: synced.head,
                        merged_the_base_in,
                    });
                    failed_gate = Some(candidate.commit().to_owned());
                    continue;
                }
                Err(Gated::HandsBack { by, why }) => return Ok(self.hand_back(by, why)),
            }
            let pushed = self.push_fix(
                workspace,
                &opened,
                checked.commit(),
                &pull_request.resolvers,
                &mut findings,
            )?;
            if pushed != head {
                head = pushed;
                queued = None;
            }
            unpushed_fix = None;
            if findings.is_none()
                && let Some(hearing) = &mut hearing
            {
                self.settles_remarks(hearing)?;
            }
            if head == checked.commit() {
                if findings.is_none() && pull_request.has_checks() {
                    gated = Some(head.clone());
                }
                self.say_red_at_base(workspace, &opened, &head, &red_at_base)?;
            }
            ungated = (head != checked.commit()).then(|| head.clone());
        }
    }

    fn can_sync_contribution(&self) -> Result<bool, Stop> {
        Ok(matches!(
            self.next_step_kind()?.as_deref(),
            None | Some(CONTRIBUTION_STEP)
        ))
    }

    fn journal_starts_over_from_the_branch(&self) -> Result<bool, Stop> {
        Ok(self.next_step_kind()?.as_deref() == Some(PULL_REQUEST_SYNC_STEP))
    }

    fn journal_goes_on_without_a_review(&self) -> Result<bool, Stop> {
        Ok(self
            .next_step_kind()?
            .is_some_and(|kind| kind != REVIEW_STEP)
            && !self.a_later_input_is_next()?
            && !self.is_next_what_merges_left_out()?)
    }

    fn gate_fix(
        &mut self,
        workspace: &Workspace,
        candidate: &Candidate,
        gate: &[Check],
    ) -> Result<Result<Checked, Gated>, Stop> {
        Ok(match self.check_in_a_round(workspace, candidate, gate)? {
            Verdict::Pass(checked) => Ok(checked),
            Verdict::Fail(failed) => Err(Gating::Fix.fails(candidate.commit(), &failed)),
            Verdict::NoVerdict { check, why } => {
                Err(Gating::Fix.no_verdict(candidate.commit(), &check, &why))
            }
        })
    }

    fn check_in_a_round(
        &mut self,
        workspace: &Workspace,
        candidate: &Candidate,
        checks: &[Check],
    ) -> Result<Verdict, Stop> {
        let checked = self.check(workspace, candidate, checks);
        if matches!(checked, Err(Stop::Broken(Error::BringsBack { .. }))) {
            let commit = candidate.commit();
            self.refuse_if_the_pull_request_brings_back(workspace, commit, Some(commit))?;
        }
        checked
    }

    pub fn check_reviewed(
        &mut self,
        workspace: &Workspace,
        candidate: &Candidate,
        checks: &[Check],
    ) -> Result<Option<Outcome>, Stop> {
        let ended = self.check_after_review(workspace, candidate, checks, Gating::Reviewed)?;
        Ok(match ended {
            Ok(_) => None,
            Err(Gated::HandsBack { by, why }) => Some(self.hand_back(by, why)),
            Err(Gated::Fails(why)) => Some(self.hand_back(EndedBy::CheckAfterReviewFailed, why)),
        })
    }

    fn check_after_review(
        &mut self,
        workspace: &Workspace,
        candidate: &Candidate,
        checks: &[Check],
        gating: Gating,
    ) -> Result<Result<Vec<RedAtBase>, Gated>, Stop> {
        if checks.is_empty() {
            return Ok(Ok(Vec::new()));
        }
        let commit = candidate.commit();
        let mut tries = 1;
        loop {
            let verdict = match gating {
                Gating::Reviewed => self.check(workspace, candidate, checks)?,
                Gating::Fix | Gating::PushedHead | Gating::BaseMergedIn => {
                    self.check_in_a_round(workspace, candidate, checks)?
                }
            };
            let failed = match verdict {
                Verdict::Pass(checked) => return Ok(Ok(checked.red_at_base().to_vec())),
                Verdict::Fail(failed) => failed,
                Verdict::NoVerdict { check, why } => {
                    return Ok(Err(gating.no_verdict(commit, &check, &why)));
                }
            };
            let next = self.next_step_kind()?;
            if matches!(
                next.as_deref(),
                Some(MERGED_ALREADY_STEP | PULL_REQUEST_SYNC_STEP)
            ) {
                return Ok(Err(gating.fails(commit, &failed)));
            }
            tracing::warn!(
                name: "pull_request.after_review_failed",
                unit = self.unit.id.0,
                attempt = self.attempt,
                commit,
                check = failed.check,
                why = failed.why,
                tries,
                "pull_request.after_review_failed"
            );
            if tries == AFTER_REVIEW_TRIES {
                let unanswered = crate::outage::unanswered_in(&failed.output_tail).or_else(|| {
                    checks
                        .iter()
                        .any(|check| check.ran_past_its_limit(&failed))
                        .then(|| failed.why.clone())
                });
                if let Some(why) = unanswered {
                    return Err(Error::Unanswered {
                        asked: format!("the check {}", failed.check),
                        why,
                    }
                    .into());
                }
                return Ok(Err(Gated::HandsBack {
                    by: EndedBy::CheckAfterReviewFailed,
                    why: format!(
                        "the check {}, which runs after the review, failed {tries} times on {commit}, which says nothing about the change ({}):\n{}",
                        failed.check, failed.why, failed.output_tail
                    ),
                }));
            }
            tries += 1;
            if next.is_none() {
                self.clock.sleep(AFTER_REVIEW_PAUSE);
            }
        }
    }

    fn say_red_at_base(
        &mut self,
        workspace: &Workspace,
        opened: &Opened,
        head: &str,
        red_at_base: &[RedAtBase],
    ) -> Result<(), Stop> {
        if red_at_base.is_empty() {
            return Ok(());
        }
        let input = RedAtBaseInput {
            number: opened.number,
            head,
            red_at_base,
        };
        let _: Commented = self.step(PULL_REQUEST_COMMENT_STEP, &input, |cx, _| {
            let mut body = format!("{RED_AT_BASE_COMMENT}\n");
            for red in red_at_base {
                body.push_str(&format!("\n- {}", red.describe()));
            }
            let body = written_by_wf(&body);
            cx.settings
                .gh
                .run(
                    &workspace.path,
                    &["pr", "comment", &opened.number.to_string(), "--body", &body],
                )
                .map_err(Error::from)?;
            tracing::info!(
                name: "pull_request.red_at_base",
                unit = cx.unit.id.0,
                attempt = cx.attempt,
                number = opened.number,
                head,
                checks = red_at_base.len(),
                "pull_request.red_at_base"
            );
            Ok(Commented {
                number: opened.number,
            })
        })?;
        Ok(())
    }

    fn gate_pushed(
        &mut self,
        workspace: &Workspace,
        pushed: &str,
        pull_request: &PullRequest,
        gate: &[Check],
        gating: Gating,
    ) -> Result<Result<Vec<RedAtBase>, Gated>, Stop> {
        let after_review = &pull_request.after_review;
        if gate.is_empty() && after_review.is_empty() {
            return Ok(Ok(Vec::new()));
        }
        tracing::info!(
            name: "pull_request.gating_pushed_head",
            unit = self.unit.id.0,
            attempt = self.attempt,
            head = pushed,
            not_pushed_yet = matches!(gating, Gating::BaseMergedIn),
            "pull_request.gating_pushed_head"
        );
        let candidate = Candidate::of(pushed.to_owned());
        let mut red_at_base = Vec::new();
        if !gate.is_empty() {
            match self.check_in_a_round(workspace, &candidate, gate)? {
                Verdict::Pass(checked) => red_at_base.extend_from_slice(checked.red_at_base()),
                Verdict::Fail(failed) => {
                    return Ok(Err(gating.fails(pushed, &failed)));
                }
                Verdict::NoVerdict { check, why } => {
                    return Ok(Err(gating.no_verdict(pushed, &check, &why)));
                }
            }
        }
        let after = self.check_after_review(workspace, &candidate, after_review, gating)?;
        Ok(after.map(|red| {
            red_at_base.extend(red);
            red_at_base
        }))
    }

    fn wait_on_pull_request(
        &mut self,
        opened: &Opened,
        head: &str,
        merges: Merges,
        again: u32,
        hearing: Option<&Hearing>,
        queued: Option<&str>,
    ) -> Result<PrSaid, Stop> {
        let mut arg = pr_arg(opened.number, head, self.unit.id, self.attempt);
        if let Some(hearing) = hearing {
            arg.push_str(&hearing.in_arg());
        }
        if again > 0 {
            arg.push_str(&format!(".again{again}"));
        }
        let asks = |merges: Merges| On::Probe {
            name: merges.probe().to_owned(),
            arg: arg.clone(),
        };
        let queue = |entry: &str| On::Probe {
            name: OWNER_PR_PROBE.to_owned(),
            arg: format!("{arg}.{QUEUE_ARG}{entry}"),
        };
        let mut on = match queued {
            Some(previous) => queue(&format!(":{previous}")),
            None => asks(merges),
        };
        if merges == Merges::StackLander || queued.is_some() {
            for before in [asks(Merges::Factory), asks(Merges::Project), queue("")] {
                let begun = tracker::WaitInput {
                    on: vec![before.clone()],
                    wake_on_stalled: false,
                    give_up_after: None,
                };
                if self.next_step_is(tracker::WAIT_STEP, &begun)? == Some(true) {
                    on = before;
                    break;
                }
            }
        }
        let mut reading = 0;
        loop {
            match self.wait_for_pr_answer(&on)? {
                PrSaid::QueueEntry {
                    commit,
                    previous_removal,
                } => {
                    reading += 1;
                    on = On::Probe {
                        name: OWNER_PR_PROBE.to_owned(),
                        arg: format!(
                            "{arg}.reading{reading}.{QUEUE_ARG}{commit}:{previous_removal}"
                        ),
                    };
                }
                said => return Ok(said),
            }
        }
    }

    fn wait_for_pr_answer(&mut self, on: &On) -> Result<PrSaid, Stop> {
        let woke = self.wait_on(Wait::on([on.clone()]))?;
        match woke.of(on) {
            Some(Stands::ProbeMet { detail }) => serde_json::from_str(detail).map_err(|error| {
                Stop::Broken(Error::GhAnswer {
                    asked: on.to_string(),
                    answer: detail.clone(),
                    why: error.to_string(),
                })
            }),
            other => Err(Stop::Broken(Error::GhAnswer {
                asked: on.to_string(),
                answer: format!("{other:?}"),
                why: String::from("the wait woke without the probe saying met"),
            })),
        }
    }

    fn require_merge_on_base(&self, number: u64, commit: &str) -> Result<(), Error> {
        let git = self.git();
        let root = &self.repo.root;
        let base = &self.repo.branch;
        let mirror = format!("refs/remotes/{}/{base}", self.repo.remote);
        for look in 1..=MERGE_BASE_LOOKS {
            if let Some(tip) = fetch_branch(&git, root, &self.repo.remote, base, &mirror)? {
                let resolved = git.ran(
                    root,
                    &[
                        "rev-parse",
                        "--verify",
                        "--quiet",
                        "--end-of-options",
                        &format!("{commit}^{{commit}}"),
                    ],
                )?;
                if resolved.code == Some(0)
                    && resolved.stdout.trim() == commit
                    && is_ancestor(&git, root, commit, &tip)?
                {
                    return Ok(());
                }
            }
            if look < MERGE_BASE_LOOKS {
                self.clock.sleep(MERGE_BASE_PAUSE);
            }
        }
        Err(Error::MergeMissingFromBase {
            number,
            commit: commit.to_owned(),
            base: base.clone(),
            looks: MERGE_BASE_LOOKS,
        })
    }

    fn landed(
        &mut self,
        opened: &Opened,
        commit: &str,
        gated: Option<&str>,
        hearing: Option<&Hearing>,
    ) -> Result<Outcome, Stop> {
        let input = LandedInput {
            number: opened.number,
            commit,
        };
        let landed: LandedResult = self.step(PULL_REQUEST_LANDED_STEP, &input, |cx, _| {
            cx.require_merge_on_base(opened.number, commit)?;
            close_original(
                cx.store,
                &cx.unit,
                &cx.settings.gh,
                cx.repo,
                commit,
                Some(opened.number),
            );
            if let Some(hearing) = hearing {
                cx.hears_no_more_remarks(hearing);
            }
            Ok(LandedResult::Compared {
                commit: commit.to_owned(),
                files: MergedFiles::compared(&cx.git(), &cx.repo.root, commit, gated),
            })
        })?;
        let (commit, files) = landed.into();
        tracing::info!(
            name: "pull_request.merged",
            unit = self.unit.id.0,
            attempt = self.attempt,
            number = opened.number,
            commit,
            files = files.name(),
            further_findings = self.further_findings_filed()?,
            "pull_request.merged"
        );
        Ok(Outcome::Landed(Landed {
            commit,
            merged_files: Some(files),
        }))
    }

    fn push_fix(
        &mut self,
        workspace: &Workspace,
        opened: &Opened,
        commit: &str,
        resolvers: &[Resolver],
        findings: &mut Option<Fix>,
    ) -> Result<String, Stop> {
        let input = NumberedInput {
            number: opened.number,
            head: commit,
        };
        let pushed: Pushed = self.step(PULL_REQUEST_PUSH_STEP, &input, |cx, in_flight| {
            Ok(cx.push_branch(workspace, in_flight.resuming, true, resolvers)?)
        })?;
        match pushed {
            Pushed::To { head } => Ok(head),
            Pushed::Conflicts { ours } => {
                *findings = Some(Fix::made_again(&ours));
                Ok(ours)
            }
        }
    }

    fn open_pull_request(
        &mut self,
        workspace: &Workspace,
        pull_request: &PullRequest,
        resuming: bool,
    ) -> Result<Opened, Stop> {
        let branch = self.pull_request_branch()?;
        let already = open_for(&self.settings.gh, self.repo, &workspace.path, &branch)?;
        let fence = tracker::fence_of(self.store.sql()?, self.unit.id).map_err(Error::from)?;
        if already.is_none()
            && let Some(fence) = &fence
            && let Some(recorded) = &fence.pull_request
        {
            self.still_held_remotely(&workspace.path, &branch, fence)?;
            return Err(Error::FenceLetGo {
                why: crate::fence::draft_closed(&crate::fence::fence_key(fence), recorded, true),
            }
            .into());
        }
        let (head, redo) = match self.push_branch(
            workspace,
            resuming,
            already.is_some(),
            &pull_request.resolvers,
        )? {
            Pushed::To { head } => (head, None),
            Pushed::Conflicts { ours } => (
                self.git().head(&workspace.path).map_err(Error::from)?,
                Some(ours),
            ),
        };
        let gh = &self.settings.gh;
        let dir = &workspace.path;
        let open = match already {
            Some(open) => {
                self.ready_for_review(dir, &open, pull_request)?;
                open
            }
            None => {
                let head_named = self.repo.unit_heads()?.named(&branch);
                let body = if let Some(original) = Contribution::of(&self.unit) {
                    format!("{}\n\n{}", pull_request.body, original.credit())
                } else if self.repo.fork.is_some()
                    && fence.is_none()
                    && let Some(issue) = self.unit.key.as_deref().and_then(crate::issue_of_key)
                {
                    crate::claim_part::finished(
                        &pull_request.body,
                        &closes_line(&issue.repo, issue.number),
                        "",
                    )
                } else {
                    pull_request.body.clone()
                };
                gh.run(
                    dir,
                    &[
                        "pr",
                        "create",
                        "--head",
                        &head_named,
                        "--base",
                        &self.repo.branch,
                        "--title",
                        &pull_request.title,
                        "--body",
                        &body,
                    ],
                )
                .map_err(Error::from)?;
                let mut listed = open_for(gh, self.repo, dir, &branch)?;
                for _ in 0..2 {
                    if listed.is_some() {
                        break;
                    }
                    self.clock.sleep(SignedDuration::from_secs(1));
                    listed = open_for(gh, self.repo, dir, &branch)?;
                }
                let open = listed.ok_or_else(|| Error::GhAnswer {
                    asked: format!("pr list --head {branch}"),
                    answer: String::from("[]"),
                    why: String::from("no open pull request right after gh pr create made one"),
                })?;
                if let Some(fence) = &fence {
                    self.still_held_remotely(dir, &branch, fence)?;
                }
                open
            }
        };
        Ok(Opened {
            number: open.number,
            url: open.url,
            head,
            redo,
        })
    }

    fn push_branch(
        &self,
        workspace: &Workspace,
        resuming: bool,
        shared: bool,
        resolvers: &[Resolver],
    ) -> Result<Pushed, Error> {
        let git = self.git();
        let path = &workspace.path;
        let remote = self.repo.remote.as_str();
        let branch = self.pull_request_branch()?;
        if resuming && merging(&git, path)? {
            git.run(path, &["merge", "--abort"])?;
        }
        let mirror = pr_ref(self.unit.id);
        let fence = tracker::fence_of(self.store.sql()?, self.unit.id)?;
        for _ in 0..PUSH_ROUNDS {
            let ours = git.head(path)?;
            let theirs = fetch_branch(&git, path, self.repo.pushes_to(), &branch, &mirror)?;
            if let Some(fence) = &fence {
                still_held(&git, path, fence, theirs.as_deref())?;
            }
            if shared
                && let Some(theirs) = &theirs
                && !is_ancestor(&git, path, theirs, &ours)?
            {
                git.run(path, &["fetch", "-q", remote])?;
                let ran = git.merge(path, theirs, None)?;
                if ran.code != Some(0) {
                    if merging(&git, path)? {
                        git.run(path, &["merge", "--abort"])?;
                    }
                    git.run(path, &["reset", "-q", "--hard", theirs])?;
                    return Ok(Pushed::Conflicts { ours });
                }
                self.mend_what_a_merge_left(path, &ours, theirs, resolvers)?;
            }
            let head = git.head(path)?;
            git.run(path, &["fetch", "-q", remote])?;
            self.refuse_to_bring_back(path, &head)?;
            let refspec = format!("{head}:refs/heads/{branch}");
            let lease = format!(
                "--force-with-lease=refs/heads/{branch}:{}",
                theirs.as_deref().unwrap_or_default()
            );
            let mut push = vec!["push", "-q"];
            if !shared || fence.is_some() {
                push.push(&lease);
            }
            push.extend([self.repo.pushes_to(), refspec.as_str()]);
            let ran = git.ran(path, &push)?;
            if ran.code == Some(0) {
                return Ok(Pushed::To { head });
            }
            if !push_refused_for_a_moved_branch(&ran) {
                return Err(crate::git::failed(path, &push, &ran).into());
            }
        }
        Err(Error::PullRequestBranchKeptMoving {
            branch,
            rounds: PUSH_ROUNDS,
        })
    }

    fn mend_what_a_merge_left(
        &self,
        path: &Path,
        before: &str,
        merged_in: &str,
        resolvers: &[Resolver],
    ) -> Result<(), Error> {
        let base = self.base_branch_in(path)?;
        let merge = CleanMerge {
            before,
            merged_in,
            base: base.as_deref(),
        };
        let not_written = mend_a_clean_merge(&self.git(), path, &merge, resolvers)?;
        if let Some(not_written) = not_written {
            tracing::warn!(
                name: "pull_request.not_written_again",
                unit = self.unit.id.0,
                attempt = self.attempt,
                why = not_written.why(),
                "pull_request.not_written_again"
            );
        }
        Ok(())
    }

    fn refuse_if_the_pull_request_brings_back(
        &self,
        workspace: &Workspace,
        head: &str,
        unpushed_fix: Option<&str>,
    ) -> Result<(), Error> {
        let git = self.git();
        let path = &workspace.path;
        let remote = self.repo.remote.as_str();
        let branch = self.pull_request_branch()?;
        let theirs = fetch_branch(
            &git,
            path,
            self.repo.pushes_to(),
            &branch,
            &pr_ref(self.unit.id),
        )?;
        git.run(path, &["fetch", "-q", remote])?;
        let pushed = theirs.as_deref().unwrap_or(head);
        let unpushed_fix = match unpushed_fix {
            Some(fix) if !is_ancestor(&git, path, fix, pushed)? => Some(fix),
            _ => None,
        };
        self.refuse_to_bring_back_keeping(path, pushed, unpushed_fix)
    }

    fn sync(
        &self,
        workspace: &Workspace,
        merge_base_branch: bool,
        resolvers: &[Resolver],
    ) -> Result<Synced, Error> {
        let git = self.git();
        let path = &workspace.path;
        let remote = self.repo.remote.as_str();
        let branch = self.pull_request_branch()?;
        if merging(&git, path)? {
            git.run(path, &["merge", "--abort"])?;
        }
        let mirror = pr_ref(self.unit.id);
        let theirs = fetch_branch(&git, path, self.repo.pushes_to(), &branch, &mirror)?;
        if let Some(fence) = tracker::fence_of(self.store.sql()?, self.unit.id)? {
            still_held(&git, path, &fence, theirs.as_deref())?;
        }
        if let Some(theirs) = theirs {
            git.run(path, &["reset", "-q", "--hard", &theirs])?;
        }
        git.run(path, &["clean", "-q", "-f", "-d"])?;
        let head = git.head(path)?;
        git.run(path, &["fetch", "-q", remote])?;
        self.refuse_to_bring_back(path, &head)?;
        if !merge_base_branch {
            return Ok(Synced::at(head));
        }
        let upstream = format!("{remote}/{}", self.repo.branch);
        let ran = git.merge(path, &upstream, None)?;
        if ran.code == Some(0) {
            self.mend_what_a_merge_left(path, &head, &upstream, resolvers)?;
            return Ok(Synced::at(git.head(path)?));
        }
        let conflicted = unmerged(&git, path)?;
        if conflicted.is_empty() {
            return Err(crate::git::failed(path, &["merge", &upstream], &ran).into());
        }
        let base_commits = of_the_merge_under_way(&git, path, &conflicted)?;
        let base = git.run(path, &["rev-parse", "MERGE_HEAD"])?;
        let all_go_to_a_session = !conflicted
            .iter()
            .any(|file| resolvers.iter().any(|by| by.settles(file)));
        if all_go_to_a_session {
            number_after_the_base(&git, path, &base, resolvers)?;
        }
        Ok(Synced {
            head,
            conflicted,
            base: Some(base),
            base_commits,
        })
    }

    fn previous_removal(
        &mut self,
        opened: &Opened,
        head: &str,
        merges: Merges,
    ) -> Result<String, Stop> {
        match self.next_step_kind()?.as_deref() {
            Some(PREVIOUS_REMOVAL_STEP) => {}
            None if merges == Merges::Factory => {}
            _ => return Ok(String::new()),
        }
        let number = opened.number;
        self.step(
            PREVIOUS_REMOVAL_STEP,
            &NumberedInput { number, head },
            |cx, _| {
                let gh = cx.settings.gh.asking_about("pr", [number]);
                let reading = queue_reading(&gh, &cx.repo.root, number)?;
                Ok(reading
                    .timeline_items
                    .nodes
                    .last()
                    .map(|event| event.id.clone())
                    .unwrap_or_default())
            },
        )
    }

    fn merge(
        &mut self,
        opened: &Opened,
        head: &str,
        pull_request: &PullRequest,
        needs_gate: bool,
        hearing: Option<&Hearing>,
        previous_removal: &str,
    ) -> Result<MergeStepEnded, Stop> {
        let (method, merges) = (pull_request.method, pull_request.merges);
        let input = MergeInput {
            number: opened.number,
            head,
            method,
        };
        let root = self.repo.root.clone();
        self.step(PULL_REQUEST_MERGE_STEP, &input, |cx, in_flight| {
            let gh = &cx.settings.gh;
            if let Err(stop) = cx.unless_the_owner_stops_it() {
                let viewed = gh.view(&root, opened.number)?;
                return match viewed.merge_commit.map(|merged| merged.oid) {
                    Some(commit) if viewed.state.eq_ignore_ascii_case("MERGED") => {
                        Ok(MergeStepEnded::Asked(MergeEnded::Merged { commit }))
                    }
                    _ => Err(stop),
                };
            }
            cx.git()
                .run(&root, &["fetch", "-q", &cx.repo.remote])
                .map_err(Error::from)?;
            let (branch, mirror) = (cx.pull_request_branch()?, pr_ref(cx.unit.id));
            let git = cx.git();
            let theirs = fetch_branch(&git, &root, cx.repo.pushes_to(), &branch, &mirror)
                .map_err(Error::from)?;
            let newest = match &theirs {
                Some(theirs) if is_ancestor(&git, &root, head, theirs).map_err(Error::from)? => {
                    theirs
                }
                _ => head,
            };
            cx.refuse_to_bring_back(&root, newest)?;
            if let Some(hearing) = hearing
                && !unheard(gh, &root, opened.number, &hearing.heard)?.is_empty()
            {
                return Ok(MergeStepEnded::RemarkUnheard);
            }
            let ask = MergeAsk {
                gh,
                git: &git,
                clock: cx.clock,
                root: &root,
                number: opened.number,
                head,
                method,
            };
            if in_flight.resuming && merges == Merges::Factory {
                let reading = queue_reading(
                    &gh.asking_about("pr", [opened.number]),
                    &root,
                    opened.number,
                )?;
                if reading.state != "OPEN"
                    || reading.is_in_merge_queue
                    || reading.merge_queue_entry.is_some()
                    || reading.auto_merge_request.is_some()
                    || reading.removed_since(previous_removal).is_some()
                {
                    return Ok(MergeStepEnded::Asked(ask.ended_without_asking()?));
                }
                if needs_gate {
                    return Ok(MergeStepEnded::CheckContribution);
                }
            }
            Ok(MergeStepEnded::Asked(match merges {
                Merges::StackLander => ask.ended_without_asking()?,
                Merges::Project | Merges::Factory => {
                    let body = Contribution::of(&cx.unit).map(|original| original.squash_body());
                    ask.ended_with_body(body.as_deref())?
                }
            }))
        })
    }

    fn merged_already(&mut self, opened: &Opened, head: &str) -> Result<Option<String>, Stop> {
        let recorded = self.next_step_kind()?;
        if recorded.is_some_and(|kind| kind != MERGED_ALREADY_STEP) {
            return Ok(None);
        }
        let input = NumberedInput {
            number: opened.number,
            head,
        };
        let root = self.repo.root.clone();
        self.step(MERGED_ALREADY_STEP, &input, |cx, _| {
            let viewed = cx.settings.gh.view(&root, opened.number)?;
            Ok(viewed
                .merge_commit
                .filter(|_| viewed.state.eq_ignore_ascii_case("MERGED"))
                .map(|merge| merge.oid))
        })
    }

    fn in_a_stack(&mut self, opened: &Opened, head: &str, merges: Merges) -> Result<bool, Stop> {
        let recorded = self.next_step_kind()?;
        if merges != Merges::StackLander || recorded.is_some_and(|kind| kind != IN_A_STACK_STEP) {
            return Ok(false);
        }
        let input = NumberedInput {
            number: opened.number,
            head,
        };
        self.step(IN_A_STACK_STEP, &input, |cx, _| {
            let now = cx.clock.now();
            let root = &cx.repo.root;
            Ok(is_in_hand(&cx.git(), root, cx.repo, head, now).map_err(Error::from)?)
        })
    }

    fn base_moved_by_the_journal(
        &self,
        pull_request: &PullRequest,
    ) -> Result<Option<BaseMoved>, Stop> {
        if pull_request.merges != Merges::StackLander {
            return Ok(Some(pull_request.base_moved));
        }
        Ok(match self.next_step_kind()?.as_deref() {
            Some(MERGED_ALREADY_STEP | BASE_SYNC_STEP) => {
                Some(BaseMoved::Rechecks { times: u32::MAX })
            }
            Some(PREVIOUS_REMOVAL_STEP | PULL_REQUEST_MERGE_STEP) => {
                Some(BaseMoved::MergesAsChecked)
            }
            _ => None,
        })
    }

    fn base_before_merge(
        &mut self,
        workspace: &Workspace,
        opened: &Opened,
        head: &str,
        base_moved: BaseMoved,
        resolvers: &[Resolver],
    ) -> Result<BaseSeen, Stop> {
        let BaseMoved::Rechecks { .. } = base_moved else {
            return Ok(BaseSeen::Contained);
        };
        if let Some(commit) = self.merged_already(opened, head)? {
            return Ok(BaseSeen::MergedAlready { commit });
        }
        let synced: Synced = self.step(
            BASE_SYNC_STEP,
            &SyncInput {
                number: opened.number,
                head,
                merge_base_branch: true,
            },
            |cx, _| Ok(cx.sync(workspace, true, resolvers)?),
        )?;
        let seen = if !synced.conflicted.is_empty() {
            BaseSeen::Conflicts
        } else if synced.head == head {
            BaseSeen::Contained
        } else {
            BaseSeen::MergedIn {
                merged: synced.head,
            }
        };
        tracing::info!(
            name: "pull_request.base_seen",
            unit = self.unit.id.0,
            attempt = self.attempt,
            number = opened.number,
            head,
            seen = seen.name(),
            "pull_request.base_seen"
        );
        Ok(seen)
    }

    fn findings(
        &mut self,
        workspace: &Workspace,
        opened: &Opened,
        head: &str,
        said: &PrSaid,
        remarks: &[ToldRemark],
    ) -> Result<String, Stop> {
        let input = FindingsInput {
            number: opened.number,
            head,
            said,
        };
        self.step(PULL_REQUEST_FINDINGS_STEP, &input, |cx, _| {
            let found = cx.read_findings(workspace, opened, head, said)?;
            Ok(match (found.is_empty(), remarks.is_empty()) {
                (_, true) => found,
                (true, false) => remarks_told(&opened.url, remarks),
                (false, false) => format!("{found}\n\n{}", remarks_told(&opened.url, remarks)),
            })
        })
    }

    fn keep_what_failed(
        &mut self,
        workspace: &Workspace,
        opened: &Opened,
        head: &str,
        said: &PrSaid,
        remarks: &[ToldRemark],
    ) -> Result<(), Stop> {
        if self.runs_again.is_some() && !said.failed_checks().is_empty() {
            self.findings(workspace, opened, head, said, remarks)?;
        }
        Ok(())
    }

    fn read_findings(
        &self,
        workspace: &Workspace,
        opened: &Opened,
        head: &str,
        said: &PrSaid,
    ) -> Result<String, Stop> {
        let gh = &self.settings.gh;
        let dir = &workspace.path;
        Ok(match said {
            PrSaid::ChecksFailed { checks, .. }
            | PrSaid::QueueChecksFailed { checks, .. }
            | PrSaid::Conflicts { failed: checks } => {
                let mut logs = Vec::new();
                let mut others = Vec::new();
                let asking = gh.asking_about("pr", [opened.number]);
                let checked = match said {
                    PrSaid::QueueChecksFailed { commit, .. } => commit.as_str(),
                    _ => head,
                };
                let mut reports = ReportsAt::commit(&asking, dir, checked);
                for check in checks {
                    let link = check.link.as_deref();
                    let heading = format!(
                        "### The check {} failed{}",
                        check.name,
                        link.map(|link| format!(" ({link})")).unwrap_or_default()
                    );
                    let read = if let Some(job) = link.and_then(job_of_link) {
                        gh.job_log(dir, job).map(|said| match said {
                            JobSaid::Log(log) => {
                                logs.push(FailedJob::read(job, &check.name, &heading, &log));
                                None
                            }
                            JobSaid::WithoutALog(said) => Some(said),
                        })
                    } else if let Some(comment) = link.and_then(comment_of_link) {
                        linked_comment(gh, dir, opened.number, comment).map(|said| {
                            let left_out =
                                check.name == STACK_LANDER_STATUS && is_a_repair_note(&said);
                            (!left_out).then_some(said)
                        })
                    } else {
                        reports
                            .of(&check.name, link)
                            .map(|report| Some(report.into_words()))
                    };
                    let said = match read {
                        Ok(said) => said,
                        Err(error) if may_be_read_later(&error) => return Err(error.into()),
                        Err(error) => Some(format!("what it reported could not be read: {error}")),
                    };
                    others.extend(said.map(|said| format!("{heading}\n\n{said}")));
                }
                let mut findings = in_the_logs(&logs, LOG_TAIL_CHARS);
                findings.extend(others);
                findings.join("\n\n")
            }
            PrSaid::ChangesRequested { reviews } => {
                let inline = match comments_on_lines(gh, dir, opened.number, head) {
                    Ok(inline) => inline,
                    Err(error) if may_be_read_later(&error) => return Err(error.into()),
                    Err(error) => format!("the comments on lines could not be read: {error}"),
                };
                format!(
                    "A review asks for changes to this pull request ({}).\n\n{}\n\n{inline}",
                    opened.url,
                    reviews
                        .iter()
                        .map(|review| format!("- {review}"))
                        .collect::<Vec<_>>()
                        .join("\n")
                )
            }
            PrSaid::Remarks { .. } => String::new(),
            other => format!("{other:?}"),
        })
    }
}

#[derive(Deserialize)]
struct Remark {
    id: String,
    text: String,
}

fn linked_comment(gh: &Gh, dir: &Path, number: u64, comment: &str) -> Result<String, Error> {
    let path = format!("repos/{{owner}}/{{repo}}/issues/comments/{comment}");
    let shown = gh.run(dir, &["api", &path, "--jq", "{id: .node_id, text: .body}"])?;
    let said: Remark = serde_json::from_str(&shown)?;
    let gh = gh.asking_about("pr", [number]);
    if !gh.trusted(dir, &[&said.id])?.text(&said.id) {
        return Ok(String::from(
            "the comment it links to is left out: another account wrote or edited it",
        ));
    }
    Ok(without_wfs_mark(&said.text).to_owned())
}

fn comments_on_lines(gh: &Gh, dir: &Path, number: u64, head: &str) -> Result<String, Error> {
    let path = format!("repos/{{owner}}/{{repo}}/pulls/{number}/comments");
    let filter = format!(
        ".[] | select(.commit_id == \"{head}\") | {{id: .node_id, text: \"- \\(.path):\\(.line // .original_line // 0): \\(.body)\"}}"
    );
    let shown = gh.run(dir, &["api", &path, "--paginate", "--jq", &filter])?;
    let remarks: Vec<Remark> = serde_json::Deserializer::from_str(&shown)
        .into_iter()
        .collect::<Result<_, _>>()?;
    let ids: Vec<&str> = remarks.iter().map(|remark| remark.id.as_str()).collect();
    let trusted = gh.asking_about("pr", [number]).trusted(dir, &ids)?;
    Ok(remarks
        .iter()
        .filter(|remark| trusted.comment(&remark.id))
        .map(|remark| remark.text.as_str())
        .collect::<Vec<_>>()
        .join("\n"))
}

enum Fix {
    Said(PrSaid),
    Findings(String),
    MadeAgain(String),
}

impl Fix {
    fn made_again(ours: &str) -> Self {
        Self::MadeAgain(format!("{PUSH_CONFLICT_FINDINGS} {ours}."))
    }
}

struct FailedFix {
    started_from: String,
    merged_the_base_in: bool,
}

struct RefusedFix {
    commit: String,
    gate: Vec<Check>,
    asked: String,
}

impl RefusedFix {
    fn findings(&self) -> String {
        format!("{REFUSED_FIX_FINDINGS}\n\n{}", self.asked)
    }

    fn left_unpushed(&self) -> String {
        format!(
            "; its last fix was not pushed, because a review refused it: {}",
            self.asked
        )
    }
}

enum BaseSeen {
    Contained,
    MergedIn { merged: String },
    Conflicts,
    MergedAlready { commit: String },
}

impl BaseSeen {
    fn name(&self) -> &'static str {
        match self {
            BaseSeen::Contained => "contained",
            BaseSeen::MergedIn { .. } => "merged_in",
            BaseSeen::Conflicts => "conflicts",
            BaseSeen::MergedAlready { .. } => "merged_already",
        }
    }
}

pub fn base_kept_moving(url: &str, base: &str, rechecks: u32) -> String {
    format!(
        "{base} moved again before pull request {url} could merge, after the harness merged it in and gated the result {rechecks} times; requeue the unit once {base} is quieter, or raise the times in the factory's BaseMoved::Rechecks"
    )
}

pub fn failed_on_each_moved_base(url: &str, base: &str, rounds: u32, found: &str) -> String {
    format!(
        "{base} kept moving under pull request {url}: after {rounds} repairs it failed once more together with what had landed since; requeue the unit once {base} is quieter, or raise the limit with cx.limit_moved_base_rounds. It failed last with:\n\n{found}"
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Listed {
    pub(crate) number: u64,
    pub(crate) url: String,
    #[serde(default)]
    pub(crate) is_draft: bool,
    #[serde(flatten)]
    head: Head,
}

pub(crate) const LISTED_FOR_A_BRANCH: &str = "100";

pub(crate) fn open_for(
    gh: &Gh,
    repo: &Repo,
    dir: &Path,
    branch: &str,
) -> Result<Option<Listed>, Error> {
    let heads = repo.unit_heads()?;
    let fields = heads.fields("number,url,isDraft,isCrossRepository");
    let listed = gh.run(
        dir,
        &[
            "pr",
            "list",
            "--head",
            branch,
            "--state",
            "open",
            "--limit",
            LISTED_FOR_A_BRANCH,
            "--json",
            &fields,
        ],
    )?;
    let found: Vec<Listed> = serde_json::from_str(&listed).map_err(|error| Error::GhAnswer {
        asked: format!("pr list --head {branch}"),
        answer: listed.clone(),
        why: error.to_string(),
    })?;
    Ok(found.into_iter().find(|listed| heads.hold(&listed.head)))
}

pub const PR_REFS: &str = "refs/wf/pr/";

impl Cx<'_> {
    fn still_held_remotely(
        &self,
        dir: &Path,
        branch: &str,
        fence: &tracker::Fence,
    ) -> Result<(), Error> {
        let git = self.git();
        let tip = fetch_branch(
            &git,
            dir,
            self.repo.pushes_to(),
            branch,
            &pr_ref(self.unit.id),
        )?;
        still_held(&git, dir, fence, tip.as_deref())
    }

    fn pull_request_branch(&self) -> Result<String, Error> {
        unit_branch(self.store, self.unit.id)
    }

    fn ready_for_review(
        &self,
        dir: &Path,
        open: &Listed,
        pull_request: &PullRequest,
    ) -> Result<(), Error> {
        let Some(fence) = tracker::fence_of(self.store.sql()?, self.unit.id)? else {
            return Ok(());
        };
        let gh = &self.settings.gh;
        let number = open.number.to_string();
        let closes = closes_line(&fence.repo, fence.issue);
        let claimed = crate::claim_part::body_of(gh, dir, open.number)?;
        let body = crate::claim_part::finished(&pull_request.body, &closes, &claimed);
        gh.run(
            dir,
            &[
                "pr",
                "edit",
                &number,
                "--title",
                &pull_request.title,
                "--body",
                &body,
            ],
        )?;
        if open.is_draft {
            gh.run(dir, &["pr", "ready", &number])?;
        }
        tracing::info!(
            name: "fence.ready_for_review",
            unit = self.unit.id.0,
            attempt = self.attempt,
            number = open.number,
            was_draft = open.is_draft,
            "fence.ready_for_review"
        );
        Ok(())
    }
}

pub fn pr_ref(unit: tracker::UnitId) -> String {
    format!("{PR_REFS}t{unit}")
}

fn closed_note(opened: &Opened, comment: &str) -> String {
    if comment.is_empty() {
        format!("pull request {} was closed without merging", opened.url)
    } else {
        format!(
            "pull request {} was closed without merging: {comment}",
            opened.url
        )
    }
}

pub(crate) fn unmerged(git: &crate::git::Git, path: &Path) -> Result<Vec<String>, ToolError> {
    Ok(git
        .run(path, &["diff", "--name-only", "--diff-filter=U", "-z"])?
        .split_terminator('\0')
        .map(str::to_owned)
        .collect())
}

pub(crate) fn merging(git: &crate::git::Git, path: &Path) -> Result<bool, ToolError> {
    let merge_head = PathBuf::from(git.run(path, &["rev-parse", "--git-path", "MERGE_HEAD"])?);
    Ok(path.join(merge_head).exists())
}

pub(crate) fn is_ancestor(
    git: &crate::git::Git,
    path: &Path,
    ancestor: &str,
    of: &str,
) -> Result<bool, ToolError> {
    let args = ["merge-base", "--is-ancestor", ancestor, of];
    let ran = git.ran(path, &args)?;
    match ran.code {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(crate::git::failed(path, &args, &ran)),
    }
}

pub(crate) fn shares_a_commit(
    git: &crate::git::Git,
    path: &Path,
    one: &str,
    other: &str,
) -> Result<bool, ToolError> {
    let args = ["merge-base", one, other];
    let ran = git.ran(path, &args)?;
    match ran.code {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(crate::git::failed(path, &args, &ran)),
    }
}

pub(crate) fn still_held(
    git: &crate::git::Git,
    path: &Path,
    fence: &tracker::Fence,
    tip: Option<&str>,
) -> Result<(), Error> {
    let key = crate::fence::fence_key(fence);
    let held = match tip {
        Some(tip) => crate::fence::holds_at(git, path, &key, &fence.claim, tip)?,
        None => false,
    };
    if held {
        return Ok(());
    }
    tracing::info!(
        name: "fence.lost_before_push",
        unit = fence.unit.0,
        branch = fence.branch,
        tip,
        claim = fence.claim,
        "fence.lost_before_push"
    );
    Err(Error::FenceLost {
        why: crate::fence::not_held(git, path, &key, &fence.branch, tip),
    })
}

pub(crate) fn fetch_branch(
    git: &crate::git::Git,
    path: &Path,
    remote: &str,
    branch: &str,
    mirror: &str,
) -> Result<Option<String>, ToolError> {
    let listed = git.run(
        path,
        &["ls-remote", remote, &format!("refs/heads/{branch}")],
    )?;
    if listed.is_empty() {
        return Ok(None);
    }
    let refspec = format!("+refs/heads/{branch}:{mirror}");
    git.run(path, &["fetch", "-q", remote, &refspec])?;
    Ok(Some(git.run(path, &["rev-parse", mirror])?))
}

pub(crate) fn job_of_link(link: &str) -> Option<&str> {
    let (_, after) = link.split_once("/job/")?;
    let job = after.split(['/', '?', '#']).next()?;
    (!job.is_empty() && job.bytes().all(|byte| byte.is_ascii_digit())).then_some(job)
}

pub(crate) fn comment_of_link(link: &str) -> Option<&str> {
    let (_, comment) = link.split_once("#issuecomment-")?;
    (!comment.is_empty() && comment.bytes().all(|byte| byte.is_ascii_digit())).then_some(comment)
}

pub(crate) fn push_refused_for_a_moved_branch(ran: &Ran) -> bool {
    ran.stderr.contains("[rejected]")
        && ["non-fast-forward", "fetch first", "stale info"]
            .iter()
            .any(|why| ran.stderr.contains(why))
}

fn conflict_findings(synced: &Synced) -> String {
    format!(
        "{CONFLICT_FINDINGS}\n{}",
        listed_under_each_file(&synced.conflicted, &synced.base_commits)
    )
}

pub(crate) fn tail(text: &str, chars: usize) -> String {
    let count = text.chars().count();
    if count <= chars {
        return text.to_owned();
    }
    let kept: String = text.chars().skip(count - chars).collect();
    format!("…{kept}")
}

#[cfg(test)]
mod tests {
    use super::{
        Author, CheckState, Findings, Gated, Gating, MERGED_WITHOUT_COMMIT, MergedFiles, Merges,
        Oid, PrSaid, Review, Viewed, job_of_link, parse_pr_arg, pr_arg, pr_said, unit_of_pr_arg,
    };
    use tracker::UnitId;

    #[test]
    fn a_gate_that_fails_a_pull_request_is_told_with_the_failures_before_the_end_of_its_output() {
        let failed = Findings {
            check: String::from("suite"),
            exit: Some(1),
            why: String::from("exit 1"),
            what_failed: Some(Box::from("The output shows 1 failure:\n- greets\n")),
            output_tail: String::from("the end\n"),
        };
        let Gated::Fails(told) = Gating::Fix.fails("c1", &failed) else {
            unreachable!("a failed gate fails");
        };
        assert_eq!(
            told,
            "The fix fails the check suite (exit 1):\nThe output shows 1 failure:\n- greets\nThe output ends:\nthe end\n"
        );
    }

    fn open(head: &str) -> Viewed {
        Viewed {
            number: 12,
            url: String::from("https://github.com/o/r/pull/12"),
            state: String::from("OPEN"),
            head_ref_oid: head.to_owned(),
            mergeable: String::from("MERGEABLE"),
            ..Viewed::default()
        }
    }

    fn run(conclusion: Option<&str>) -> CheckState {
        CheckState {
            name: Some(String::from("test")),
            status: Some(String::from(if conclusion.is_some() {
                "COMPLETED"
            } else {
                "IN_PROGRESS"
            })),
            conclusion: conclusion.map(str::to_owned),
            details_url: Some(String::from("https://github.com/o/r/actions/runs/7/job/99")),
            ..CheckState::default()
        }
    }

    fn status(state: &str) -> CheckState {
        CheckState {
            context: Some(String::from("ci/legacy")),
            state: Some(state.to_owned()),
            ..CheckState::default()
        }
    }

    fn said(viewed: &Viewed, merges: Merges) -> Option<PrSaid> {
        pr_said(viewed, "abc", merges).unwrap_or_else(|why| unreachable!("{why}"))
    }

    #[test]
    fn checks_that_passed_are_met_only_when_the_factory_merges() {
        let viewed = Viewed {
            status_check_rollup: vec![run(Some("SUCCESS")), status("SUCCESS")],
            ..open("abc")
        };
        assert_eq!(said(&viewed, Merges::Factory), Some(PrSaid::ChecksPassed));
        assert_eq!(said(&viewed, Merges::Project), None);
    }

    #[test]
    fn a_pull_request_no_check_has_reported_on_yet_is_not_merged() {
        assert_eq!(said(&open("abc"), Merges::Factory), None);
    }

    #[test]
    fn skipped_and_neutral_checks_cannot_supply_the_pass_for_a_merge() {
        for conclusion in ["SKIPPED", "NEUTRAL"] {
            let mut viewed = Viewed {
                status_check_rollup: vec![run(Some(conclusion))],
                ..open("abc")
            };
            assert_eq!(
                said(&viewed, Merges::Factory),
                None,
                "{conclusion} needs another check to pass"
            );
            let why = super::not_yet(&viewed, viewed.number, Merges::Factory);
            assert!(
                why.contains("skipped") && why.contains("test"),
                "name the skipped check in the wait reason: {why}"
            );

            viewed.status_check_rollup.push(status("SUCCESS"));
            assert_eq!(
                said(&viewed, Merges::Factory),
                Some(PrSaid::ChecksPassed),
                "{conclusion} must allow a passing check to count"
            );
            viewed.status_check_rollup.push(status("PENDING"));
            assert_eq!(
                said(&viewed, Merges::Factory),
                None,
                "wait for pending checks"
            );
        }
    }

    #[test]
    fn a_wait_for_a_review_tells_of_checks_only_when_their_latest_runs_have_not_passed() {
        let began = |conclusion: &str, started: &str| CheckState {
            started_at: Some(started.to_owned()),
            ..run(Some(conclusion))
        };
        let shown = |first: &str, then: &str| {
            let viewed = Viewed {
                status_check_rollup: vec![
                    status("SUCCESS"),
                    began(first, "2026-01-02T03:04:05Z"),
                    began(then, "2026-01-02T04:04:05Z"),
                ],
                review_decision: Some(String::from("REVIEW_REQUIRED")),
                ..open("abc")
            };
            assert_eq!(said(&viewed, Merges::Factory), None);
            super::awaited_review(&viewed, 12, &[String::from("ada")], None, Merges::Factory)
        };
        let waits = "pull request #12 waits for an approving review by ada";
        assert_eq!(shown("CANCELLED", "SUCCESS"), waits);
        let cancelled = shown("SUCCESS", "CANCELLED");
        assert!(
            cancelled.starts_with(waits) && cancelled.contains("was cancelled"),
            "{cancelled}"
        );
    }

    #[test]
    fn skipped_checks_leave_only_the_failure_to_fix() {
        let viewed = Viewed {
            status_check_rollup: vec![run(Some("SKIPPED")), status("FAILURE")],
            ..open("abc")
        };
        assert!(
            matches!(said(&viewed, Merges::Factory), Some(PrSaid::ChecksFailed { checks, .. }) if checks.len() == 1 && checks[0].name == "ci/legacy"),
            "report only the failed check"
        );
    }

    #[test]
    fn a_check_still_running_or_cancelled_says_nothing_yet() {
        for waiting in [run(None), run(Some("CANCELLED")), status("PENDING")] {
            let viewed = Viewed {
                status_check_rollup: vec![run(Some("FAILURE")), waiting],
                ..open("abc")
            };
            assert_eq!(said(&viewed, Merges::Factory), None, "{viewed:?}");
        }
    }

    #[test]
    fn a_failed_check_is_named_with_its_link_and_an_old_style_status_counts_too() {
        let viewed = Viewed {
            status_check_rollup: vec![run(Some("FAILURE")), status("ERROR")],
            ..open("abc")
        };
        let Some(PrSaid::ChecksFailed { checks, .. }) = said(&viewed, Merges::Project) else {
            unreachable!("{viewed:?}");
        };
        assert_eq!(checks[0].name, "test");
        assert_eq!(checks[0].link.as_deref().and_then(job_of_link), Some("99"));
        assert_eq!(checks[1].name, "ci/legacy");
    }

    fn review(login: Option<&str>, state: &str, body: &str, commit: &str) -> Review {
        Review {
            author: login.map(|login| Author {
                login: login.to_owned(),
            }),
            body: body.to_owned(),
            state: state.to_owned(),
            commit: Some(Oid {
                oid: commit.to_owned(),
            }),
            ..Review::default()
        }
    }

    #[test]
    fn changes_requested_count_only_on_the_head_they_were_asked_of() {
        let request = |commit| review(Some("owner"), "CHANGES_REQUESTED", "rename it", commit);
        let viewed = Viewed {
            reviews: vec![request("old")],
            ..open("abc")
        };
        assert_eq!(said(&viewed, Merges::Project), None);
        let viewed = Viewed {
            reviews: vec![request("abc"), review(Some("owner"), "APPROVED", "", "old")],
            ..open("abc")
        };
        assert_eq!(
            said(&viewed, Merges::Project),
            Some(PrSaid::ChangesRequested {
                reviews: vec![String::from("owner: rename it")]
            })
        );
    }

    #[test]
    fn approving_or_dismissing_a_request_lets_the_same_head_land() {
        for state in ["APPROVED", "DISMISSED"] {
            let viewed = Viewed {
                reviews: vec![
                    review(Some("owner"), "CHANGES_REQUESTED", "rename it", "abc"),
                    review(Some("Owner"), state, "", "abc"),
                ],
                status_check_rollup: vec![status("SUCCESS")],
                ..open("abc")
            };
            assert_eq!(
                said(&viewed, Merges::Factory),
                Some(PrSaid::ChecksPassed),
                "{state} must retire the earlier request"
            );
            assert_eq!(said(&viewed, Merges::StackLander), None);
        }
    }

    #[test]
    fn a_comment_leaves_only_the_latest_request_to_fix() {
        let viewed = Viewed {
            reviews: vec![
                review(Some("owner"), "CHANGES_REQUESTED", "rename it", "abc"),
                review(Some("owner"), "APPROVED", "", "abc"),
                review(Some("owner"), "CHANGES_REQUESTED", "add tests", "abc"),
                review(Some("owner"), "COMMENTED", "thanks", "abc"),
            ],
            ..open("abc")
        };
        assert_eq!(
            said(&viewed, Merges::Factory),
            Some(PrSaid::ChangesRequested {
                reviews: vec![String::from("owner: add tests")]
            }),
            "keep the latest request through a comment and omit superseded reviews"
        );
    }

    #[test]
    fn one_deleted_reviewers_approval_cannot_clear_anothers_request() {
        for login in [None, Some("ghost"), Some("")] {
            let viewed = Viewed {
                reviews: vec![
                    review(login, "CHANGES_REQUESTED", "rename it", "abc"),
                    review(login, "APPROVED", "", "abc"),
                ],
                ..open("abc")
            };
            assert_eq!(
                said(&viewed, Merges::Project),
                Some(PrSaid::ChangesRequested {
                    reviews: vec![
                        String::from("someone: rename it"),
                        String::from("someone approved")
                    ]
                }),
                "keep reviews without an identifiable author separate ({login:?})"
            );
        }
    }

    #[test]
    fn merged_and_closed_win_over_everything_else() {
        let viewed = Viewed {
            state: String::from("MERGED"),
            merge_commit: Some(Oid {
                oid: String::from("m1"),
            }),
            head_ref_oid: String::from("other"),
            ..open("abc")
        };
        assert_eq!(
            said(&viewed, Merges::Project),
            Some(PrSaid::Merged {
                commit: String::from("m1")
            })
        );
        let viewed = Viewed {
            state: String::from("CLOSED"),
            ..open("abc")
        };
        assert_eq!(
            said(&viewed, Merges::Project),
            Some(PrSaid::Closed {
                comment: String::new()
            })
        );
    }

    #[test]
    fn a_merge_with_no_merge_commit_yet_is_not_taken_for_landed() {
        let viewed = Viewed {
            state: String::from("MERGED"),
            ..open("abc")
        };
        assert_eq!(
            pr_said(&viewed, "abc", Merges::Project),
            Err(String::from(MERGED_WITHOUT_COMMIT))
        );
    }

    #[test]
    fn a_head_someone_else_pushed_and_a_conflict_are_told_apart() {
        assert_eq!(
            said(&open("theirs"), Merges::Project),
            Some(PrSaid::Moved {
                head: String::from("theirs")
            })
        );
        let viewed = Viewed {
            mergeable: String::from("CONFLICTING"),
            ..open("abc")
        };
        assert_eq!(
            said(&viewed, Merges::Project),
            Some(PrSaid::CONFLICTS_ALONE)
        );
    }

    #[test]
    fn files_that_cannot_be_read_or_that_no_gate_saw_are_unknown() {
        use crate::git::{AUTHOR, Git};
        let git = Git::limited_to(std::time::Duration::from_secs(60));
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        git.run(dir, &["init", "-q", "-b", "main"]).unwrap();
        let commit = ["commit", "-q", "--allow-empty", "-m", "base"];
        git.run(dir, &[&AUTHOR[..], &commit].concat()).unwrap();
        let here = git.head(dir).unwrap();
        let missing = "a".repeat(40);
        let compared = |merge: &str, gated| MergedFiles::compared(&git, dir, merge, gated);
        assert_eq!(compared(&here, Some(&here)), MergedFiles::SameAsGated);
        assert_eq!(compared(&here, None), MergedFiles::Unknown);
        assert_eq!(compared(&here, Some(&missing)), MergedFiles::Unknown);
        assert_eq!(compared(&missing, Some(&here)), MergedFiles::Unknown);
    }

    #[test]
    fn a_probe_argument_is_a_number_a_head_and_the_attempt_asking() {
        assert_eq!(parse_pr_arg("12@abc"), Ok((12, "abc")));
        assert_eq!(parse_pr_arg("12@abc/t7.a2"), Ok((12, "abc")));
        let asked_for = pr_arg(12, "abc", UnitId(7), 2);
        assert_eq!(unit_of_pr_arg(&asked_for), Some(UnitId(7)));
        assert_eq!(unit_of_pr_arg("12@abc"), None);
        assert!(parse_pr_arg("12@abc/").is_err());
        assert!(parse_pr_arg("12@/t7.a2").is_err());
        assert!(parse_pr_arg("12").is_err());
        assert!(parse_pr_arg("x@abc").is_err());
        assert!(parse_pr_arg("12@").is_err());
    }
}

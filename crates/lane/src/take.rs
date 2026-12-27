use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracker::{
    Brought, Claim, HeldByLevel, KeptPriority, LabelFilter, Outside, ParkedIssue, QueueCap,
    Tracker, Unit, Wait,
};

use crate::fence::Site;
use crate::git::Git;
use crate::issues::{GITHUB_KEY_PREFIX, Listed, PassedOver, take_queued_issue};
use crate::{Gh, Repo};

pub const QUEUE_KIND: &str = "queue";

pub type TakeFn = Arc<dyn Fn(&mut Take<'_>) -> Result<Took, TakeFailed> + Send + Sync>;

#[derive(Debug, thiserror::Error)]
pub enum TakeFailed {
    #[error(transparent)]
    Store(#[from] tracker::Error),
    #[error("{0}")]
    Tracker(String),
    #[error("{0}")]
    GithubCall(String),
    #[error("{why}")]
    RateLimited { until: Timestamp, why: String },
    #[error("{why}")]
    Unanswered { said: String, why: String },
}

impl From<String> for TakeFailed {
    fn from(why: String) -> TakeFailed {
        TakeFailed::Tracker(why)
    }
}

impl From<crate::Error> for TakeFailed {
    fn from(error: crate::Error) -> TakeFailed {
        if let Some(said) = error.unanswered() {
            return TakeFailed::Unanswered {
                said,
                why: error.to_string(),
            };
        }
        match &error {
            crate::Error::Tool(crate::git::ToolError::RateLimited { until, .. }) => {
                TakeFailed::RateLimited {
                    until: *until,
                    why: error.to_string(),
                }
            }
            _ if error.is_a_failed_github_call() => TakeFailed::GithubCall(error.to_string()),
            _ => TakeFailed::Tracker(error.to_string()),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum PassedOnGithub {
    #[default]
    Nothing,
    Unasked,
    Failed {
        why: String,
    },
}

impl PassedOnGithub {
    pub(crate) fn unasked(&mut self) {
        if *self == PassedOnGithub::Nothing {
            *self = PassedOnGithub::Unasked;
        }
    }

    pub(crate) fn over(&mut self, failed: &TakeFailed) {
        match failed {
            TakeFailed::GithubCall(why) | TakeFailed::Unanswered { why, .. } => {
                if !matches!(self, PassedOnGithub::Failed { .. }) {
                    *self = PassedOnGithub::Failed { why: why.clone() };
                }
            }
            TakeFailed::RateLimited { .. } => self.unasked(),
            TakeFailed::Store(_) | TakeFailed::Tracker(_) => {}
        }
    }
}

#[derive(Clone)]
pub struct LaneKind {
    name: String,
    take: TakeFn,
    issues: Option<crate::IssueQueue>,
    takes_only_queued_units: bool,
    unit_kinds: Option<Vec<String>>,
}

impl LaneKind {
    pub fn new(
        name: &str,
        take: impl Fn(&mut Take<'_>) -> Result<Took, TakeFailed> + Send + Sync + 'static,
    ) -> LaneKind {
        LaneKind {
            name: name.to_owned(),
            take: Arc::new(take),
            issues: None,
            takes_only_queued_units: false,
            unit_kinds: None,
        }
    }

    pub fn issues(name: &str, queue: crate::IssueQueue) -> LaneKind {
        let mut lane = Self::new(name, move |take| queue.take(take));
        lane.issues = Some(queue);
        lane.unit_kinds = Some(vec![queue.kind.to_owned()]);
        lane
    }

    pub fn issue_to_claim(
        &self,
        unit: &tracker::Unit,
        root: &Path,
    ) -> Result<Option<String>, String> {
        if let Some(queue) = self.issues
            && unit.kind == queue.kind
            && let Some(at) = unit.key.as_deref().and_then(crate::issues::issue_of_key)
        {
            let repo = (queue.repository)(root)?;
            if repo != at.repo {
                return Err(format!(
                    "{} belongs to another repository, expected {repo}",
                    at.key()
                ));
            }
            match unit.state {
                machines::unit::State::Queued => Ok(Some(at.key())),
                machines::unit::State::Stuck | machines::unit::State::Parked => Err(format!(
                    "requeue or unpark unit {} before taking {} so the factory can claim it on GitHub",
                    unit.id,
                    at.key()
                )),
                _ => Ok(None),
            }
        } else {
            Ok(None)
        }
    }

    pub fn queue() -> LaneKind {
        LaneKind {
            takes_only_queued_units: true,
            ..LaneKind::new(QUEUE_KIND, |take| take.queued(&LabelFilter::default()))
        }
    }

    pub fn queued(name: &str, kinds: &[&str]) -> LaneKind {
        let kinds: Vec<String> = kinds.iter().map(|&kind| kind.to_owned()).collect();
        LaneKind {
            takes_only_queued_units: true,
            unit_kinds: Some(kinds.clone()),
            ..LaneKind::new(name, move |take| take.queued_of_kinds(&kinds))
        }
    }

    pub fn work_is_listed(&self) -> bool {
        self.takes_only_queued_units || self.issues.is_some()
    }

    pub(crate) fn takes_only_queued_units(&self) -> bool {
        self.takes_only_queued_units
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn unit_kinds(&self) -> Option<&[String]> {
        self.unit_kinds.as_deref()
    }

    pub fn issue_queue(&self) -> Option<crate::IssueQueue> {
        self.issues
    }

    pub fn take(&self, take: &mut Take<'_>) -> Result<Took, TakeFailed> {
        (self.take)(take)
    }
}

impl std::fmt::Debug for LaneKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LaneKind")
            .field("name", &self.name)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Took {
    Claimed(Box<Claim>),
    Nothing(Wait),
}

impl From<Result<Claim, Wait>> for Took {
    fn from(claimed: Result<Claim, Wait>) -> Took {
        match claimed {
            Ok(claim) => Took::Claimed(Box::new(claim)),
            Err(wait) => Took::Nothing(wait),
        }
    }
}

pub struct Take<'a> {
    pub(crate) store: &'a mut Store,
    pub(crate) holder: &'a str,
    pub(crate) ttl: SignedDuration,
    pub(crate) now: Timestamp,
    pub(crate) labels: &'a LabelFilter,
    pub(crate) max_attempts: u32,
    pub(crate) queue_cap: QueueCap,
    pub(crate) too_long: Vec<String>,
    pub(crate) among: Option<&'a [tracker::UnitId]>,
    pub(crate) works_on: Option<os::Build>,
    pub(crate) held_by_level: HeldByLevel,
    pub(crate) new_under_their_level: BTreeMap<String, String>,
    pub(crate) repo: &'a Repo,
    pub(crate) git_limit: Duration,
    pub(crate) gh: &'a Gh,
    pub(crate) only_key: Option<&'a str>,
    pub(crate) brings: Option<&'a Brought>,
    pub(crate) passed_over: Option<(&'a mut PassedOver, &'a dyn crate::Clock)>,
    pub(crate) listed: Listed,
    pub(crate) approved_by_others: Option<BTreeSet<u64>>,
    pub(crate) passed_on_github: PassedOnGithub,
    pub(crate) passed_over_a_queued_issue: bool,
    pub(crate) notice: String,
}

impl<'a> Take<'a> {
    pub(crate) fn listed(&self) -> Listed {
        self.listed
    }

    pub fn queued(&mut self, kind: &LabelFilter) -> Result<Took, TakeFailed> {
        self.queued_under(kind, None)
    }

    pub fn queued_of_kinds(&mut self, kinds: &[String]) -> Result<Took, TakeFailed> {
        self.queued_under(&LabelFilter::default(), Some(kinds))
    }

    fn queued_under(
        &mut self,
        labels: &LabelFilter,
        kinds: Option<&[String]>,
    ) -> Result<Took, TakeFailed> {
        if self.only_key.is_some() {
            return Ok(Took::Nothing(Wait::Empty));
        }
        let Some(labels) = self.labels.narrowed_by(labels) else {
            return Ok(Took::Nothing(Wait::OnlyOtherLabels {
                queued: queued_count(self.store)?,
            }));
        };
        let unfenced = Tracker::new(self.store)
            .with_labels(labels.clone())
            .with_too_long(self.too_long.clone())
            .with_only_units(self.among)
            .with_only_kinds(kinds)
            .with_held_by_level(&self.held_by_level)
            .queued_unfenced(GITHUB_KEY_PREFIX, self.now)?;
        if !unfenced.is_empty()
            && let Some(full) = self.landing_queue_full()?
        {
            return Ok(Took::Nothing(full));
        }
        for unit in &unfenced {
            let took = take_queued_issue(self, unit);
            if let Err(failed) = &took {
                self.passed_on_github.over(failed);
            }
            match took {
                Ok(Some(took)) => return Ok(took),
                Ok(None) => {}
                Err(TakeFailed::Tracker(why) | TakeFailed::GithubCall(why)) => {
                    crate::unread::some_left_unread();
                    self.passed_over_a_queued_issue = true;
                    tracing::warn!(
                        name: "take.queued_issue_passed_over",
                        unit = unit.id.0,
                        key = unit.key,
                        why,
                        "take.queued_issue_passed_over"
                    );
                }
                Err(TakeFailed::RateLimited { until, why }) => {
                    self.passed_over_a_queued_issue = true;
                    tracing::info!(
                        name: "take.queued_issues_wait_out_github",
                        unit = unit.id.0,
                        key = unit.key,
                        until = %until,
                        why,
                        "take.queued_issues_wait_out_github"
                    );
                    break;
                }
                Err(failed) => return Err(failed),
            }
        }
        Tracker::new(self.store)
            .with_max_attempts(self.max_attempts)
            .with_queue_cap(self.queue_cap)
            .with_labels(labels)
            .with_too_long(self.too_long.clone())
            .with_only_units(self.among)
            .working_on(self.works_on.clone())
            .with_fenced_keys(GITHUB_KEY_PREFIX)
            .with_only_kinds(kinds)
            .with_held_by_level(&self.held_by_level)
            .claim(self.holder, self.ttl, self.now)
            .map(Took::from)
            .map_err(TakeFailed::from)
    }

    pub fn claim_first(
        &mut self,
        candidates: impl IntoIterator<Item = Outside>,
    ) -> Result<Took, TakeFailed> {
        let candidates: Vec<Outside> = candidates
            .into_iter()
            .filter(|candidate| self.only_key.is_none_or(|key| candidate.key == key))
            .collect();
        self.listed.other += u32::try_from(candidates.len()).unwrap_or(u32::MAX);
        let (holder, ttl, now) = (self.holder, self.ttl, self.now);
        self.tracker()
            .claim_outside(holder, ttl, now, &candidates)
            .map(Took::from)
            .map_err(TakeFailed::from)
    }

    pub(crate) fn landing_queue_full(&mut self) -> Result<Option<Wait>, tracker::Error> {
        let now = self.now;
        self.tracker().landing_queue_full(now)
    }

    pub(crate) fn tracker(&mut self) -> Tracker<'_> {
        let by_key = self.by_key();
        Tracker::new(self.store)
            .with_max_attempts(self.max_attempts)
            .with_queue_cap(self.queue_cap)
            .with_labels(self.labels.clone())
            .with_too_long(self.too_long.clone())
            .with_only_units(self.among)
            .with_parked_issues(by_key)
            .bringing(self.brings.cloned())
            .working_on(self.works_on.clone())
            .with_held_by_level(&self.held_by_level)
    }

    pub(crate) fn is_under_its_level(
        &mut self,
        key: &str,
        unit: Option<&Unit>,
        kind: &str,
    ) -> bool {
        let kind = unit.map_or(kind, |unit| &unit.kind);
        let Some(why) = self.held_by_level.why(unit.map(|unit| unit.id), kind) else {
            return false;
        };
        if unit.is_none() {
            self.new_under_their_level
                .insert(key.to_owned(), why.to_owned());
        }
        true
    }

    pub(crate) fn may_claim(&self, unit: Option<tracker::UnitId>) -> bool {
        self.among
            .is_none_or(|among| unit.is_some_and(|unit| among.contains(&unit)))
    }

    pub(crate) fn site(&self) -> Site<'a> {
        Site {
            git: Git::limited_to(self.git_limit),
            gh: self.gh,
            repo: self.repo,
            now: self.now,
        }
    }

    pub fn by_key(&self) -> bool {
        self.only_key.is_some()
    }

    pub fn is_of_a_wish(&mut self) -> Result<bool, tracker::Error> {
        match self.only_key {
            Some(key) => Tracker::new(self.store).is_a_wish_of(self.holder, key),
            None => Ok(false),
        }
    }

    pub fn holder(&self) -> &str {
        self.holder
    }

    pub fn now(&self) -> Timestamp {
        self.now
    }

    pub fn checkout(&self) -> &Path {
        &self.repo.root
    }

    pub fn gh(&self) -> &Gh {
        self.gh
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct InLine {
    queued: Vec<(i64, i64)>,
    kept: Vec<KeptPriority>,
    parked: Vec<ParkedIssue>,
}

pub(crate) fn in_line(store: &Store, now: Timestamp) -> Result<InLine, tracker::Error> {
    let sql = store.sql()?;
    let mut statement =
        sql.prepare("SELECT id, priority FROM unit WHERE state = 'queued' ORDER BY id")?;
    let queued = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let kept = tracker::kept_priorities(sql)?;
    let parked = tracker::parked_issues(sql, now)?;
    Ok(InLine {
        queued,
        kept,
        parked,
    })
}

fn queued_count(store: &Store) -> Result<u32, tracker::Error> {
    let queued: i64 = store.sql()?.query_row(
        "SELECT count(*) FROM unit WHERE state = 'queued'",
        [],
        |row| row.get(0),
    )?;
    Ok(u32::try_from(queued).unwrap_or(u32::MAX))
}

pub struct ByKey<'a> {
    pub key: &'a str,
    pub holder: &'a str,
    pub ttl: SignedDuration,
    pub now: Timestamp,
    pub max_attempts: u32,
    pub repo: &'a Repo,
    pub git_limit: Duration,
    pub gh: &'a Gh,
    pub held_by_level: &'a HeldByLevel,
}

thread_local! {
    static TAKING_BY_KEY: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn taking_by_key() -> bool {
    TAKING_BY_KEY.get()
}

struct RestoreTake(bool);

impl Drop for RestoreTake {
    fn drop(&mut self) {
        TAKING_BY_KEY.set(self.0);
    }
}

pub fn take_by_key(
    store: &mut Store,
    kinds: &[LaneKind],
    by_key: &ByKey<'_>,
) -> Result<Took, TakeFailed> {
    take_by_key_bringing(store, kinds, by_key, None)
}

pub fn take_by_key_bringing(
    store: &mut Store,
    kinds: &[LaneKind],
    by_key: &ByKey<'_>,
    brings: Option<&Brought>,
) -> Result<Took, TakeFailed> {
    take_by_key_with_notice(store, kinds, by_key, brings).map(|(took, _)| took)
}

pub fn take_by_key_with_notice(
    store: &mut Store,
    kinds: &[LaneKind],
    by_key: &ByKey<'_>,
    brings: Option<&Brought>,
) -> Result<(Took, String), TakeFailed> {
    let _restore = RestoreTake(TAKING_BY_KEY.replace(true));
    let labels = LabelFilter::default();
    let mut nothing = Wait::Empty;
    for kind in kinds {
        let mut take = Take {
            store,
            holder: by_key.holder,
            ttl: by_key.ttl,
            now: by_key.now,
            labels: &labels,
            max_attempts: by_key.max_attempts,
            queue_cap: QueueCap::Factorys(u32::MAX),
            too_long: Vec::new(),
            among: None,
            works_on: None,
            held_by_level: by_key.held_by_level.clone(),
            new_under_their_level: BTreeMap::new(),
            repo: by_key.repo,
            git_limit: by_key.git_limit,
            gh: by_key.gh,
            only_key: Some(by_key.key),
            brings,
            passed_over: None,
            listed: Listed::default(),
            approved_by_others: None,
            passed_on_github: PassedOnGithub::default(),
            passed_over_a_queued_issue: false,
            notice: String::new(),
        };
        match kind.take(&mut take)? {
            claimed @ Took::Claimed(_) => return Ok((claimed, take.notice)),
            Took::Nothing(wait @ Wait::UnderTheirLevel { .. }) => nothing = wait,
            Took::Nothing(_) => {
                if let Some(why) = take.new_under_their_level.into_values().next() {
                    nothing = Wait::UnderTheirLevel { queued: 1, why };
                }
            }
        }
    }
    Ok((Took::Nothing(nothing), String::new()))
}

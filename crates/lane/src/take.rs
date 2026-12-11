use std::path::Path;
use std::sync::Arc;

use jiff::{SignedDuration, Timestamp};
use store::Store;
use tracker::{Claim, LabelFilter, Outside, Tracker, Wait};

use crate::Gh;

pub const QUEUE_KIND: &str = "queue";

pub type TakeFn = Arc<dyn Fn(&mut Take<'_>) -> Result<Took, TakeFailed>>;

#[derive(Debug, thiserror::Error)]
pub enum TakeFailed {
    #[error(transparent)]
    Store(#[from] tracker::Error),
    #[error("{0}")]
    Tracker(String),
}

impl From<String> for TakeFailed {
    fn from(why: String) -> TakeFailed {
        TakeFailed::Tracker(why)
    }
}

impl From<crate::Error> for TakeFailed {
    fn from(error: crate::Error) -> TakeFailed {
        TakeFailed::Tracker(error.to_string())
    }
}

#[derive(Clone)]
pub struct LaneKind {
    name: String,
    take: TakeFn,
}

impl LaneKind {
    pub fn new(
        name: &str,
        take: impl Fn(&mut Take<'_>) -> Result<Took, TakeFailed> + 'static,
    ) -> LaneKind {
        LaneKind {
            name: name.to_owned(),
            take: Arc::new(take),
        }
    }

    pub fn queue() -> LaneKind {
        LaneKind::new(QUEUE_KIND, |take| take.queued(&LabelFilter::default()))
    }

    pub fn name(&self) -> &str {
        &self.name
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
    pub(crate) queue_cap: u32,
    pub(crate) too_long: Vec<String>,
    pub(crate) checkout: &'a Path,
    pub(crate) gh: &'a Gh,
}

impl Take<'_> {
    pub fn queued(&mut self, kind: &LabelFilter) -> Result<Took, TakeFailed> {
        let Some(labels) = self.labels.narrowed_by(kind) else {
            return Ok(Took::Nothing(Wait::OnlyOtherLabels {
                queued: queued_count(self.store)?,
            }));
        };
        Tracker::new(self.store)
            .with_max_attempts(self.max_attempts)
            .with_queue_cap(self.queue_cap)
            .with_labels(labels)
            .with_too_long(self.too_long.clone())
            .claim(self.holder, self.ttl, self.now)
            .map(Took::from)
            .map_err(TakeFailed::from)
    }

    pub fn claim_first(
        &mut self,
        candidates: impl IntoIterator<Item = Outside>,
    ) -> Result<Took, TakeFailed> {
        let candidates: Vec<Outside> = candidates.into_iter().collect();
        Tracker::new(self.store)
            .with_max_attempts(self.max_attempts)
            .with_queue_cap(self.queue_cap)
            .with_labels(self.labels.clone())
            .with_too_long(self.too_long.clone())
            .claim_outside(self.holder, self.ttl, self.now, &candidates)
            .map(Took::from)
            .map_err(TakeFailed::from)
    }

    pub fn holder(&self) -> &str {
        self.holder
    }

    pub fn now(&self) -> Timestamp {
        self.now
    }

    pub fn checkout(&self) -> &Path {
        self.checkout
    }

    pub fn gh(&self) -> &Gh {
        self.gh
    }
}

fn queued_count(store: &Store) -> Result<u32, tracker::Error> {
    let queued: i64 = store.sql().query_row(
        "SELECT count(*) FROM unit WHERE state = 'queued'",
        [],
        |row| row.get(0),
    )?;
    Ok(u32::try_from(queued).unwrap_or(u32::MAX))
}

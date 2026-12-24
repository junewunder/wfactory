mod copied;
mod forget;
mod holders;
mod printed;
mod whose;

use std::path::Path;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use logdb::Reader;

pub use self::copied::{COPIED_CALLS, COPIED_EVENTS};
pub(crate) use self::forget::{Forgot, FromPlace, Which, forget};
pub use self::printed::PRINTED;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub sessions: Vec<String>,
    pub attempt: Option<(i64, i64)>,
    pub first: Option<Timestamp>,
    pub last: Option<Timestamp>,
    pub bytes: u64,
}

pub type Goes<'a> = dyn Fn(&Held) -> bool + 'a;

#[derive(Debug, Clone, Copy)]
pub struct Place {
    pub name: &'static str,
    pub path: &'static str,
    pub holds: &'static str,
    pub typed_by_a_person: bool,
    pub count: fn(&Path) -> anyhow::Result<Vec<Held>>,
    pub remove: fn(&Path, &Goes<'_>) -> anyhow::Result<()>,
}

const OWN: &[Place] = &[COPIED_CALLS, PRINTED];

pub trait Keeping {
    const ADDED: &'static [Place] = &[];
    const FORGET_AFTER: Option<SignedDuration> = None;
}

pub(crate) fn places<K: Keeping>() -> impl Iterator<Item = &'static Place> + Clone {
    OWN.iter().chain(K::ADDED)
}

struct Opened {
    reader: Reader,
    has_store: bool,
}

fn open(state_dir: &Path) -> anyhow::Result<Option<Opened>> {
    let log = wf::log_path(state_dir);
    if !log.try_exists()? {
        return Ok(None);
    }
    let store = state_dir.join(wf::DATABASE_FILE);
    let store = store.try_exists()?.then_some(store);
    let reader = Reader::open(&log, store.as_deref())
        .with_context(|| format!("cannot read the log at {}", log.display()))?;
    Ok(Some(Opened {
        reader,
        has_store: store.is_some(),
    }))
}

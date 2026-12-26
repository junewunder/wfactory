mod copied;
mod forget;
mod holders;
mod job_output;
mod lane_output;
mod launches;
mod logged_words;
mod printed;
mod prompts;
mod refusals;
mod refused_calls;
mod units;
mod whose;

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use logdb::Reader;

use crate::export::Figures;
use crate::harness::Part;
use crate::kept_facts::SESSION_FACTS;
use crate::search::SEARCH_INDEX;
use crate::week::Section;

pub use self::copied::{COPIED_CALLS, COPIED_EVENTS};
pub(crate) use self::forget::{Forgot, FromPlace, Which, forget};
pub use self::job_output::JOB_OUTPUT;
pub use self::lane_output::LANE_OUTPUT;
pub use self::logged_words::{LOGGED_WORDS, WORDS_IN_EVENTS, WORDS_IN_SPANS};
pub use self::printed::PRINTED;
pub use self::prompts::PROMPTS;
pub use self::refusals::REFUSALS;
pub use self::refused_calls::REFUSED_CALLS;
pub use self::units::units_sessions_took;
pub(crate) use self::units::{Worked, units_of_sessions};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SharedRow {
    Logged(logdb::Row),
    Message(i64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub sessions: Vec<String>,
    pub unit: Option<i64>,
    pub first: Option<Timestamp>,
    pub last: Option<Timestamp>,
    pub bytes: u64,
    pub shared_bytes: BTreeMap<SharedRow, u64>,
    pub whole_file: Option<PathBuf>,
}

impl Held {
    pub fn of_file(
        path: &Path,
        sessions: Vec<String>,
        unit: Option<i64>,
    ) -> anyhow::Result<Option<Held>> {
        let about = match std::fs::metadata(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            about => about.with_context(|| format!("cannot look at {}", path.display()))?,
        };
        let written = Timestamp::try_from(about.modified()?)?;
        Ok(Some(Held {
            sessions,
            unit,
            first: Some(written),
            last: Some(written),
            bytes: about.len(),
            shared_bytes: BTreeMap::new(),
            whole_file: Some(path.to_owned()),
        }))
    }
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

const OWN: &[Place] = &[
    COPIED_CALLS,
    LOGGED_WORDS,
    REFUSALS,
    REFUSED_CALLS,
    PRINTED,
    JOB_OUTPUT,
    LANE_OUTPUT,
    PROMPTS,
    SEARCH_INDEX,
    SESSION_FACTS,
];

pub trait Keeping {
    const HARNESS: &'static [Part] = &[];
    const ADDED: &'static [Place] = &[];
    const FIGURES: &'static [Figures] = &[];
    const FORGET_AFTER: Option<SignedDuration> = None;
    const WEEK: &'static [Section] = &[];
}

pub(crate) fn places<K: Keeping>() -> impl Iterator<Item = &'static Place> + Clone {
    OWN.iter().chain(K::ADDED)
}

pub struct Threads(whose::Whose);

impl Threads {
    pub fn read(state_dir: &Path) -> anyhow::Result<Threads> {
        Ok(Threads(match open(state_dir)? {
            Some(opened) => whose::Whose::read(&opened)?,
            None => whose::Whose::default(),
        }))
    }

    pub fn sessions_of(&self, thread: &str) -> Vec<String> {
        self.0.of_thread(thread)
    }
}

pub fn unit_a_lanes_session_ran_for(
    state_dir: &Path,
    session: &str,
) -> anyhow::Result<Option<i64>> {
    let Some(opened) = open(state_dir)? else {
        return Ok(None);
    };
    match whose::Whose::read(&opened)?.unit_of(session) {
        None => whose::unit_of_the_apps_own_id(&opened, session),
        known => Ok(known),
    }
}

struct Opened {
    reader: Reader,
    has_store: bool,
}

impl Opened {
    fn store_has(&self, table: &str) -> anyhow::Result<bool> {
        Ok(self.has_store && store_has(&self.reader, table)?)
    }
}

pub(crate) fn store_has(reader: &Reader, table: &str) -> anyhow::Result<bool> {
    let named =
        format!("SELECT 1 FROM state.sqlite_master WHERE type = 'table' AND name = '{table}'");
    Ok(!reader.query(&named)?.rows.is_empty())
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

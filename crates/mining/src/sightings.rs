use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::fs::File;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::Context;
use machines::Machine;
use machines::unit::Event;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use store::Store;
use wf::{Timestamp, Unit, UnitId, UnitState};

use crate::shared_fixes::{Carried, SharedFix, lines_in_words, read_work, shared_by};
use crate::unit_work::{NamedUnit, Unread};

const SIGHTINGS_FOLDER: &str = "friction";
const SIGHTINGS_FILE: &str = "sightings.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Sighting {
    title: String,
    name: String,
    path: String,
    lines: Vec<String>,
    first_seen: Timestamp,
    units: Vec<NamedUnit>,
    joined: Vec<Joined>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Joined {
    #[serde(flatten)]
    unit: NamedUnit,
    claimed_at: Timestamp,
    seen_at: Timestamp,
}

pub fn sight(root: &Path, state_dir: &Path, units: &[Unit], now: Timestamp) -> anyhow::Result<()> {
    let (carried, unread) = read_work(root, state_dir, units, None)?;
    let store = Store::open_to_read(&state_dir.join(wf::DATABASE_FILE))?;
    let mut kept = Kept::open(state_dir)?;
    let joined = kept.join(&carried, &store, now)?;
    let new = kept.not_seen_before(shared_by(&carried), now);
    if joined || !new.is_empty() {
        kept.save(new)?;
    }
    if unread.is_empty() {
        return Ok(());
    }
    let unread: Vec<String> = unread.iter().map(Unread::human).collect();
    anyhow::bail!(unread.join("\n"))
}

fn first_claimed_at(store: &Store, unit: UnitId) -> anyhow::Result<Timestamp> {
    let at: Option<i64> = store.sql()?.query_row(
        "SELECT min(at) FROM transition WHERE machine = ?1 AND subject = ?2 AND event = ?3",
        params![UnitState::NAME, unit.0, Event::Claim.to_string()],
        |row| row.get(0),
    )?;
    let at = at.with_context(|| format!("unit {unit} is in flight, and no claim of it is kept"))?;
    Ok(Timestamp::from_millisecond(at)?)
}

fn read(path: &Path) -> anyhow::Result<Vec<Sighting>> {
    let text = match std::fs::read(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        read => read.with_context(|| format!("cannot read {}", path.display()))?,
    };
    serde_json::from_slice(&text).with_context(|| {
        format!(
            "{} does not hold the shared fixes seen so far: move it away to start again",
            path.display()
        )
    })
}

struct Kept {
    path: PathBuf,
    sightings: Vec<Sighting>,
    _locked_folder: File,
}

impl Kept {
    fn open(state_dir: &Path) -> anyhow::Result<Kept> {
        let folder = state_dir.join(SIGHTINGS_FOLDER);
        std::fs::create_dir_all(&folder)
            .with_context(|| format!("cannot create {}", folder.display()))?;
        let locked_folder = File::open(&folder)
            .and_then(|opened| opened.lock().map(|()| opened))
            .with_context(|| format!("cannot lock {}", folder.display()))?;
        let path = folder.join(SIGHTINGS_FILE);
        Ok(Kept {
            sightings: read(&path)?,
            path,
            _locked_folder: locked_folder,
        })
    }

    fn join(&mut self, carried: &[Carried], store: &Store, now: Timestamp) -> anyhow::Result<bool> {
        let mut any = false;
        for sighting in &mut self.sightings {
            for work in carried {
                if sighting.names(work.unit.unit) || !work.adds(&sighting.path, &sighting.lines) {
                    continue;
                }
                sighting.joined.push(Joined {
                    unit: work.unit.clone(),
                    claimed_at: first_claimed_at(store, work.unit.unit)?,
                    seen_at: now,
                });
                any = true;
            }
        }
        Ok(any)
    }

    fn not_seen_before(&self, found: Vec<SharedFix>, now: Timestamp) -> Vec<Sighting> {
        let mut seen: BTreeSet<String> = self
            .sightings
            .iter()
            .map(|sighting| sighting.name.clone())
            .collect();
        found
            .into_iter()
            .filter(|fix| seen.insert(fix.name.clone()))
            .map(|fix| Sighting {
                title: fix.title,
                name: fix.name,
                path: fix.path,
                lines: fix.lines,
                first_seen: now,
                units: fix.units,
                joined: Vec::new(),
            })
            .collect()
    }

    fn save(mut self, new: Vec<Sighting>) -> anyhow::Result<()> {
        let known = self.sightings.len();
        self.sightings.extend(new);
        let partial = self.path.with_extension("partial");
        std::fs::write(&partial, serde_json::to_string(&self.sightings)?)
            .and_then(|()| std::fs::rename(&partial, &self.path))
            .with_context(|| format!("cannot write {}", self.path.display()))?;
        for sighting in &self.sightings[known..] {
            let units: Vec<UnitId> = sighting.units.iter().map(|unit| unit.unit).collect();
            tracing::info!(
                name: "friction.first_seen",
                friction = sighting.name,
                path = sighting.path,
                units = %serde_json::to_string(&units)?,
                "friction.first_seen"
            );
        }
        Ok(())
    }
}

impl Sighting {
    fn names(&self, unit: UnitId) -> bool {
        let joined = self.joined.iter().map(|joined| &joined.unit);
        self.units.iter().chain(joined).any(|one| one.unit == unit)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct News {
    seen: Vec<Seen>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Seen {
    title: String,
    name: String,
    path: String,
    lines: Vec<String>,
    first_seen: Timestamp,
    units: Vec<NamedUnit>,
    started_after: Vec<Joined>,
    started_before_and_joined_later: Vec<Joined>,
}

impl From<Sighting> for Seen {
    fn from(sighting: Sighting) -> Seen {
        let (started_after, started_before_and_joined_later) = sighting
            .joined
            .into_iter()
            .partition(|joined| joined.claimed_at > sighting.first_seen);
        Seen {
            title: sighting.title,
            name: sighting.name,
            path: sighting.path,
            lines: sighting.lines,
            first_seen: sighting.first_seen,
            units: sighting.units,
            started_after,
            started_before_and_joined_later,
        }
    }
}

impl News {
    pub fn read(state_dir: &Path, since: Option<Timestamp>) -> anyhow::Result<News> {
        let mut seen: Vec<Seen> = read(&state_dir.join(SIGHTINGS_FOLDER).join(SIGHTINGS_FILE))?
            .into_iter()
            .filter(|sighting| since.is_none_or(|since| sighting.first_seen >= since))
            .map(Seen::from)
            .collect();
        seen.sort_by_key(|seen| Reverse(seen.first_seen));
        Ok(News { seen })
    }

    pub fn human(&self) -> String {
        if self.seen.is_empty() {
            return String::from("no shared fix was first seen in this period");
        }
        let seen: Vec<String> = self.seen.iter().map(Seen::human).collect();
        seen.join("\n\n")
    }
}

impl Seen {
    fn human(&self) -> String {
        let carrying: Vec<String> = self.units.iter().map(NamedUnit::human).collect();
        let mut said = vec![
            format!("{} ({})", self.title, self.name),
            format!("  file: {}", self.path),
            format!("  first seen: {}", in_words(self.first_seen)),
            format!("  units then: {}", carrying.join(", ")),
        ];
        for (when, joined) in [
            ("started after that", &self.started_after),
            (
                "started before that, seen with it later",
                &self.started_before_and_joined_later,
            ),
        ] {
            if !joined.is_empty() {
                let joined: Vec<String> = joined.iter().map(Joined::human).collect();
                said.push(format!("  {when}: {}", joined.join(", ")));
            }
        }
        said.extend(lines_in_words(&self.lines));
        said.join("\n")
    }
}

impl Joined {
    fn human(&self) -> String {
        format!(
            "{}, claimed {}",
            self.unit.human(),
            in_words(self.claimed_at)
        )
    }
}

fn in_words(at: Timestamp) -> String {
    at.strftime("%Y-%m-%d %H:%M UTC").to_string()
}

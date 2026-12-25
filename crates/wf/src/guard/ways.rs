use std::collections::BTreeMap;
use std::path::Path;

use jiff::Timestamp;
use machines::Machine;
use machines::guard_way::{Event as Change, State};
use serde::{Deserialize, Serialize};

use super::packs::{Declared, Way};
use super::refusals::AllowedBy;
use crate::hook::kept::KeptForSession;

pub const DIR: &str = "guard-ways";
const OF_EVERY_SESSION: &str = "every-session";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SetHere {
    #[serde(with = "super::by_name")]
    state: State,
    way: Way,
    code_said: Way,
    by: String,
    why: String,
    at: Timestamp,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ways(BTreeMap<String, SetHere>);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Ended {
    pub guard: String,
    pub was: Way,
    pub code_said: Way,
    pub code_says: Option<Way>,
    pub by: String,
    pub why: String,
    pub at: Timestamp,
}

impl SetHere {
    fn holds(&self) -> bool {
        matches!(self.state, State::StrictHere | State::WatchingHere)
    }

    fn moves(&mut self, guard: &str, change: Change) -> Result<(), machines::Illegal> {
        let from = self.state;
        self.state = machines::step(from, change)?;
        tracing::info!(name: "guard.way", machine = State::NAME, guard, from = %from, event = %change, to = %self.state, by = self.by, why = self.why, "guard.way");
        Ok(())
    }
}

fn file_in(state_dir: &Path) -> KeptForSession {
    KeptForSession::in_folder(state_dir, DIR, OF_EVERY_SESSION)
}

impl Ways {
    pub fn read(state_dir: &Path) -> anyhow::Result<Ways> {
        file_in(state_dir).read().map(Ways)
    }

    pub fn way_here(&self, guard: &str, code_says: Way) -> Option<Way> {
        self.0
            .get(guard)
            .filter(|set| set.holds() && set.code_said == code_says)
            .map(|set| set.way)
    }

    fn end_what_the_code_changed(&mut self, declared: &Declared) -> anyhow::Result<()> {
        for (guard, set) in &mut self.0 {
            let is_changed = declared.is_dropped_by_name(guard)
                || declared
                    .way_of(guard)
                    .is_some_and(|says| says != set.code_said);
            if set.holds() && is_changed {
                set.moves(guard, Change::CodeChanges)?;
            }
        }
        Ok(())
    }
}

pub fn set(
    declared: &Declared,
    guard: &str,
    way: Way,
    by: AllowedBy<'_>,
    (state_dir, now): (&Path, Timestamp),
) -> anyhow::Result<()> {
    let code_said = declared
        .way_of(guard)
        .ok_or_else(|| declared.has_no_guard(guard))?;
    changed_under_the_lock(state_dir, now, |ways| {
        ways.end_what_the_code_changed(declared)?;
        let change = match way {
            Way::Watching => Change::MakeWatch,
            Way::Strict | Way::Softened => Change::MakeStrict,
        };
        let state = ways.0.get(guard).map_or(State::INITIAL, |set| set.state);
        let mut set = SetHere {
            state,
            way,
            code_said,
            by: by.name.to_owned(),
            why: by.why.to_owned(),
            at: now,
        };
        set.moves(guard, change)?;
        ways.0.insert(guard.to_owned(), set);
        Ok(())
    })
}

pub fn end_what_the_code_changed(
    declared: &Declared,
    state_dir: &Path,
    now: Timestamp,
) -> anyhow::Result<Ways> {
    let ways = Ways::read(state_dir)?;
    let mut ended = ways.clone();
    if ways.0.is_empty() {
        return Ok(ways);
    }
    changed_under_the_lock(state_dir, now, |ways| {
        ways.end_what_the_code_changed(declared)?;
        ended = ways.clone();
        Ok(())
    })?;
    Ok(ended)
}

pub fn end_or_log(declared: &Declared, state_dir: &Path, now: Timestamp) {
    if let Err(error) = end_what_the_code_changed(declared, state_dir, now) {
        tracing::warn!(name: "guard.ways_not_noted", error = format!("{error:#}"), "guard.ways_not_noted");
    }
}

impl Ways {
    pub fn ended(&self, declared: &Declared) -> Vec<Ended> {
        self.0
            .iter()
            .filter(|(_, set)| set.state == State::EndedByTheCode)
            .map(|(guard, set)| Ended {
                guard: guard.clone(),
                was: set.way,
                code_said: set.code_said,
                code_says: declared.way_of(guard),
                by: set.by.clone(),
                why: set.why.clone(),
                at: set.at,
            })
            .collect()
    }
}

pub fn note_told(told: &[Ended], state_dir: &Path, now: Timestamp) -> anyhow::Result<()> {
    if told.is_empty() {
        return Ok(());
    }
    changed_under_the_lock(state_dir, now, |ways| {
        for Ended { guard, at, .. } in told {
            if let Some(set) = ways.0.get_mut(guard)
                && set.state == State::EndedByTheCode
                && set.at == *at
            {
                set.moves(guard, Change::Tell)?;
            }
        }
        ways.0.retain(|_, set| set.state != State::INITIAL);
        Ok(())
    })
}

fn changed_under_the_lock(
    state_dir: &Path,
    now: Timestamp,
    change: impl FnOnce(&mut Ways) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let file = file_in(state_dir);
    let _lock = file.lock()?;
    let before = Ways::read(state_dir)?;
    let mut after = before.clone();
    change(&mut after)?;
    if after == before {
        return Ok(());
    }
    file.write(&after.0, now)
}

#[cfg(test)]
mod tests;

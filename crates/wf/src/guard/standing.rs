use std::collections::BTreeMap;
use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::guard_standing::{Event as Change, State};
use serde::{Deserialize, Serialize};

use crate::hook::App;
use crate::hook::kept::KeptForSession;

const DIR: &str = "guard-standings";
const OF_EVERY_SESSION: &str = "every-session";
const LEFT_OUT_FOR: SignedDuration = SignedDuration::from_mins(10);
const SHOWN_FOR: SignedDuration = SignedDuration::from_hours(24);
const KEPT_WITHOUT_WORKING_FOR: SignedDuration = SignedDuration::from_hours(30 * 24);
const COUNTED_TOGETHER: SignedDuration = SignedDuration::from_mins(10);
const WORKING_IS_NOTED_EVERY: SignedDuration = SignedDuration::from_mins(1);

type Went = Result<(), String>;

#[derive(Debug, Default)]
pub struct Tried {
    pub guards: Vec<(String, Went)>,
    pub input_of: Option<(App, Went)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Kept {
    guards: BTreeMap<String, OfGuard>,
    inputs: BTreeMap<String, Breaks>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct OfGuard {
    #[serde(with = "by_name")]
    state: State,
    left_out_until: Option<Timestamp>,
    breaks: Breaks,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Breaks {
    counts: BTreeMap<Timestamp, u32>,
    last: Timestamp,
    reason: String,
    last_worked: Option<Timestamp>,
    not_worked_since: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Broken {
    pub name: String,
    pub times: u32,
    pub last_broke: Timestamp,
    pub reason: String,
    pub last_worked: Option<Timestamp>,
    pub not_worked_since: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left_out_until: Option<Timestamp>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BrokenLately {
    pub guards: Vec<Broken>,
    pub inputs: Vec<Broken>,
}

mod by_name {
    use std::str::FromStr;

    use machines::guard_standing::State;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(state: &State, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(state)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<State, D::Error> {
        let name = String::deserialize(deserializer)?;
        State::from_str(&name).map_err(serde::de::Error::custom)
    }
}

fn counted_from(at: Timestamp) -> Timestamp {
    let length = COUNTED_TOGETHER.as_secs();
    let begins = at.as_second() - at.as_second().rem_euclid(length);
    Timestamp::from_second(begins).unwrap_or(at)
}

impl Breaks {
    fn new(now: Timestamp) -> Breaks {
        Breaks {
            counts: BTreeMap::new(),
            last: now,
            reason: String::new(),
            last_worked: None,
            not_worked_since: None,
        }
    }

    fn note(&mut self, went: &Went, now: Timestamp) {
        match went {
            Ok(()) => {
                self.last_worked = Some(now);
                self.not_worked_since = None;
            }
            Err(reason) => {
                *self.counts.entry(counted_from(now)).or_default() += 1;
                self.counts.retain(|from, _| is_shown(*from, now));
                self.last = now;
                self.reason.clone_from(reason);
                self.not_worked_since.get_or_insert(now);
            }
        }
    }

    fn working_is_noted(&self, now: Timestamp) -> bool {
        self.not_worked_since.is_none()
            && self
                .last_worked
                .is_some_and(|at| now.duration_since(at) < WORKING_IS_NOTED_EVERY)
    }

    fn is_kept(&self, now: Timestamp) -> bool {
        let for_at_most = if self.not_worked_since.is_some() {
            KEPT_WITHOUT_WORKING_FOR
        } else {
            SHOWN_FOR
        };
        now.duration_since(self.last) < for_at_most
    }

    fn broken(
        self,
        name: String,
        left_out_until: Option<Timestamp>,
        now: Timestamp,
    ) -> Option<Broken> {
        is_shown(self.last, now).then(|| Broken {
            name,
            times: self
                .counts
                .iter()
                .filter(|(from, _)| is_shown(**from, now) || **from == counted_from(self.last))
                .map(|(_, count)| count)
                .sum(),
            last_broke: self.last,
            reason: self.reason,
            last_worked: self.last_worked,
            not_worked_since: self.not_worked_since,
            left_out_until,
        })
    }
}

fn is_shown(at: Timestamp, now: Timestamp) -> bool {
    now.duration_since(at) < SHOWN_FOR
}

impl OfGuard {
    fn new(now: Timestamp) -> OfGuard {
        OfGuard {
            state: State::INITIAL,
            left_out_until: None,
            breaks: Breaks::new(now),
        }
    }

    fn is_left_out(&self, now: Timestamp) -> bool {
        self.state == State::LeftOut && self.left_out_until.is_some_and(|until| now < until)
    }

    fn note(&mut self, guard: &str, went: &Went, now: Timestamp) -> anyhow::Result<()> {
        self.breaks.note(went, now);
        if self.is_left_out(now) {
            return Ok(());
        }
        if self.state == State::LeftOut {
            self.moves(guard, Change::TimeIsUp, now)?;
        }
        match went {
            Err(_) => self.moves(guard, Change::Break, now),
            Ok(()) if self.state == State::INITIAL => Ok(()),
            Ok(()) => self.moves(guard, Change::Work, now),
        }
    }

    fn moves(&mut self, guard: &str, change: Change, now: Timestamp) -> anyhow::Result<()> {
        let from = self.state;
        let to = machines::step(from, change)?;
        self.state = to;
        self.left_out_until = (to == State::LeftOut).then(|| now + LEFT_OUT_FOR);
        if let Some(until) = self.left_out_until {
            tracing::warn!(name: "guard.left_out", machine = State::NAME, guard, from = %from, event = %change, to = %to, until = %until, "guard.left_out");
        } else {
            tracing::info!(name: "guard.standing", machine = State::NAME, guard, from = %from, event = %change, to = %to, "guard.standing");
        }
        Ok(())
    }
}

impl Kept {
    fn note(&mut self, tried: &Tried, now: Timestamp) -> anyhow::Result<()> {
        for (guard, went) in &tried.guards {
            if went.is_err() && !self.guards.contains_key(guard) {
                self.guards.insert(guard.clone(), OfGuard::new(now));
            }
            if let Some(kept) = self.guards.get_mut(guard) {
                kept.note(guard, went, now)?;
            }
        }
        if let Some((app, went)) = &tried.input_of {
            let app = app.to_string();
            if went.is_err() && !self.inputs.contains_key(&app) {
                self.inputs.insert(app.clone(), Breaks::new(now));
            }
            if let Some(kept) = self.inputs.get_mut(&app) {
                kept.note(went, now);
            }
        }
        self.guards.retain(|_, kept| kept.breaks.is_kept(now));
        self.inputs.retain(|_, kept| kept.is_kept(now));
        Ok(())
    }
}

fn file_in(state_dir: &Path) -> KeptForSession {
    KeptForSession::in_folder(state_dir, DIR, OF_EVERY_SESSION)
}

#[derive(Debug, Default)]
pub struct Standings(Kept);

impl Standings {
    pub fn read(state_dir: &Path) -> Standings {
        Standings(file_in(state_dir).read().unwrap_or_default())
    }

    pub fn leaves_out(&self, guard: &str, now: Timestamp) -> bool {
        self.0
            .guards
            .get(guard)
            .is_some_and(|kept| kept.is_left_out(now))
    }

    pub fn has_nothing_to_learn_from(&self, tried: &Tried, now: Timestamp) -> bool {
        let is_known = |went: &Went, kept: Option<&Breaks>| {
            went.is_ok() && kept.is_none_or(|kept| kept.working_is_noted(now))
        };
        tried.guards.iter().all(|(guard, went)| {
            let kept = self.0.guards.get(guard);
            is_known(went, kept.map(|kept| &kept.breaks))
        }) && tried
            .input_of
            .as_ref()
            .is_none_or(|(app, went)| is_known(went, self.0.inputs.get(&app.to_string())))
    }
}

pub fn note(tried: &Tried, state_dir: &Path, now: Timestamp) {
    if let Err(error) = note_under_the_lock(tried, state_dir, now) {
        tracing::warn!(name: "guard.standing_not_kept", error = format!("{error:#}"), "guard.standing_not_kept");
    }
}

fn note_under_the_lock(tried: &Tried, state_dir: &Path, now: Timestamp) -> anyhow::Result<()> {
    let file = file_in(state_dir);
    let _lock = file.lock()?;
    let before: Kept = file.read().unwrap_or_else(|error| {
        tracing::warn!(name: "guard.standing_unread", error = format!("{error:#}"), "guard.standing_unread");
        Kept::default()
    });
    let mut after = before.clone();
    after.note(tried, now)?;
    if after == before {
        return Ok(());
    }
    file.write(&after, now)
}

pub fn broken_lately(state_dir: &Path, now: Timestamp) -> anyhow::Result<BrokenLately> {
    let kept: Kept = file_in(state_dir).read()?;
    Ok(BrokenLately {
        guards: kept
            .guards
            .into_iter()
            .filter_map(|(name, kept)| {
                let until = kept.left_out_until.filter(|until| now < *until);
                kept.breaks.broken(name, until, now)
            })
            .collect(),
        inputs: kept
            .inputs
            .into_iter()
            .filter_map(|(name, breaks)| breaks.broken(name, None, now))
            .collect(),
    })
}

#[cfg(test)]
mod tests;

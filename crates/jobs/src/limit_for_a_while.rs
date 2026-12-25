use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use machines::limit_for_a_while::{Event, State};
use machines::{Illegal, Machine};
use serde::{Deserialize, Serialize};

use crate::{BadMachineFile, Limit, MachineLimits};

const FOR_A_WHILE: &str = "for-a-while.json";
const HOLDS: &str = "the machine limits that machine set was given for a while, as JSON";

pub const LIMIT_FOR_A_WHILE_EVENT: &str = "machine.limit_for_a_while";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForAWhile {
    pub value: u64,
    pub until: Timestamp,
    pub at: Timestamp,
    pub by: String,
    pub why: String,
}

impl ForAWhile {
    fn stands(&self, now: Timestamp) -> bool {
        now < self.until
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LimitStands {
    pub lasting: Option<u64>,
    pub for_a_while: Option<ForAWhile>,
}

impl LimitStands {
    pub fn value(&self) -> Option<u64> {
        match &self.for_a_while {
            Some(set) => Some(set.value),
            None => self.lasting,
        }
    }

    fn state(&self) -> State {
        match self.for_a_while {
            Some(_) => State::ForAWhile,
            None => State::Lasting,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LimitsNow {
    pub in_effect: MachineLimits,
    pub lasting: MachineLimits,
    pub for_a_while: BTreeMap<Limit, ForAWhile>,
}

impl LimitsNow {
    pub fn read(machine_file: &Path, now: Timestamp) -> Result<LimitsNow, BadMachineFile> {
        let set = SetForAWhile::read(machine_file)?;
        let lasting = MachineLimits::read_lasting(machine_file)?;
        let mut in_effect = lasting.clone();
        let mut for_a_while = BTreeMap::new();
        for (name, set) in set.by_limit.into_iter().filter(|(_, set)| set.stands(now)) {
            let Ok(limit) = name.parse::<Limit>() else {
                continue;
            };
            limit
                .put_in(&mut in_effect, set.value)
                .map_err(|why| bad(machine_file, why))?;
            for_a_while.insert(limit, set);
        }
        Ok(LimitsNow {
            in_effect,
            lasting,
            for_a_while,
        })
    }

    pub fn of(&self, limit: &Limit) -> LimitStands {
        LimitStands {
            lasting: limit.value_in(&self.lasting),
            for_a_while: self.for_a_while.get(limit).cloned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EndsByItself {
    pub limit: Limit,
    pub until: Timestamp,
    pub then: Option<u64>,
}

pub fn until_then_in_words(until: Timestamp, now: Timestamp, then: &str) -> String {
    let left = SignedDuration::from_secs(until.duration_since(now).as_secs().max(0));
    format!("(until {until:.0}, {left:#} left, then {then})")
}

pub(crate) fn path_beside(machine_file: &Path) -> PathBuf {
    machine_file.with_extension(FOR_A_WHILE)
}

fn bad(machine_file: &Path, why: String) -> BadMachineFile {
    BadMachineFile {
        path: path_beside(machine_file),
        why,
        holds: HOLDS,
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct SetForAWhile {
    by_limit: BTreeMap<String, ForAWhile>,
}

pub(crate) struct Step {
    limit: String,
    from: State,
    event: Event,
    to: State,
    value: u64,
    until: Timestamp,
    made_by: Option<MadeBy>,
}

struct MadeBy {
    name: String,
    why: String,
}

impl SetForAWhile {
    pub(crate) fn read(machine_file: &Path) -> Result<SetForAWhile, BadMachineFile> {
        match std::fs::read_to_string(path_beside(machine_file)) {
            Ok(text) => {
                serde_json::from_str(&text).map_err(|error| bad(machine_file, error.to_string()))
            }
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(SetForAWhile::default()),
            Err(error) => Err(bad(machine_file, format!("cannot read it: {error}"))),
        }
    }

    pub(crate) fn end_what_is_over(&mut self, now: Timestamp) -> Result<Vec<Step>, Illegal> {
        let over: Vec<String> = self
            .by_limit
            .iter()
            .filter(|(_, set)| !set.stands(now))
            .map(|(limit, _)| limit.clone())
            .collect();
        over.iter()
            .filter_map(|limit| self.step(limit, Event::TimeIsUp, None, None).transpose())
            .collect()
    }

    pub(crate) fn change(
        &mut self,
        limit: &Limit,
        before: &LimitStands,
        set: Option<ForAWhile>,
        (by, why): (&str, &str),
    ) -> Result<Option<Step>, Illegal> {
        let event = match (&set, before.state()) {
            (Some(_), _) => Event::SetForAWhile,
            (None, State::ForAWhile) => Event::ReplaceBoth,
            (None, State::Lasting) => return Ok(None),
        };
        let made_by = MadeBy {
            name: by.to_owned(),
            why: why.to_owned(),
        };
        self.step(&limit.to_string(), event, set, Some(made_by))
    }

    fn step(
        &mut self,
        limit: &str,
        event: Event,
        set: Option<ForAWhile>,
        made_by: Option<MadeBy>,
    ) -> Result<Option<Step>, Illegal> {
        let held = self.by_limit.get(limit);
        let from = held.map_or(State::INITIAL, |_| State::ForAWhile);
        let to = machines::step(from, event)?;
        let step = set.as_ref().or(held).map(|begun_or_ended| Step {
            limit: limit.to_owned(),
            from,
            event,
            to,
            value: begun_or_ended.value,
            until: begun_or_ended.until,
            made_by,
        });
        match set {
            Some(set) => self.by_limit.insert(limit.to_owned(), set),
            None => self.by_limit.remove(limit),
        };
        Ok(step)
    }
}

impl Step {
    pub(crate) fn log(&self) {
        let made_by = self.made_by.as_ref();
        tracing::info!(
            name: LIMIT_FOR_A_WHILE_EVENT,
            machine = State::NAME,
            limit = self.limit,
            from = %self.from,
            event = %self.event,
            to = %self.to,
            value = self.value,
            until = %self.until,
            by = made_by.map(|by| by.name.as_str()),
            why = made_by.map(|by| by.why.as_str()),
            "machine.limit_for_a_while"
        );
    }
}

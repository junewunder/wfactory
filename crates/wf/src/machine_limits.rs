use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use jobs::{
    Change, ForAWhile, Jobs, LastChange, Limit, LimitStands, LimitsNow, NewLimit, Policy, Room,
    bytes_in_words, until_then_in_words,
};
use os::{JobName, Memory};
use serde::Serialize;
use tracker::{Acting, LimitChanged, OwnerAction, log_limit_changed};

use crate::cli::MachineCommand;
use crate::commands::{table, with_the_store_or_an_empty_one_aside};
use crate::output::{Output, Render};
use crate::up::Until;

pub fn execute(
    command: &MachineCommand,
    machine_file: &Path,
    state_dir: &Path,
    now: Timestamp,
    (memory_reserve, slot_limits): (u64, BTreeMap<String, u32>),
    acting: &Acting,
    out: Output,
) -> anyhow::Result<()> {
    let change = |limit: &Limit, action: OwnerAction, new: NewLimit| {
        changed(machine_file, limit, (action, new), acting, now)
    };
    match command {
        MachineCommand::Show => out.show(&shown(
            machine_file,
            state_dir,
            now,
            (memory_reserve, slot_limits),
        )?),
        MachineCommand::Set {
            limit,
            value,
            until,
            ..
        } => {
            let new = limit_to_set(limit, value, *until, now)?;
            out.show(&change(limit, OwnerAction::SetMachineLimit, new)?)
        }
        MachineCommand::Unset { limit, .. } => out.show(&change(
            limit,
            OwnerAction::UnsetMachineLimit,
            NewLimit::Unset,
        )?),
    }
}

pub fn limit_to_set(
    limit: &Limit,
    value: &str,
    until: Option<Until>,
    set_at: Timestamp,
) -> anyhow::Result<NewLimit> {
    let value = limit.parse_value(value).map_err(anyhow::Error::msg)?;
    let until = until
        .map(|until| until.moment(set_at, &TimeZone::system()))
        .transpose()
        .context("cannot place the time the limit holds until")?
        .flatten();
    let new = match until {
        Some(until) => NewLimit::ForAWhile { value, until },
        None => NewLimit::Lasting(value),
    };
    new.check(limit, set_at)?;
    Ok(new)
}

#[derive(Debug, Serialize)]
struct Changed {
    file: PathBuf,
    limit: Limit,
    from: Option<u64>,
    to: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    until: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    then: Option<u64>,
    #[serde(skip)]
    change: Change,
    #[serde(skip)]
    now: Timestamp,
}

fn changed(
    file: &Path,
    limit: &Limit,
    (action, new): (OwnerAction, NewLimit),
    acting: &Acting,
    now: Timestamp,
) -> Result<Changed, jobs::NotChanged> {
    let by = (acting.name(), acting.reason());
    let changed = jobs::change_limit(file, limit, new, by, now);
    let (change, unrecorded) = match changed {
        Ok(change) => (change, None),
        Err(
            jobs::NotChanged::ChangedOnlyThere { ref change, .. }
            | jobs::NotChanged::ChangedUnrecorded { ref change, .. },
        ) => (Change::clone(change), changed.err()),
        Err(refused) => return Err(refused),
    };
    if change.from != change.to {
        let words = |stands: &LimitStands| {
            stands.value()?;
            Some(match &stands.for_a_while {
                Some(set) => format!(
                    "{} (until {:.0}, then {})",
                    limit.in_words(set.value),
                    set.until,
                    value_in_words(limit, stands.lasting)
                ),
                None => value_in_words(limit, stands.lasting),
            })
        };
        log_limit_changed(
            acting,
            action,
            &LimitChanged {
                limit: limit.to_string(),
                before: words(&change.from),
                after: words(&change.to),
            },
        );
    }
    match unrecorded {
        Some(why) => Err(why),
        None => Ok(Changed {
            file: file.to_path_buf(),
            limit: limit.clone(),
            from: change.from.value(),
            to: change.to.value(),
            until: change.to.for_a_while.as_ref().map(|set| set.until),
            then: change.to.for_a_while.as_ref().and(change.to.lasting),
            change,
            now,
        }),
    }
}

fn stands_in_words(limit: &Limit, stands: &LimitStands, now: Timestamp) -> String {
    let lasting = value_in_words(limit, stands.lasting);
    match &stands.for_a_while {
        Some(set) => format!(
            "{} {}",
            limit.in_words(set.value),
            until_then_in_words(set.until, now, &lasting)
        ),
        None => lasting,
    }
}

fn value_in_words(limit: &Limit, value: Option<u64>) -> String {
    value.map_or_else(|| String::from("not set"), |value| limit.in_words(value))
}

impl Render for Changed {
    fn human(&self) -> String {
        let words = |stands| stands_in_words(&self.limit, stands, self.now);
        let Change { from, to } = &self.change;
        let file = self.file.display();
        if from == to {
            return format!(
                "{} is already {} in {file}: nothing changed",
                self.limit,
                words(to)
            );
        }
        let beside = match to.for_a_while {
            Some(_) => "beside",
            None => "in",
        };
        format!(
            "{} {beside} {file}: {} to {}",
            self.limit,
            words(from),
            words(to)
        )
    }
}

#[derive(Debug, Serialize)]
struct Shown {
    file: PathBuf,
    file_exists: bool,
    factory_memory_reserve: u64,
    limits: Vec<LimitShown>,
    unseen: Option<String>,
    #[serde(skip)]
    now: Timestamp,
}

#[derive(Debug, Serialize)]
struct LimitShown {
    limit: Limit,
    value: Option<u64>,
    lasting: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    for_a_while: Option<ForAWhile>,
    in_use: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    held_by: Vec<JobName>,
    in_line: usize,
    last_change: Option<LastChange>,
    differs_from_last_change: bool,
}

fn shown(
    file: &Path,
    state_dir: &Path,
    now: Timestamp,
    (memory_reserve, slot_limits): (u64, BTreeMap<String, u32>),
) -> anyhow::Result<Shown> {
    let limits = LimitsNow::read(file, now)?;
    let mut last_changes = jobs::last_changes(file)?;
    let mut named = Limit::all_in(&limits.in_effect);
    named.extend(
        last_changes
            .keys()
            .filter_map(|limit| limit.parse().ok())
            .filter(|limit: &Limit| limit.value_in(&limits.in_effect).is_none()),
    );
    let os = jobs::job_runner()?;
    let policy = Policy {
        memory_reserve,
        slots: slot_limits,
        machine_file: Some(file.to_path_buf()),
        ..Policy::default()
    };
    let room = with_the_store_or_an_empty_one_aside(state_dir, now, |store| {
        Ok(Jobs::new(store, &*os).with_policy(policy).room(now)?)
    })?;
    let limits = named
        .into_iter()
        .map(|limit| {
            let stands = limits.of(&limit);
            let last_change = last_changes.remove(&limit.to_string());
            LimitShown::new(limit, stands, last_change, &room)
        })
        .collect();
    Ok(Shown {
        file: file.to_path_buf(),
        file_exists: file.exists(),
        factory_memory_reserve: memory_reserve,
        limits,
        unseen: room.unseen,
        now,
    })
}

impl LimitShown {
    fn new(
        limit: Limit,
        stands: LimitStands,
        last_change: Option<LastChange>,
        room: &Room,
    ) -> LimitShown {
        let value = stands.value();
        let LimitStands {
            lasting,
            for_a_while,
        } = stands;
        let (in_use, held_by, in_line) = match &limit {
            Limit::MemoryReserve => {
                let in_use = match (&room.available, value) {
                    (Memory::Known { bytes }, Some(reserve)) => {
                        Some(reserve.saturating_sub(*bytes))
                    }
                    _ => None,
                };
                (in_use, Vec::new(), 0)
            }
            Limit::Slot(name) => {
                let held_by = room.slot(name).held_by;
                let in_use = room.unseen.is_none().then_some(held_by.len() as u64);
                (in_use, held_by, room.waiting_for(name).len())
            }
        };
        LimitShown {
            differs_from_last_change: last_change.as_ref().is_some_and(|last| last.to != lasting),
            limit,
            value,
            lasting,
            for_a_while,
            in_use,
            held_by,
            in_line,
            last_change,
        }
    }

    fn in_use_in_words(&self) -> String {
        match (self.in_use, &self.limit) {
            (None, _) if self.value.is_none() => String::from("-"),
            (None, _) => String::from("unknown"),
            (Some(0), Limit::MemoryReserve) => String::from("none"),
            (Some(bytes), Limit::MemoryReserve) => bytes_in_words(bytes),
            (Some(jobs), Limit::Slot(_)) if self.in_line > 0 => {
                format!("{jobs}, {} waiting", self.in_line)
            }
            (Some(jobs), Limit::Slot(_)) => jobs.to_string(),
        }
    }

    fn set_to_in_words(&self, now: Timestamp) -> String {
        let stands = LimitStands {
            lasting: self.lasting,
            for_a_while: self.for_a_while.clone(),
        };
        stands_in_words(&self.limit, &stands, now)
    }

    fn last_change_in_words(&self) -> String {
        let lasting = self.last_lasting_change_in_words();
        match &self.for_a_while {
            Some(set) => format!(
                "{:.0} by {}, for a while{}; of the lasting value: {lasting}",
                set.at,
                tracker::actor_in_words(&set.by),
                reason_in_words(&set.why)
            ),
            None => lasting,
        }
    }

    fn last_lasting_change_in_words(&self) -> String {
        let Some(last) = &self.last_change else {
            return String::from("none on record");
        };
        let words = |value| value_in_words(&self.limit, value);
        let to = words(last.to);
        let changed = match last.ended_for_a_while.map(|value| words(Some(value))) {
            Some(ended) if last.from == last.to => format!("{ended} for a while back to {to}"),
            Some(ended) => format!(
                "{} to {to}, also ending {ended} for a while",
                words(last.from)
            ),
            None => format!("{} to {to}", words(last.from)),
        };
        let mut said = format!(
            "{:.0} by {}, {changed}",
            last.at,
            tracker::actor_in_words(&last.by)
        );
        said.push_str(&reason_in_words(&last.why));
        if self.differs_from_last_change {
            said.push_str(" (edited in the file since, with no record of who and why)");
        }
        said
    }
}

fn reason_in_words(why: &str) -> String {
    if why.is_empty() {
        return String::new();
    }
    format!(": {}", why.replace('\n', " ⏎ "))
}

impl Render for Shown {
    fn human(&self) -> String {
        let file = self.file.display();
        let is_set = |limit: &LimitShown| limit.value.is_some();
        let mut lines = Vec::new();
        if self.limits.iter().any(is_set) {
            lines.push(format!(
                "limits every factory on this machine shares, from {file}"
            ));
        } else {
            let why = if self.file_exists {
                "sets none"
            } else {
                "does not exist"
            };
            lines.push(format!(
                "there are no limits every factory on this machine shares: {file} {why}. A slot admits as many jobs as the factory says with Factory::slot, or every job, until machine set gives it a limit"
            ));
        }
        if !self.limits.is_empty() {
            let mut rows = vec![["LIMIT", "SET TO", "IN USE", "LAST CHANGE"].map(String::from)];
            rows.extend(self.limits.iter().map(|limit| {
                [
                    limit.limit.to_string(),
                    limit.set_to_in_words(self.now),
                    limit.in_use_in_words(),
                    limit.last_change_in_words(),
                ]
            }));
            lines.push(table(&rows));
        }
        let reserve_is_set =
            |limit: &LimitShown| limit.limit == Limit::MemoryReserve && is_set(limit);
        if !self.limits.iter().any(reserve_is_set) {
            lines.push(format!(
                "memory_reserve is not set, so each factory keeps back its own: {} here",
                bytes_in_words(self.factory_memory_reserve)
            ));
        }
        if let Some(why) = &self.unseen {
            lines.push(format!("what is in use cannot be told: {why}"));
        }
        lines.join("\n")
    }
}

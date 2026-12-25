use std::path::{Path, PathBuf};

use jiff::Timestamp;
use jobs::{Jobs, LastChange, Limit, MachineLimits, Policy, Room, bytes_in_words};
use os::{JobName, Memory};
use serde::Serialize;
use tracker::{Acting, LimitChanged, OwnerAction, log_limit_changed};

use crate::cli::MachineCommand;
use crate::commands::{table, with_the_store_or_an_empty_one_aside};
use crate::output::{Output, Render};

pub fn execute(
    command: &MachineCommand,
    machine_file: &Path,
    state_dir: &Path,
    now: Timestamp,
    memory_reserve: u64,
    acting: &Acting,
    out: Output,
) -> anyhow::Result<()> {
    let change = |limit: &Limit, action: OwnerAction, to: Option<u64>| {
        changed(machine_file, limit, (action, to), acting, now)
    };
    match command {
        MachineCommand::Show => out.show(&shown(machine_file, state_dir, now, memory_reserve)?),
        MachineCommand::Set { limit, value, .. } => {
            let value = limit.parse_value(value).map_err(anyhow::Error::msg)?;
            out.show(&change(limit, OwnerAction::SetMachineLimit, Some(value))?)
        }
        MachineCommand::Unset { limit, .. } => {
            out.show(&change(limit, OwnerAction::UnsetMachineLimit, None)?)
        }
    }
}

#[derive(Debug, Serialize)]
struct Changed {
    file: PathBuf,
    limit: Limit,
    from: Option<u64>,
    to: Option<u64>,
}

fn changed(
    file: &Path,
    limit: &Limit,
    (action, to): (OwnerAction, Option<u64>),
    acting: &Acting,
    now: Timestamp,
) -> Result<Changed, jobs::NotChanged> {
    let by = (acting.name(), acting.reason());
    let changed = jobs::change_limit(file, limit, to, by, now);
    let (from, unrecorded) = match changed {
        Ok(change) => (change.from, None),
        Err(jobs::NotChanged::ChangedWithoutRecord { from, .. }) => (from, changed.err()),
        Err(refused) => return Err(refused),
    };
    if from != to {
        let words = |value: Option<u64>| value.map(|value| limit.in_words(value));
        log_limit_changed(
            acting,
            action,
            &LimitChanged {
                limit: limit.to_string(),
                before: words(from),
                after: words(to),
            },
        );
    }
    match unrecorded {
        Some(why) => Err(why),
        None => Ok(Changed {
            file: file.to_path_buf(),
            limit: limit.clone(),
            from,
            to,
        }),
    }
}

fn value_in_words(limit: &Limit, value: Option<u64>) -> String {
    value.map_or_else(|| String::from("not set"), |value| limit.in_words(value))
}

impl Render for Changed {
    fn human(&self) -> String {
        let words = |value| value_in_words(&self.limit, value);
        let file = self.file.display();
        if self.from == self.to {
            return format!(
                "{} is already {} in {file}: nothing changed",
                self.limit,
                words(self.to)
            );
        }
        format!(
            "{} in {file}: {} to {}",
            self.limit,
            words(self.from),
            words(self.to)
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
}

#[derive(Debug, Serialize)]
struct LimitShown {
    limit: Limit,
    value: Option<u64>,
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
    memory_reserve: u64,
) -> anyhow::Result<Shown> {
    let limits = MachineLimits::read(file)?;
    let mut last_changes = jobs::last_changes(file)?;
    let mut named = Limit::all_in(&limits);
    named.extend(
        last_changes
            .keys()
            .filter_map(|limit| limit.parse().ok())
            .filter(|limit: &Limit| limit.value_in(&limits).is_none()),
    );
    let os = os::job_runner();
    let policy = Policy {
        memory_reserve,
        machine_file: Some(file.to_path_buf()),
        ..Policy::default()
    };
    let room = with_the_store_or_an_empty_one_aside(state_dir, now, |store| {
        Ok(Jobs::new(store, &*os).with_policy(policy).room(now)?)
    })?;
    let limits = named
        .into_iter()
        .map(|limit| {
            let value = limit.value_in(&limits);
            let last_change = last_changes.remove(&limit.to_string());
            LimitShown::new(limit, value, last_change, &room)
        })
        .collect();
    Ok(Shown {
        file: file.to_path_buf(),
        file_exists: file.exists(),
        factory_memory_reserve: memory_reserve,
        limits,
        unseen: room.unseen,
    })
}

impl LimitShown {
    fn new(
        limit: Limit,
        value: Option<u64>,
        last_change: Option<LastChange>,
        room: &Room,
    ) -> LimitShown {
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
            differs_from_last_change: last_change.as_ref().is_some_and(|last| last.to != value),
            limit,
            value,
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

    fn last_change_in_words(&self) -> String {
        let Some(last) = &self.last_change else {
            return String::from("none on record");
        };
        let words = |value| value_in_words(&self.limit, value);
        let mut said = format!(
            "{:.0} by {}, {} to {}",
            last.at,
            last.by,
            words(last.from),
            words(last.to)
        );
        if !last.why.is_empty() {
            said.push_str(&format!(": {}", last.why.replace('\n', " ⏎ ")));
        }
        if self.differs_from_last_change {
            said.push_str(" (edited in the file since, with no record of who and why)");
        }
        said
    }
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
                "there are no limits every factory on this machine shares: {file} {why}. A slot admits every job until machine set gives it a limit"
            ));
        }
        if !self.limits.is_empty() {
            let mut rows = vec![["LIMIT", "SET TO", "IN USE", "LAST CHANGE"].map(String::from)];
            rows.extend(self.limits.iter().map(|limit| {
                [
                    limit.limit.to_string(),
                    value_in_words(&limit.limit, limit.value),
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

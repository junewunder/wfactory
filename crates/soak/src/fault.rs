use std::path::Path;
use std::time::Duration;

use anyhow::Context;
use jiff::SignedDuration;
use serde::Deserialize;

use crate::kill::Target;
use crate::rig::{WORKER_FAILS, held};
use crate::service_manager::{STARTS_REFUSED, STARTS_SLOW};

pub struct Struck<'a> {
    pub root: &'a Path,
    pub function: &'a str,
}

impl Struck<'_> {
    fn raises(&self, flag: &str) -> std::io::Result<()> {
        std::fs::write(self.root.join(flag), self.function)
    }

    fn lowers(&self, flag: &str) -> std::io::Result<()> {
        std::fs::remove_file(self.root.join(flag))
    }
}

pub type Does = fn(&Struck<'_>) -> std::io::Result<()>;

#[derive(Debug, Clone, Copy)]
pub enum Inject {
    Do(Does),
    Kill(Target),
}

#[derive(Debug, Clone, Copy)]
pub struct Fault {
    pub name: &'static str,
    pub while_open: &'static [&'static str],
    pub record: &'static str,
    pub inject: Inject,
    pub undo: Option<Undo>,
}

#[derive(Debug, Clone, Copy)]
pub struct Undo {
    pub after: Duration,
    pub does: Does,
}

#[derive(Debug, Deserialize)]
struct Record {
    recovers_within: Option<SignedDuration>,
}

impl Fault {
    pub fn bound(&self) -> anyhow::Result<Option<SignedDuration>> {
        let record: Record = toml::from_str(self.record)
            .with_context(|| format!("cannot read the record of the fault {}", self.name))?;
        Ok(record.recovers_within)
    }
}

const fn kill(
    name: &'static str,
    target: Target,
    while_open: &'static [&'static str],
    record: &'static str,
) -> Fault {
    Fault {
        name,
        while_open,
        record,
        inject: Inject::Kill(target),
        undo: None,
    }
}

pub static FAULTS: &[Fault] = &[
    Fault {
        name: "stalled-worker",
        while_open: &["session"],
        record: include_str!("../../../soak/faults/stalled-worker.toml"),
        inject: Inject::Do(|struck| std::fs::write(held(struck.root, struck.function), "")),
        undo: Some(Undo {
            after: Duration::from_secs(1),
            does: |struck| std::fs::remove_file(held(struck.root, struck.function)),
        }),
    },
    Fault {
        name: WORKER_FAILS,
        while_open: &["session"],
        record: include_str!("../../../soak/faults/worker-fails.toml"),
        inject: Inject::Do(|struck| struck.raises(WORKER_FAILS)),
        undo: Some(Undo {
            after: Duration::from_secs(1),
            does: |struck| struck.lowers(WORKER_FAILS),
        }),
    },
    Fault {
        name: STARTS_REFUSED,
        while_open: &["session"],
        record: include_str!("../../../soak/faults/starts-refused.toml"),
        inject: Inject::Do(|struck| struck.raises(STARTS_REFUSED)),
        undo: Some(Undo {
            after: Duration::from_secs(1),
            does: |struck| struck.lowers(STARTS_REFUSED),
        }),
    },
    Fault {
        name: STARTS_SLOW,
        while_open: &["session"],
        record: include_str!("../../../soak/faults/starts-slow.toml"),
        inject: Inject::Do(|struck| struck.raises(STARTS_SLOW)),
        undo: Some(Undo {
            after: Duration::from_secs(5),
            does: |struck| struck.lowers(STARTS_SLOW),
        }),
    },
    kill(
        "kill-keeper",
        Target::Keeper,
        &[
            "workspace",
            "gather",
            "session",
            "check",
            "landing_workspace",
            "rebase",
            "push",
        ],
        include_str!("../../../soak/faults/killed-keeper.toml"),
    ),
    kill(
        "kill-lane",
        Target::Lane,
        &["workspace", "gather", "session", "check", "rebase"],
        include_str!("../../../soak/faults/killed-lane.toml"),
    ),
    kill(
        "kill-lander",
        Target::Lander,
        &["landing_workspace", "rebase", "check", "push"],
        include_str!("../../../soak/faults/killed-lander.toml"),
    ),
    kill(
        "kill-session-job",
        Target::SessionJob,
        &["session"],
        include_str!("../../../soak/faults/killed-session-job.toml"),
    ),
    kill(
        "kill-check-job",
        Target::CheckJob,
        &["check"],
        include_str!("../../../soak/faults/killed-check-job.toml"),
    ),
    kill(
        "kill-lane-with-job",
        Target::LaneWithJob,
        &["session", "check"],
        include_str!("../../../soak/faults/killed-lane-with-job.toml"),
    ),
];

pub fn kills() -> impl Iterator<Item = String> {
    FAULTS
        .iter()
        .filter(|fault| matches!(fault.inject, Inject::Kill(_)))
        .flat_map(|fault| {
            fault
                .while_open
                .iter()
                .map(|step| format!("{}@{step}", fault.name))
        })
}

pub fn named(text: &str) -> Result<Fault, String> {
    let (name, step) = text
        .split_once('@')
        .map_or((text, None), |(name, step)| (name, Some(step)));
    let fault = FAULTS
        .iter()
        .find(|fault| fault.name == name)
        .ok_or_else(|| {
            let reversible: Vec<&str> = FAULTS
                .iter()
                .filter(|fault| matches!(fault.inject, Inject::Do(_)))
                .map(|fault| fault.name)
                .collect();
            format!(
                "unknown fault {text:?}, use one of {} or list the kills with --faults kill",
                reversible.join(", ")
            )
        })?;
    match (fault.inject, step) {
        (Inject::Do(_), None) => Ok(*fault),
        (Inject::Do(_), Some(_)) => Err(format!("use {name} without a step")),
        (Inject::Kill(_), None) => Err(format!(
            "name a step with {name}@STEP, or use --faults kill alone to list the choices"
        )),
        (Inject::Kill(_), Some(step)) => {
            let selected = fault
                .while_open
                .iter()
                .find(|&&kind| kind == step)
                .ok_or_else(|| {
                    format!(
                        "{step:?} is not a toy step for {name}, choose from {}",
                        fault.while_open.join(", ")
                    )
                })?;
            Ok(Fault {
                while_open: std::slice::from_ref(selected),
                ..*fault
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    const RECORDS: &str = "soak/faults";

    fn recorded() -> BTreeSet<String> {
        let records = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(RECORDS);
        std::fs::read_dir(records)
            .unwrap()
            .filter_map(|record| {
                let written = std::fs::read_to_string(record.unwrap().path()).unwrap();
                let record: toml::Table = toml::from_str(&written).unwrap();
                Some(record.get("rig_fault")?.as_str().unwrap().to_owned())
            })
            .collect()
    }

    fn mismatches(rig: &[&str], recorded: &BTreeSet<String>) -> Vec<String> {
        let unrecorded = rig
            .iter()
            .filter(|name| !recorded.contains(**name))
            .map(|name| {
                format!(
                    "the rig's fault {name} has no record: add {RECORDS}/{name}.toml with rig_fault = \"{name}\""
                )
            });
        let unknown = recorded
            .iter()
            .filter(|name| !rig.contains(&name.as_str()))
            .map(|name| {
                format!(
                    "a record in {RECORDS} names the rig fault {name}, which is not in FAULTS in crates/soak/src/fault.rs: write the name it has now"
                )
            });
        unrecorded.chain(unknown).collect()
    }

    #[test]
    fn every_fault_of_the_rig_has_a_record_and_every_recorded_rig_fault_exists() {
        let names: Vec<_> = FAULTS.iter().map(|fault| fault.name).collect();
        let wrong = mismatches(&names, &recorded());
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn every_fault_of_the_rig_carries_the_record_that_names_it_and_its_bound_reads() {
        for fault in FAULTS {
            let record: toml::Table = toml::from_str(fault.record).unwrap();
            assert_eq!(
                record.get("rig_fault").and_then(toml::Value::as_str),
                Some(fault.name),
                "include the record of {} in FAULTS",
                fault.name
            );
            fault.bound().unwrap();
        }
    }

    #[test]
    fn a_records_bound_is_read_as_a_length() {
        let bound = |record| {
            Fault {
                name: "made-up",
                while_open: &["session"],
                record,
                inject: Inject::Do(|_| Ok(())),
                undo: None,
            }
            .bound()
        };
        assert_eq!(
            bound("recovers_within = \"5s\"").unwrap(),
            Some(SignedDuration::from_secs(5))
        );
        assert_eq!(bound("").unwrap(), None);
        assert!(bound("recovers_within = \"soon\"").is_err());
    }

    #[test]
    fn a_fault_with_no_record_and_a_record_of_no_fault_are_refused() {
        let wrong = mismatches(&["flood"], &BTreeSet::from([String::from("draught")]));
        assert_eq!(wrong.len(), 2, "{wrong:?}");
        assert!(wrong[0].contains("add soak/faults/flood.toml"), "{wrong:?}");
        assert!(
            wrong[1].contains("names the rig fault draught"),
            "{wrong:?}"
        );
    }
}

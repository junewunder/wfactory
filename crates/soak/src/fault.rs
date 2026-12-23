use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use jiff::SignedDuration;
use rusqlite::Connection;
use serde::Deserialize;
use tracker::UnitId;

use crate::Remote;
use crate::kill::Target;
use crate::on_disk::{self, LOCKS_THE_BRANCH_IN, LOCKS_THE_INDEX_IN};
use crate::plan::{Number, StepOpen};
use crate::rig::{WORKER_FAILS, held};
use crate::service_manager::{STARTS_REFUSED, STARTS_SLOW};

pub struct Run<'a> {
    pub root: &'a Path,
    pub repo: PathBuf,
    pub database: PathBuf,
    pub up: &'a dyn Fn() -> anyhow::Result<()>,
}

pub struct Struck<'a> {
    pub number: Number,
    pub remote: &'a mut Remote,
    pub run: &'a Run<'a>,
    pub function: &'a str,
    pub trigger: StepOpen,
    pub attempt: Option<u32>,
    pub lock: &'a mut Option<Connection>,
}

impl Struck<'_> {
    fn hold_file(&self) -> PathBuf {
        held(self.run.root, self.function)
    }

    pub fn unit(&self) -> UnitId {
        UnitId(self.trigger.unit)
    }

    pub fn tree(&self) -> anyhow::Result<PathBuf> {
        let attempt = self
            .attempt
            .with_context(|| format!("no look has seen that {}", self.trigger))?;
        let state_dir = self
            .run
            .database
            .parent()
            .context("the store is in no state directory")?;
        Ok(lane::work_tree(state_dir, self.unit(), attempt))
    }

    fn raises(&self, flag: &str) -> anyhow::Result<Injection> {
        std::fs::write(self.run.root.join(flag), self.function)?;
        Ok(Injection::Done)
    }

    fn lowers(&self, flag: &str) -> anyhow::Result<()> {
        Ok(std::fs::remove_file(self.run.root.join(flag))?)
    }

    pub fn connect(&self) -> anyhow::Result<Connection> {
        let mut store = Connection::open(&self.run.database)?;
        store.busy_handler(Some(os::retry_while_busy))?;
        Ok(store)
    }

    fn lock_the_store(&mut self, begin: &str) -> anyhow::Result<()> {
        let store = self.connect()?;
        store.execute_batch(begin)?;
        *self.lock = Some(store);
        Ok(())
    }

    fn set_store_version(&self, version: i64) -> anyhow::Result<()> {
        Ok(self
            .connect()?
            .pragma_update(None, "user_version", version)?)
    }
}

pub type Does = fn(&mut Struck<'_>) -> anyhow::Result<()>;
pub type Injects = fn(&mut Struck<'_>) -> anyhow::Result<Injection>;
pub type Hindered = fn(&Struck<'_>) -> anyhow::Result<Option<&'static str>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "a fault that is not yet injected has to be tried at a later look"]
pub enum Injection {
    Done,
    NotYet { found: &'static str },
}

#[cfg(test)]
pub fn does_to_a_run_in<T>(
    root: &Path,
    function: &str,
    does: fn(&mut Struck<'_>) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let run = Run {
        root,
        repo: root.join("repo"),
        database: root.join("state.db"),
        up: &|| anyhow::bail!("this run has no toy to bring up"),
    };
    let fixture = tempfile::tempdir()?;
    let mut remote = crate::injector::tests::remote(fixture.path());
    does(&mut struck(&run, function, &mut remote, &mut None))
}

#[cfg(test)]
fn struck<'a>(
    run: &'a Run<'a>,
    function: &'a str,
    remote: &'a mut Remote,
    lock: &'a mut Option<Connection>,
) -> Struck<'a> {
    Struck {
        number: Number::alone(1),
        remote,
        run,
        function,
        trigger: StepOpen {
            unit: 1,
            step: "session",
        },
        attempt: None,
        lock,
    }
}

const LOCKED_FOR: Duration = Duration::from_secs(os::SQLITE_BUSY_FOR.as_secs() + 10);
const MOVED_FOR: Duration = Duration::from_secs(os::RESTART_AFTER_SECS as u64 + 10);

#[derive(Debug, Clone, Copy)]
pub enum Inject {
    Do(Injects),
    OnDisk {
        hindered: Hindered,
        injects: Injects,
    },
    Kill(Target),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    ItsUnit,
    TheRun,
}

pub const ACTIVE_WITH_NO_UNDO_FOR: Duration = Duration::from_secs(os::RESTART_AFTER_SECS as u64);

#[derive(Debug, Clone, Copy)]
pub struct Fault {
    pub name: &'static str,
    pub reach: Reach,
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
    #[serde(default)]
    never_paired_with: Vec<String>,
}

impl Fault {
    fn read_record(&self) -> anyhow::Result<Record> {
        toml::from_str(self.record)
            .with_context(|| format!("cannot read the record of the fault {}", self.name))
    }

    pub fn bound(&self) -> anyhow::Result<Option<SignedDuration>> {
        Ok(self.read_record()?.recovers_within)
    }

    pub fn active_for(&self) -> Duration {
        self.undo.map_or(ACTIVE_WITH_NO_UNDO_FOR, |undo| undo.after)
    }

    pub fn pairs_with(&self, other: &Fault) -> anyhow::Result<bool> {
        let excludes = |one: &Fault, two: &Fault| -> anyhow::Result<bool> {
            let excluded = one.read_record()?.never_paired_with;
            Ok(excluded.iter().any(|name| name == two.name))
        };
        Ok(self.name != other.name && !excludes(self, other)? && !excludes(other, self)?)
    }

    pub fn steps_shared_with(&self, other: &Fault) -> Vec<&'static str> {
        let both = |steps: &[&'static str], others: &[&'static str]| {
            steps
                .iter()
                .filter(|step| others.contains(step))
                .copied()
                .collect()
        };
        match (self.reach, other.reach) {
            (Reach::TheRun, Reach::ItsUnit) => other.while_open.to_vec(),
            (Reach::ItsUnit, Reach::TheRun) => self.while_open.to_vec(),
            (Reach::ItsUnit, Reach::ItsUnit) if self.strikes_another_holder_than(other) => {
                Vec::new()
            }
            _ => both(self.while_open, other.while_open),
        }
    }

    fn strikes_another_holder_than(&self, other: &Fault) -> bool {
        let (Inject::Kill(one), Inject::Kill(two)) = (self.inject, other.inject) else {
            return false;
        };
        let is_lane = |target| matches!(target, Target::Lane | Target::LaneWithJob);
        let is_lander = |target| matches!(target, Target::Lander);
        is_lane(one) && is_lander(two) || is_lander(one) && is_lane(two)
    }
}

pub const REMOTE_AWAY: &str = "remote-away";

const fn kill(
    name: &'static str,
    target: Target,
    while_open: &'static [&'static str],
    record: &'static str,
) -> Fault {
    Fault {
        name,
        reach: Reach::ItsUnit,
        while_open,
        record,
        inject: Inject::Kill(target),
        undo: None,
    }
}

pub static FAULTS: &[Fault] = &[
    Fault {
        name: "stalled-worker",
        reach: Reach::ItsUnit,
        while_open: &["session"],
        record: include_str!("../../../soak/faults/stalled-worker.toml"),
        inject: Inject::Do(|struck| {
            std::fs::write(struck.hold_file(), "")?;
            Ok(Injection::Done)
        }),
        undo: Some(Undo {
            after: Duration::from_secs(1),
            does: |struck| Ok(std::fs::remove_file(struck.hold_file())?),
        }),
    },
    Fault {
        name: "store-locked",
        reach: Reach::TheRun,
        while_open: &["session", "check"],
        record: include_str!("../../../soak/faults/locked-store.toml"),
        inject: Inject::Do(|struck| {
            struck.lock_the_store("BEGIN IMMEDIATE")?;
            Ok(Injection::Done)
        }),
        undo: Some(Undo {
            after: LOCKED_FOR,
            does: |struck| {
                *struck.lock = None;
                Ok(())
            },
        }),
    },
    Fault {
        name: "store-moved",
        reach: Reach::TheRun,
        while_open: &["session", "check"],
        record: include_str!("../../../soak/faults/store-moved-by-a-newer-build.toml"),
        inject: Inject::Do(|struck| {
            struck.set_store_version(store::SCHEMA_VERSION + 1)?;
            Ok(Injection::Done)
        }),
        undo: Some(Undo {
            after: MOVED_FOR,
            does: |struck| {
                struck.set_store_version(store::SCHEMA_VERSION)?;
                (struck.run.up)()
            },
        }),
    },
    Fault {
        name: REMOTE_AWAY,
        reach: Reach::TheRun,
        while_open: &["session"],
        record: include_str!("../../../soak/faults/remote-away.toml"),
        inject: Inject::Do(|struck| {
            struck.remote.take_away()?;
            if let Err(error) = struck.raises(REMOTE_AWAY) {
                struck.remote.put_back()?;
                return Err(error);
            }
            Ok(Injection::Done)
        }),
        undo: Some(Undo {
            after: Duration::from_secs(1),
            does: |struck| {
                struck.remote.put_back()?;
                struck.lowers(REMOTE_AWAY)
            },
        }),
    },
    Fault {
        name: "remote-rewound",
        reach: Reach::TheRun,
        while_open: &["session"],
        record: include_str!("../../../soak/faults/remote-rewound.toml"),
        inject: Inject::Do(|struck| {
            struck.remote.rewind(struck.number)?;
            Ok(Injection::Done)
        }),
        undo: None,
    },
    Fault {
        name: "tree-deleted",
        reach: Reach::ItsUnit,
        while_open: &["session"],
        record: include_str!("../../../soak/faults/deleted-tree.toml"),
        inject: Inject::OnDisk {
            hindered: on_disk::finds_no_tree,
            injects: on_disk::delete_the_tree,
        },
        undo: None,
    },
    Fault {
        name: "lock-left",
        reach: Reach::ItsUnit,
        while_open: &[LOCKS_THE_INDEX_IN, LOCKS_THE_BRANCH_IN],
        record: include_str!("../../../soak/faults/lock-left-behind.toml"),
        inject: Inject::OnDisk {
            hindered: on_disk::finds_no_room_for_a_lock,
            injects: on_disk::leave_a_lock,
        },
        undo: None,
    },
    Fault {
        name: WORKER_FAILS,
        reach: Reach::TheRun,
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
        reach: Reach::TheRun,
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
        reach: Reach::TheRun,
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
    let Some((name, stands)) = text.split_once(':') else {
        return named_without_a_length(text);
    };
    let fault = named_without_a_length(name)?;
    let undo = fault
        .undo
        .ok_or_else(|| format!("use {name} without a length, as nothing undoes it"))?;
    Ok(Fault {
        undo: Some(Undo {
            after: crate::length(stands)?,
            ..undo
        }),
        ..fault
    })
}

fn named_without_a_length(text: &str) -> Result<Fault, String> {
    let (name, step) = text
        .split_once('@')
        .map_or((text, None), |(name, step)| (name, Some(step)));
    let fault = FAULTS
        .iter()
        .find(|fault| fault.name == name)
        .ok_or_else(|| {
            let others: Vec<&str> = FAULTS
                .iter()
                .filter(|fault| !matches!(fault.inject, Inject::Kill(_)))
                .map(|fault| fault.name)
                .collect();
            format!(
                "unknown fault {text:?}, use {} or list the kills with --faults kill",
                others.join(", ")
            )
        })?;
    match (fault.inject, step) {
        (Inject::Do(_) | Inject::OnDisk { .. }, None) => Ok(*fault),
        (Inject::Do(_) | Inject::OnDisk { .. }, Some(_)) => {
            Err(format!("use {name} without a step"))
        }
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
    use std::cell::Cell;
    use std::collections::BTreeSet;

    use jiff::Timestamp;
    use store::Store;
    use tracker::Tracker;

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
                reach: Reach::ItsUnit,
                while_open: &["session"],
                record,
                inject: Inject::Do(|_| Ok(Injection::Done)),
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
    fn a_fault_shares_every_step_of_a_kill_when_it_reaches_the_run_and_a_lane_and_the_lander_share_none()
     {
        let shared = |one, two| named(one).unwrap().steps_shared_with(&named(two).unwrap());
        assert_eq!(shared("store-locked", "kill-lander@push"), ["push"]);
        assert_eq!(shared("kill-lander@push", "starts-refused"), ["push"]);
        assert_eq!(shared("stalled-worker", "kill-lane@session"), ["session"]);
        assert_eq!(
            shared("kill-lander@check", "kill-check-job@check"),
            ["check"]
        );
        assert!(shared("stalled-worker", "kill-lander@push").is_empty());
        assert!(
            shared("kill-lane@check", "kill-lander@check").is_empty(),
            "one unit is with a lane or the lander, never both"
        );
    }

    struct Fixture {
        dir: tempfile::TempDir,
    }

    type Rows = Vec<(String, Vec<rusqlite::types::Value>)>;

    impl Fixture {
        fn new() -> Fixture {
            let fixture = Fixture {
                dir: tempfile::tempdir().unwrap(),
            };
            Tracker::new(&mut fixture.open().unwrap())
                .add("Write a", "", "unit", Timestamp::UNIX_EPOCH)
                .unwrap();
            fixture
        }

        fn database(&self) -> PathBuf {
            self.dir.path().join("state.db")
        }

        fn open(&self) -> Result<Store, store::Error> {
            Store::open(&self.database(), uuid::Uuid::from_u128(1))
        }

        fn run<'a>(&'a self, up: &'a dyn Fn() -> anyhow::Result<()>) -> Run<'a> {
            Run {
                root: self.dir.path(),
                repo: self.dir.path().join("repo"),
                database: self.database(),
                up,
            }
        }

        fn second_writer_begins(&self) -> Result<(), rusqlite::Error> {
            let mut writer = Connection::open(self.database()).unwrap();
            writer.busy_handler(None::<fn(i32) -> bool>).unwrap();
            writer.execute_batch("BEGIN IMMEDIATE; ROLLBACK")
        }

        fn rows(&self) -> Rows {
            let store = Connection::open(self.database()).unwrap();
            let tables: Vec<String> = store
                .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name")
                .unwrap()
                .query_map([], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            let mut rows = Rows::new();
            for table in tables {
                let mut statement = store.prepare(&format!("SELECT * FROM {table}")).unwrap();
                let width = statement.column_count();
                let read = statement
                    .query_map([], |row| (0..width).map(|at| row.get(at)).collect())
                    .unwrap();
                rows.extend(read.map(|row| (table.clone(), row.unwrap())));
            }
            rows
        }
    }

    fn injects_and_undoes(fault: &Fault) -> (Injects, Does) {
        let Inject::Do(inject) = fault.inject else {
            panic!("{} is a kill", fault.name);
        };
        (inject, fault.undo.unwrap().does)
    }

    fn refused_as_busy(began: &Result<(), rusqlite::Error>) -> bool {
        began.as_ref().is_err_and(|error| {
            error.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
        })
    }

    #[test]
    fn a_locked_store_refuses_a_second_writer_as_busy_until_the_undo_and_outlasts_the_retry() {
        let fixture = Fixture::new();
        let fault = named("store-locked").unwrap();
        assert!(fault.undo.unwrap().after > os::SQLITE_BUSY_FOR);
        let (inject, undo) = injects_and_undoes(&fault);
        let run = fixture.run(&|| panic!("a held lock needs no up"));
        let mut remote = crate::injector::tests::remote(run.root);
        let mut lock = None;
        let mut struck = struck(&run, "clamp", &mut remote, &mut lock);
        assert!(fixture.second_writer_begins().is_ok());
        assert_eq!(inject(&mut struck).unwrap(), Injection::Done);
        let refused = fixture.second_writer_begins();
        assert!(refused_as_busy(&refused), "{refused:?}");
        undo(&mut struck).unwrap();
        Tracker::new(&mut fixture.open().unwrap())
            .add("Write b", "", "unit", Timestamp::UNIX_EPOCH)
            .unwrap();
    }

    #[test]
    fn a_fault_that_holds_only_a_read_transaction_lets_a_second_writer_write() {
        let fixture = Fixture::new();
        let run = fixture.run(&|| Ok(()));
        let mut remote = crate::injector::tests::remote(run.root);
        let mut lock = None;
        let mut struck = struck(&run, "clamp", &mut remote, &mut lock);
        struck
            .lock_the_store("BEGIN; SELECT count(*) FROM unit")
            .unwrap();
        let began = fixture.second_writer_begins();
        assert!(began.is_ok() && !refused_as_busy(&began), "{began:?}");
    }

    #[test]
    fn a_moved_store_is_refused_as_a_newer_builds_until_the_undo_brings_it_back_unchanged_and_runs_up()
     {
        let fixture = Fixture::new();
        let (inject, undo) = injects_and_undoes(&named("store-moved").unwrap());
        let ups = Cell::new(0);
        let up = || {
            fixture.open()?;
            ups.set(ups.get() + 1);
            Ok(())
        };
        let run = fixture.run(&up);
        let mut remote = crate::injector::tests::remote(run.root);
        let mut lock = None;
        let mut struck = struck(&run, "clamp", &mut remote, &mut lock);
        let before = fixture.rows();
        assert!(before.iter().any(|(table, _)| table == "unit"));
        assert_eq!(inject(&mut struck).unwrap(), Injection::Done);
        let refused = fixture.open().err().unwrap();
        assert!(
            matches!(refused, store::Error::SchemaTooNew { found, supported, .. } if found == supported + 1),
            "{refused:?}"
        );
        assert_eq!(ups.get(), 0);
        undo(&mut struck).unwrap();
        assert_eq!(ups.get(), 1, "up runs once the version is back");
        fixture.open().unwrap();
        assert_eq!(fixture.rows(), before);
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

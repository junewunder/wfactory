use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use tracker::PROGRAM_MISSING_ENDED;

use crate::usage::{Pause, Plan, SessionRan, Usage, change_kept, legal, read_kept};
use crate::{Error, Worker};

pub const MISSING_PROGRAMS_FILE: &str = "missing-programs.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Missing {
    since: Timestamp,
    plan: Option<Plan>,
    workers: BTreeSet<Option<String>>,
    tries: Usage,
}

type MissingPrograms = BTreeMap<String, Missing>;

impl Missing {
    fn stops(&self, worker: &NamedWorker<'_>) -> bool {
        self.workers.contains(&worker.name.map(str::to_owned))
            || (self.plan.is_some() && self.plan == worker.plan)
    }

    fn pause(&self, program: &str, now: Timestamp) -> Option<Pause> {
        let until = self.tries.pause(now, 0)?.until;
        let why = format!(
            "{PROGRAM_MISSING_ENDED}: {}",
            missing_since(program, self.since)
        );
        Some(Pause {
            until,
            why: match self.plan {
                Some(plan) => plan.names_itself_in(&why),
                None => why,
            },
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct NamedWorker<'a> {
    pub name: Option<&'a str>,
    pub plan: Option<Plan>,
}

impl<'a> NamedWorker<'a> {
    pub fn of(name: Option<&'a str>, worker: &dyn Worker) -> NamedWorker<'a> {
        NamedWorker {
            name,
            plan: worker.plan(),
        }
    }
}

fn file(state_dir: &Path) -> PathBuf {
    state_dir.join(MISSING_PROGRAMS_FILE)
}

pub(crate) fn missing_since(program: &str, since: Timestamp) -> String {
    let since = since.round(jiff::Unit::Second).unwrap_or(since);
    format!("{program}, missing since {since}")
}

pub(crate) fn could_not_start(
    state_dir: &Path,
    program: &str,
    worker: NamedWorker<'_>,
    ran: SessionRan,
    now: Timestamp,
) -> Result<Timestamp, Error> {
    let mut since = ran.ended_at;
    change_kept(&file(state_dir), |programs: &mut MissingPrograms| {
        let missing = programs
            .entry(program.to_owned())
            .or_insert_with(|| Missing {
                since: ran.ended_at,
                plan: worker.plan,
                workers: BTreeSet::new(),
                tries: Usage::default(),
            });
        since = missing.since;
        let joined = missing.workers.insert(worker.name.map(str::to_owned));
        legal(missing.tries.failed_to_serve(program, ran, now)) || joined
    })?;
    Ok(since)
}

pub(crate) fn started(
    state_dir: &Path,
    program: &str,
    launched_at: Timestamp,
    now: Timestamp,
) -> Result<(), Error> {
    let path = file(state_dir);
    if !read_kept::<MissingPrograms>(&path).contains_key(program) {
        return Ok(());
    }
    change_kept(&path, |programs: &mut MissingPrograms| {
        let back = programs
            .get_mut(program)
            .is_some_and(|missing| legal(missing.tries.served(launched_at, now)));
        if back {
            programs.remove(program);
        }
        back
    })
}

pub(crate) fn pause_of_program(state_dir: &Path, program: &str, now: Timestamp) -> Option<Pause> {
    read_kept::<MissingPrograms>(&file(state_dir))
        .get(program)?
        .pause(program, now)
}

pub(crate) fn pause_of_worker(
    state_dir: &Path,
    worker: NamedWorker<'_>,
    now: Timestamp,
) -> Option<Pause> {
    read_kept::<MissingPrograms>(&file(state_dir))
        .iter()
        .filter(|(_, missing)| missing.stops(&worker))
        .filter_map(|(program, missing)| missing.pause(program, now))
        .max_by_key(|pause| pause.until)
}

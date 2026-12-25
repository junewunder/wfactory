use std::path::{Path, PathBuf};
use std::sync::Arc;

use jiff::Timestamp;

use crate::kept_file::{KeptFile, Kind};
use crate::promised::Gate;
use crate::{JobName, JobSpec, Promised, Unreachable};

const RESERVED_AT: &str = "WF_RESERVED_AT";
const RESERVATIONS: &str = "reserved";
const RESERVATION: Kind = Kind {
    one: "reservation",
    many: "reservations",
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reserved {
    pub promised: Promised,
    pub at: Timestamp,
    pub launcher_gone: bool,
}

#[derive(Debug)]
pub struct Reservation {
    name: JobName,
    kept: Kept,
}

#[derive(Debug)]
enum Kept {
    File(KeptFile),
    Gate(Arc<Gate>),
}

impl Drop for Reservation {
    fn drop(&mut self) {
        match &self.kept {
            Kept::File(kept) => {
                if let Err(error) = RESERVATION.remove(kept.path()) {
                    tracing::warn!(name: "os.reservation_left", job = self.name.as_str(), why = error.why, "os.reservation_left");
                }
            }
            Kept::Gate(gate) => {
                gate.reserved().remove(&self.name);
            }
        }
    }
}

pub(crate) fn reservations_beside(admission_lock: &Path) -> PathBuf {
    admission_lock.with_extension(RESERVATIONS)
}

fn written(spec: &JobSpec) -> String {
    let at = (
        RESERVED_AT.to_owned(),
        spec.launched_at.as_millisecond().to_string(),
    );
    spec.promise_env()
        .into_iter()
        .chain([at])
        .map(|(key, value)| format!("{key}={value}\n"))
        .collect()
}

fn parse(name: JobName, text: &str, launcher_gone: bool) -> Option<Reserved> {
    let entries: Vec<String> = text.lines().map(str::to_owned).collect();
    let at = entries
        .iter()
        .find_map(|entry| entry.strip_prefix(RESERVED_AT)?.strip_prefix('='))?;
    Some(Reserved {
        at: Timestamp::from_millisecond(at.parse().ok()?).ok()?,
        promised: Promised::not_started(name, &entries)?,
        launcher_gone,
    })
}

pub(crate) fn reserve_in(dir: &Path, spec: &JobSpec) -> Result<Reservation, Unreachable> {
    Ok(Reservation {
        name: spec.name.clone(),
        kept: Kept::File(RESERVATION.keep(dir, spec.name.as_str(), &written(spec))?),
    })
}

pub(crate) fn clear_in(dir: &Path, name: &JobName) -> Result<(), Unreachable> {
    RESERVATION.remove(&dir.join(name.as_str()))
}

pub(crate) fn read_reservations(dir: &Path) -> Result<Vec<Reserved>, Unreachable> {
    let mut reserved = Vec::new();
    for found in RESERVATION.read(dir)? {
        let Ok(name) = JobName::new(found.name) else {
            continue;
        };
        let read = parse(name, &found.text, found.keeper_gone).ok_or_else(|| Unreachable {
            runner: crate::A_JOB_RUNNER,
            why: format!(
                "the reservation {} says {:?}, which names no need this wf can count: remove it once no job of that name is starting",
                found.path.display(),
                found.text
            ),
        })?;
        reserved.push(read);
    }
    Ok(reserved)
}

pub(crate) fn reserve_at(gate: &Arc<Gate>, spec: &JobSpec) -> Result<Reservation, Unreachable> {
    let reserved = parse(spec.name.clone(), &written(spec), false).ok_or_else(|| Unreachable {
        runner: crate::A_JOB_RUNNER,
        why: format!("{} names no need to reserve", spec.name),
    })?;
    gate.reserved().insert(spec.name.clone(), reserved);
    Ok(Reservation {
        name: spec.name.clone(),
        kept: Kept::Gate(gate.clone()),
    })
}

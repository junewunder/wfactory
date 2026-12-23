use std::fs::{File, TryLockError};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use jiff::Timestamp;

use crate::promised::Gate;
use crate::{JobName, JobSpec, Memory, Promised, Unreachable};

const RESERVED_AT: &str = "WF_RESERVED_AT";
const RESERVATIONS: &str = "reserved";
const NOT_IN_PLACE_YET: &str = ".reserving-";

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
    File { path: PathBuf, _locked: File },
    Gate(Arc<Gate>),
}

impl Drop for Reservation {
    fn drop(&mut self) {
        match &self.kept {
            Kept::File { path, .. } => {
                if let Err(error) = remove(path) {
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

fn cannot(what: &str, path: &Path, error: &std::io::Error) -> Unreachable {
    Unreachable {
        why: format!("cannot {what} {}: {error}", path.display()),
    }
}

fn remove(path: &Path) -> Result<(), Unreachable> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            Err(cannot("remove the reservation", path, &error))
        }
        _ => Ok(()),
    }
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
        promised: Promised::from_env(name, &entries, Memory::Known { bytes: 0 }, None)?,
        launcher_gone,
    })
}

pub(crate) fn reserve_in(dir: &Path, spec: &JobSpec) -> Result<Reservation, Unreachable> {
    let path = dir.join(spec.name.as_str());
    let failed = |error: std::io::Error| cannot("write the reservation", &path, &error);
    std::fs::create_dir_all(dir).map_err(failed)?;
    let mut file = tempfile::Builder::new()
        .prefix(NOT_IN_PLACE_YET)
        .tempfile_in(dir)
        .map_err(failed)?;
    file.write_all(written(spec).as_bytes()).map_err(failed)?;
    file.as_file()
        .try_lock()
        .map_err(|error| failed(error.into()))?;
    let locked = file.persist(&path).map_err(|error| failed(error.error))?;
    Ok(Reservation {
        name: spec.name.clone(),
        kept: Kept::File {
            path,
            _locked: locked,
        },
    })
}

pub(crate) fn clear_in(dir: &Path, name: &JobName) -> Result<(), Unreachable> {
    remove(&dir.join(name.as_str()))
}

pub(crate) fn read_reservations(dir: &Path) -> Result<Vec<Reserved>, Unreachable> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(cannot("list the reservations in", dir, &error)),
    };
    let mut reserved = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| cannot("list the reservations in", dir, &error))?;
        let file_name = entry.file_name();
        let in_place = file_name
            .to_str()
            .filter(|name| !name.starts_with(NOT_IN_PLACE_YET))
            .and_then(|name| JobName::new(name).ok());
        if let Some(name) = in_place {
            reserved.extend(read_one(name, &entry.path())?);
        }
    }
    reserved.sort_by(|a, b| a.promised.name.cmp(&b.promised.name));
    Ok(reserved)
}

fn read_one(name: JobName, path: &Path) -> Result<Option<Reserved>, Unreachable> {
    let failed = |error: std::io::Error| cannot("read the reservation", path, &error);
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(failed(error)),
    };
    let launcher_gone = match file.try_lock_shared() {
        Ok(()) => true,
        Err(TryLockError::WouldBlock) => false,
        Err(TryLockError::Error(error)) => return Err(failed(error)),
    };
    let ended_meanwhile = file.metadata().map_err(failed)?.nlink() == 0;
    if ended_meanwhile {
        return Ok(None);
    }
    let mut text = String::new();
    file.read_to_string(&mut text).map_err(failed)?;
    parse(name, &text, launcher_gone)
        .map(Some)
        .ok_or_else(|| Unreachable {
            why: format!(
                "the reservation {} says {text:?}, which names no need this wf can count: remove it once no job of that name is starting",
                path.display()
            ),
        })
}

pub(crate) fn reserve_at(gate: &Arc<Gate>, spec: &JobSpec) -> Result<Reservation, Unreachable> {
    let reserved = parse(spec.name.clone(), &written(spec), false).ok_or_else(|| Unreachable {
        why: format!("{} names no need to reserve", spec.name),
    })?;
    gate.reserved().insert(spec.name.clone(), reserved);
    Ok(Reservation {
        name: spec.name.clone(),
        kept: Kept::Gate(gate.clone()),
    })
}

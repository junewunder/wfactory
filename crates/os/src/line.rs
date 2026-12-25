use std::path::{Path, PathBuf};
use std::sync::Arc;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::kept_file::{KeptFile, Kind};
use crate::promised::Gate;
use crate::{EarlierPeak, JobName, Unreachable};

const LINE: &str = "line";
const PLACE: Kind = Kind {
    one: "place in line",
    many: "places in line",
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub wait: JobName,
    pub asker: Option<String>,
    pub merge_check: bool,
    pub asked_at: Timestamp,
    pub heard_at: Timestamp,
    pub resting: bool,
    pub slots: Vec<String>,
    pub memory_needed: Option<u64>,
    pub memory_earlier_peak: Option<EarlierPeak>,
    pub memory_reserve: u64,
    pub disk_refuses: bool,
    pub memory_held: Option<MemoryHeld>,
    pub said: Option<SaidInLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaidInLine {
    pub factory: String,
    pub pid: u32,
    pub argv: String,
    pub dir: String,
    pub tag: Option<String>,
    pub since: Timestamp,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryHeld {
    pub since: Timestamp,
    pub factory: String,
    pub command: Vec<String>,
    pub dir: PathBuf,
}

impl Ticket {
    pub fn unnamed_unless_of(mut self, own_prefix: &str) -> Ticket {
        if let Some(held) = &mut self.memory_held
            && held.factory != own_prefix
        {
            *held = MemoryHeld {
                since: held.since,
                factory: String::from("another-factory"),
                command: vec![String::from("another-factorys-check")],
                dir: PathBuf::from("another-factorys-folder"),
            };
        }
        self.said = self.said.filter(|said| said.factory == own_prefix);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InLine {
    pub ticket: Ticket,
    pub process_gone: bool,
}

#[derive(Debug)]
pub struct Place {
    wait: JobName,
    kept: Kept,
}

#[derive(Debug)]
enum Kept {
    File(KeptFile),
    Gate(Arc<Gate>),
    LeftToRest,
}

impl Place {
    pub fn rest(mut self, ticket: &Ticket) -> Result<(), Unreachable> {
        match std::mem::replace(&mut self.kept, Kept::LeftToRest) {
            Kept::File(kept) => {
                if let Some(dir) = kept.path().parent() {
                    write(dir, ticket)?;
                }
            }
            Kept::Gate(gate) => {
                gate.line().insert(ticket.wait.clone(), ticket.clone());
            }
            Kept::LeftToRest => {}
        }
        Ok(())
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        match &self.kept {
            Kept::File(kept) => {
                if let Err(error) = PLACE.remove(kept.path()) {
                    tracing::warn!(name: "os.place_in_line_left", wait = self.wait.as_str(), why = error.why, "os.place_in_line_left");
                }
            }
            Kept::Gate(gate) => {
                gate.line().remove(&self.wait);
            }
            Kept::LeftToRest => {}
        }
    }
}

pub(crate) fn line_beside(admission_lock: &Path) -> PathBuf {
    admission_lock.with_extension(LINE)
}

fn write(dir: &Path, ticket: &Ticket) -> Result<KeptFile, Unreachable> {
    let text = serde_json::to_string(ticket).map_err(|error| Unreachable {
        runner: crate::A_JOB_RUNNER,
        why: format!("cannot write the place in line {}: {error}", ticket.wait),
    })?;
    PLACE.keep(dir, ticket.wait.as_str(), &text)
}

pub(crate) fn join_in(dir: &Path, ticket: &Ticket) -> Result<Place, Unreachable> {
    Ok(Place {
        wait: ticket.wait.clone(),
        kept: Kept::File(write(dir, ticket)?),
    })
}

pub(crate) fn join_at(gate: &Arc<Gate>, ticket: &Ticket) -> Place {
    gate.line().insert(ticket.wait.clone(), ticket.clone());
    Place {
        wait: ticket.wait.clone(),
        kept: Kept::Gate(gate.clone()),
    }
}

pub(crate) fn hear_in(dir: &Path, place: &mut Place, ticket: &Ticket) -> Result<(), Unreachable> {
    place.kept = Kept::File(write(dir, ticket)?);
    Ok(())
}

pub(crate) fn end_in(dir: &Path, wait: &JobName) -> Result<(), Unreachable> {
    PLACE.remove(&dir.join(wait.as_str()))
}

pub(crate) fn read_line(dir: &Path) -> Result<Vec<InLine>, Unreachable> {
    Ok(PLACE
        .read(dir)?
        .into_iter()
        .filter_map(|found| {
            let ticket: Ticket = serde_json::from_str(&found.text).ok()?;
            (ticket.wait.as_str() == found.name).then_some(InLine {
                ticket,
                process_gone: found.keeper_gone,
            })
        })
        .collect())
}

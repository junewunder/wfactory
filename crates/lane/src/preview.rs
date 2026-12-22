use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Duration;

use jiff::Timestamp;
use machines::unit::State;
use os::{
    Admission, Cores, ForgetError, JobName, JobSpec, Memory, Observed, Os, Promised, StartError,
    Unreachable,
};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use tracker::{Claim, Tracker, Unit, UnitId};

use crate::{Cx, Error, Programs, Setup, Stop, held_by_a_session};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reached {
    pub(crate) seq: u32,
    pub(crate) kind: String,
    pub(crate) begun: bool,
    pub(crate) journaled: bool,
}

impl Reached {
    pub(crate) fn stop(&self) -> Stop {
        Stop::Previewed {
            seq: self.seq,
            kind: self.kind.clone(),
            journaled: self.journaled,
        }
    }

    fn fate(self) -> Fate {
        if self.journaled {
            return Fate::CannotTell {
                step: self.seq,
                step_kind: self.kind,
            };
        }
        Fate::CarriesOn {
            step: Some(self.seq),
            step_kind: Some(self.kind),
            begun: self.begun,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "fate", rename_all = "snake_case")]
pub enum Fate {
    CarriesOn {
        step: Option<u32>,
        step_kind: Option<String>,
        begun: bool,
    },
    KeepsItsSession {
        step: u32,
    },
    HandedBack {
        step: u32,
        why: String,
    },
    Diverges {
        step: u32,
        why: String,
    },
    CannotTell {
        step: u32,
        step_kind: String,
    },
    Stops {
        why: String,
    },
}

impl Fate {
    pub fn hands_back(&self) -> bool {
        matches!(self, Fate::HandedBack { .. })
    }

    pub fn diverges(&self) -> bool {
        matches!(self, Fate::Diverges { .. })
    }

    pub fn holds_up_a_move(&self) -> bool {
        matches!(
            self,
            Fate::HandedBack { .. } | Fate::Diverges { .. } | Fate::CannotTell { .. }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Preview {
    pub unit: UnitId,
    pub title: String,
    pub kind: String,
    #[serde(serialize_with = "state_as_text")]
    pub state: State,
    pub attempt: u32,
    pub holder: Option<String>,
    pub session_since: Option<Timestamp>,
    #[serde(flatten)]
    pub fate: Fate,
}

fn state_as_text<S: serde::Serializer>(state: &State, to: S) -> Result<S::Ok, S::Error> {
    to.serialize_str(&state.to_string())
}

pub const PREVIEW_PANICKED: &str = "its program panicked while it replayed";

pub fn preview(setup: &mut Setup<'_>, programs: &Programs) -> Result<Vec<Preview>, Error> {
    let mut in_flight = Vec::new();
    for state in [State::Claimed, State::Waiting] {
        in_flight.extend(Tracker::new(setup.store).list(Some(state))?);
    }
    in_flight.retain(|unit| !unit.holder.as_deref().is_some_and(held_by_a_session));
    in_flight.sort_by_key(|unit| unit.id);
    in_flight
        .into_iter()
        .map(|unit| preview_one(setup, programs, unit))
        .collect()
}

fn preview_one(setup: &mut Setup<'_>, programs: &Programs, unit: Unit) -> Result<Preview, Error> {
    let span = tracing::info_span!(
        "preview",
        unit = unit.id.0,
        attempt = unit.attempt,
        kind = unit.kind
    );
    let _entered = span.enter();
    let claim = Claim {
        attempt: unit.attempt,
        unit,
    };
    let fate = match programs.get(&claim.unit.kind) {
        None => Fate::Stops {
            why: Stop::NoProgram {
                kind: claim.unit.kind.clone(),
            }
            .to_string(),
        },
        Some(program) => {
            let mut cx = Cx::previewing(setup, &claim);
            let ended = catch_unwind(AssertUnwindSafe(|| program(&mut cx, &claim.unit)));
            fate_of(&mut cx, ended)
        }
    };
    let session_since = session_since(setup, &claim)?;
    tracing::info!(
        name: "preview.unit",
        unit = claim.unit.id.0,
        attempt = claim.attempt,
        fate = ?fate,
        "preview.unit"
    );
    Ok(Preview {
        unit: claim.unit.id,
        title: claim.unit.title,
        kind: claim.unit.kind,
        state: claim.unit.state,
        attempt: claim.attempt,
        holder: claim.unit.holder,
        session_since,
        fate,
    })
}

fn fate_of(cx: &mut Cx<'_>, ended: std::thread::Result<Result<crate::Outcome, Stop>>) -> Fate {
    if let Some(back) = cx.handed_back.take() {
        return Fate::HandedBack {
            step: back.seq(),
            why: back.stop().to_string(),
        };
    }
    if let Ok(Err(stop @ Stop::Diverged { seq, .. })) = &ended {
        return Fate::Diverges {
            step: *seq,
            why: stop.to_string(),
        };
    }
    if let Some(step) = cx.kept_begun_input {
        return Fate::KeepsItsSession { step };
    }
    if let Some(reached) = cx.previewed.take() {
        return reached.fate();
    }
    match ended {
        Err(_) => Fate::Stops {
            why: String::from(PREVIEW_PANICKED),
        },
        Ok(Ok(_)) => Fate::CarriesOn {
            step: None,
            step_kind: None,
            begun: false,
        },
        Ok(Err(Stop::Previewed {
            seq,
            kind,
            journaled,
        })) => Reached {
            seq,
            kind,
            begun: false,
            journaled,
        }
        .fate(),
        Ok(Err(stop)) => Fate::Stops {
            why: stop.to_string(),
        },
    }
}

fn session_since(setup: &Setup<'_>, claim: &Claim) -> Result<Option<Timestamp>, Error> {
    let started: Option<i64> = setup
        .store
        .sql()?
        .query_row(
            "SELECT started_at FROM effect WHERE unit = ?1 AND attempt = ?2 AND kind = 'session' AND result IS NULL ORDER BY seq DESC LIMIT 1",
            params![claim.unit.id.0, claim.attempt],
            |row| row.get(0),
        )
        .optional()?;
    started
        .map(|millis| {
            Timestamp::from_millisecond(millis).map_err(|_| Error::Corrupt {
                effect: 0,
                column: "started_at",
                value: millis.to_string(),
            })
        })
        .transpose()
}

impl Cx<'_> {
    pub(crate) fn preview_reached(
        &mut self,
        seq: u32,
        kind: &str,
        begun: bool,
        journaled: bool,
    ) -> Stop {
        let reached = Reached {
            seq,
            kind: kind.to_owned(),
            begun,
            journaled,
        };
        let stop = reached.stop();
        self.previewed = Some(reached);
        stop
    }

    pub(crate) fn unless_previewing_work(&mut self, kind: &str) -> Result<(), Stop> {
        if !self.previewing {
            return Ok(());
        }
        let journaled = self.journal_holds(self.next_seq)?;
        Err(self.preview_reached(self.next_seq, kind, false, journaled))
    }

    pub(crate) fn refuse_in_a_preview(&self, kind: &str) -> Result<(), Stop> {
        if !self.previewing {
            return Ok(());
        }
        Err(Stop::Previewed {
            seq: self.next_seq,
            kind: kind.to_owned(),
            journaled: self.journal_holds(self.next_seq)?,
        })
    }
}

pub(crate) struct RefusesEveryChange;

pub const PREVIEW_CHANGES_NOTHING: &str =
    "a preview changes nothing, so it starts, stops and asks after no job";

impl Os for RefusesEveryChange {
    fn start(&self, spec: &JobSpec) -> Result<(), StartError> {
        Err(StartError::Refused {
            name: spec.name.clone(),
            message: String::from(PREVIEW_CHANGES_NOTHING),
        })
    }

    fn observe(&self, _name: &JobName) -> Observed {
        Observed::Unknown {
            why: String::from(PREVIEW_CHANGES_NOTHING),
        }
    }

    fn stop(&self, _name: &JobName) -> Result<(), Unreachable> {
        Err(refused())
    }

    fn forget(&self, _name: &JobName, _stop_timeout: Option<Duration>) -> Result<(), ForgetError> {
        Err(ForgetError::Failed {
            why: String::from(PREVIEW_CHANGES_NOTHING),
        })
    }

    fn names(&self, _prefix: &str) -> Result<Vec<JobName>, Unreachable> {
        Err(refused())
    }

    fn memory_available(&self) -> Memory {
        Memory::Unknown {
            why: String::from(PREVIEW_CHANGES_NOTHING),
        }
    }

    fn cores(&self) -> Cores {
        Cores::Unknown {
            why: String::from(PREVIEW_CHANGES_NOTHING),
        }
    }

    fn memory_held(&self, _name: &JobName) -> Memory {
        Memory::Unknown {
            why: String::from(PREVIEW_CHANGES_NOTHING),
        }
    }

    fn promised(&self) -> Result<Vec<Promised>, Unreachable> {
        Err(refused())
    }

    fn admission(&self) -> Result<Admission, Unreachable> {
        Err(refused())
    }
}

fn refused() -> Unreachable {
    Unreachable {
        why: String::from(PREVIEW_CHANGES_NOTHING),
    }
}

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Duration;

use jiff::Timestamp;
use machines::unit::State;
use os::{
    Admission, Cores, ForgetError, HeldPeak, InLine, JobName, JobSpec, Memory, NotAdmitted,
    Observed, Os, Promised, Reserved, StartError, Unreachable,
};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use tracker::{Candidate, Claim, LanderTakes, Taken, Tracker, Unit, UnitId};

use crate::land::stack::Stack;
use crate::lander::unserved_in_landing;
use crate::review::REVIEW_STEP;
use crate::session::SESSION_STEP;
use crate::{Cx, Desk, Entry, Error, Lander, LanderOf, Programs, Setup, Stop, held_by_a_session};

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
    pub(crate) fn is_settled(&self) -> bool {
        !matches!(self, Fate::CarriesOn { step: None, .. })
    }

    pub fn hands_back(&self) -> bool {
        matches!(self, Fate::HandedBack { .. })
    }

    pub fn diverges(&self) -> bool {
        matches!(self, Fate::Diverges { .. })
    }

    fn keeps_what_runs(&self) -> bool {
        matches!(
            self,
            Fate::CarriesOn { .. } | Fate::KeepsItsSession { .. } | Fate::CannotTell { .. }
        )
    }

    pub fn holds_up_a_move(&self) -> bool {
        matches!(
            self,
            Fate::HandedBack { .. } | Fate::Diverges { .. } | Fate::CannotTell { .. }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PutBack {
    Uncounted,
    Counted,
    GetsStuck,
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
    pub session_begun: bool,
    pub exchanges_tools: bool,
    pub waits_on_owner: bool,
    pub put_back: Option<PutBack>,
    #[serde(flatten)]
    pub fate: Fate,
}

impl Preview {
    pub fn holds_up_a_move(&self) -> bool {
        self.fate.holds_up_a_move()
            && match self.state {
                State::Landing => self.session_begun || self.put_back == Some(PutBack::GetsStuck),
                State::Recalling | State::Parking | State::Dropping | State::Requeueing => false,
                _ => true,
            }
    }
}

pub(crate) fn state_as_text<S: serde::Serializer>(state: &State, to: S) -> Result<S::Ok, S::Error> {
    to.serialize_str(&state.to_string())
}

pub const PREVIEW_PANICKED: &str = "its program panicked while it replayed";
pub const LANDING_PREVIEW_PANICKED: &str = "its lander panicked while it replayed";

pub fn preview(
    setup: &mut Setup<'_>,
    programs: &Programs,
    lander: Lander,
) -> Result<Vec<Preview>, Error> {
    let mut in_flight = Vec::new();
    for state in [
        State::Claimed,
        State::Parking,
        State::Dropping,
        State::Requeueing,
        State::Waiting,
    ] {
        in_flight.extend(Tracker::new(setup.store).list(Some(state))?);
    }
    in_flight.retain(|unit| !unit.holder.as_deref().is_some_and(held_by_a_session));
    let landings = Tracker::new(setup.store).landing(&LanderTakes::Every)?;
    let mut stacks = Vec::new();
    for taken in &landings {
        stacks.extend(stack_led_by(setup, taken)?);
    }
    let mut previews = Vec::new();
    for unit in in_flight {
        previews.push(preview_one(setup, programs, unit)?);
    }
    for taken in landings {
        previews.push(preview_landing(setup, lander, &stacks, taken)?);
    }
    previews.sort_by_key(|preview| preview.unit);
    Ok(previews)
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
            let stopped = ended.as_ref().ok().and_then(|ended| ended.as_ref().err());
            fate_reached(&cx, stopped).unwrap_or_else(|| match &ended {
                Err(_) => Fate::Stops {
                    why: String::from(PREVIEW_PANICKED),
                },
                Ok(_) => fate_of_end(stopped),
            })
        }
    };
    previewed(setup, claim, 0, None, fate)
}

fn stack_led_by(setup: &Setup<'_>, taken: &Taken) -> Result<Option<Stack>, Error> {
    let candidate = &taken.candidate;
    candidate.steps_from.map_or(Ok(None), |steps_from| {
        Stack::led_by(
            setup.store.sql()?,
            taken.unit.id,
            candidate.attempt,
            steps_from,
        )
    })
}

fn preview_landing(
    setup: &mut Setup<'_>,
    lander: Lander,
    stacks: &[Stack],
    taken: Taken,
) -> Result<Preview, Error> {
    let span = tracing::info_span!(
        "preview",
        unit = taken.unit.id.0,
        attempt = taken.candidate.attempt,
        candidate = taken.candidate.id.0
    );
    let _entered = span.enter();
    let claim = Claim {
        unit: taken.unit.clone(),
        attempt: taken.candidate.attempt,
    };
    let candidate = taken.candidate.clone();
    let steps_from = taken.candidate.steps_from.unwrap_or_default();
    let led = stack_led_by(setup, &taken)?;
    let in_a_stack = stacks.iter().any(|stack| stack.holds(candidate.id));
    let entry = Entry::of(taken, setup.scopes.as_ref()).and_then(|entry| {
        let of = LanderOf::chosen(setup.scopes.as_ref(), entry.scope.as_deref())?;
        Ok((entry, of))
    });
    let fate = match entry {
        Err(error) => Fate::Stops {
            why: error.to_string(),
        },
        Ok(_) if in_a_stack && led.is_none() => fate_of_end(None),
        Ok((entry, of)) => {
            let mut desk = Desk::previewing(setup, &of);
            let ended = catch_unwind(AssertUnwindSafe(|| match &led {
                Some(stack) => {
                    let _ = desk.land(&entry, |cx| cx.land_stack(stack));
                }
                None => {
                    lander(&mut desk, std::slice::from_ref(&entry));
                }
            }));
            match (desk.into_fate(), ended) {
                (Some(fate), Ok(_)) => fate,
                (Some(fate), Err(_)) if fate.is_settled() => fate,
                (_, Err(_)) => Fate::Stops {
                    why: String::from(LANDING_PREVIEW_PANICKED),
                },
                (None, Ok(_)) => fate_of_end(None),
            }
        }
    };
    let put_back = put_back_of(setup, &claim, &candidate, &fate)?;
    previewed(setup, claim, steps_from, put_back, fate)
}

fn put_back_of(
    setup: &Setup<'_>,
    claim: &Claim,
    candidate: &Candidate,
    fate: &Fate,
) -> Result<Option<PutBack>, Error> {
    if claim.unit.state != State::Landing {
        return Ok(None);
    }
    let diverges = match fate {
        Fate::HandedBack { .. } => false,
        Fate::Diverges { .. } => true,
        Fate::CannotTell { step, .. } => this_build_began_a_step_from(setup, claim, *step)?,
        Fate::CarriesOn { .. } | Fate::KeepsItsSession { .. } | Fate::Stops { .. } => {
            return Ok(None);
        }
    };
    let unserved = unserved_in_landing(
        setup.store.sql()?,
        claim.unit.id,
        claim.attempt,
        candidate.id,
    );
    Ok(Some(if !diverges || unserved.is_some() {
        PutBack::Uncounted
    } else if candidate.sticks_at_one_more_put_back(setup.settings.max_put_backs) {
        PutBack::GetsStuck
    } else {
        PutBack::Counted
    }))
}

fn this_build_began_a_step_from(
    setup: &Setup<'_>,
    claim: &Claim,
    step: u32,
) -> Result<bool, Error> {
    let build = setup.settings.build.build()?;
    Ok(setup.store.sql()?.query_row(
        "SELECT EXISTS (SELECT 1 FROM effect WHERE unit = ?1 AND attempt = ?2 AND seq >= ?3 AND build = ?4)",
        params![claim.unit.id.0, claim.attempt, step, build.hex()],
        |row| row.get(0),
    )?)
}

fn previewed(
    setup: &mut Setup<'_>,
    claim: Claim,
    steps_from: u32,
    put_back: Option<PutBack>,
    fate: Fate,
) -> Result<Preview, Error> {
    let session_since = session_since(setup, &claim)?;
    let session_begun = session_begun(setup, &claim, steps_from)?;
    let exchanges_tools = setup.store.migrated_on_open()
        && fate.keeps_what_runs()
        && a_tool_server_runs(setup, &claim)?;
    let now = setup.clock.now();
    let waits_on_owner = Tracker::new(setup.store)
        .wait_of(claim.unit.id, now)?
        .is_some_and(|waiting| waiting.only_the_operator_moves().is_some());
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
        session_begun,
        exchanges_tools,
        waits_on_owner,
        put_back,
        fate,
    })
}

pub(crate) fn fate_reached(cx: &Cx<'_>, stopped: Option<&Stop>) -> Option<Fate> {
    if let Some(back) = &cx.handed_back {
        return Some(Fate::HandedBack {
            step: back.seq(),
            why: back.stop().to_string(),
        });
    }
    if let Some(stop @ Stop::Diverged { seq, .. }) = stopped {
        return Some(Fate::Diverges {
            step: *seq,
            why: stop.to_string(),
        });
    }
    if let Some(step) = cx.kept_begun_input {
        return Some(Fate::KeepsItsSession { step });
    }
    cx.previewed.clone().map(Reached::fate)
}

pub(crate) fn fate_of_end(stopped: Option<&Stop>) -> Fate {
    match stopped {
        None => Fate::CarriesOn {
            step: None,
            step_kind: None,
            begun: false,
        },
        Some(Stop::Previewed {
            seq,
            kind,
            journaled,
        }) => Reached {
            seq: *seq,
            kind: kind.clone(),
            begun: false,
            journaled: *journaled,
        }
        .fate(),
        Some(stop) => Fate::Stops {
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

fn a_tool_server_runs(setup: &Setup<'_>, claim: &Claim) -> Result<bool, Error> {
    Ok(setup.store.sql()?.query_row(
        "SELECT EXISTS (SELECT 1 FROM effect WHERE unit = ?1 AND attempt = ?2 AND kind IN (?3, ?4) AND result IS NULL)",
        params![claim.unit.id.0, claim.attempt, SESSION_STEP, REVIEW_STEP],
        |row| row.get(0),
    )?)
}

fn session_begun(setup: &Setup<'_>, claim: &Claim, steps_from: u32) -> Result<bool, Error> {
    Ok(setup.store.sql()?.query_row(
        "SELECT EXISTS (SELECT 1 FROM effect WHERE unit = ?1 AND attempt = ?2 AND seq >= ?3 AND kind IN (?4, ?5))",
        params![claim.unit.id.0, claim.attempt, steps_from, SESSION_STEP, REVIEW_STEP],
        |row| row.get(0),
    )?)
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
    fn runner_name(&self) -> &'static str {
        os::A_JOB_RUNNER
    }

    fn job_of_process(&self, _pid: u32) -> Option<JobName> {
        None
    }

    fn environment(&self) -> Result<std::collections::BTreeMap<String, String>, Unreachable> {
        Err(refused())
    }

    fn admits(&self) -> &os::Admits {
        &os::Admits::WithTheMachine
    }

    fn memory_total(&self) -> Memory {
        Memory::Unknown {
            why: String::from(PREVIEW_CHANGES_NOTHING),
        }
    }

    fn start(&self, spec: &JobSpec) -> Result<(), StartError> {
        Err(StartError::Refused {
            runner: os::A_JOB_RUNNER,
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
            runner: os::A_JOB_RUNNER,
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

    fn cpu_used(&self, _name: &JobName) -> Result<Option<Duration>, Unreachable> {
        Err(refused())
    }

    fn asleep(&self, _name: &JobName) -> Option<Duration> {
        None
    }

    fn waits_for_folder(&self, _name: &JobName) -> Result<Option<os::HeldFolder>, String> {
        Err(String::from(PREVIEW_CHANGES_NOTHING))
    }

    fn held_peak(&self, _name: &JobName) -> Option<HeldPeak> {
        None
    }

    fn keep_held_peak(&self, _name: &JobName, _peak: Option<HeldPeak>) -> Result<(), Unreachable> {
        Err(refused())
    }

    fn promised(&self) -> Result<Vec<Promised>, Unreachable> {
        Err(refused())
    }

    fn reserved(&self) -> Result<Vec<Reserved>, Unreachable> {
        Err(refused())
    }

    fn line(&self) -> Result<Vec<InLine>, Unreachable> {
        Err(refused())
    }

    fn admission(&self) -> Result<Admission, NotAdmitted> {
        Err(refused().into())
    }
}

fn refused() -> Unreachable {
    Unreachable {
        runner: os::A_JOB_RUNNER,
        why: String::from(PREVIEW_CHANGES_NOTHING),
    }
}

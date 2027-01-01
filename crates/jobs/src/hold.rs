use std::borrow::Cow;
use std::path::PathBuf;

use jiff::Timestamp;
use machines::Machine;
use machines::job::State;
use os::{HeldFor, JobName, SlotUse};
use serde::Serialize;

use crate::reservation::Counted;
use crate::types::{Request, Room};
use crate::{Error, Job, JobId, Jobs, load_job, machine_file};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum TakesSlots {
    #[default]
    WhileItRuns,
    Holding(HeldFor),
    InsideHold(JobId),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SlotHold {
    pub job: JobName,
    pub since: Option<Timestamp>,
    pub held_for: HeldFor,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub inside: Vec<JobName>,
}

impl SlotHold {
    pub fn in_words(&self) -> String {
        let since = self.since.map_or_else(String::new, |since| {
            format!(" since {}", since.strftime("%Y-%m-%d %H:%M:%S UTC"))
        });
        format!("held{since} for {}", self.held_for)
    }
}

pub(crate) struct Takers {
    pub held_by: Vec<JobName>,
    pub holds: Vec<SlotHold>,
}

impl Takers {
    pub(crate) fn of(counted: &Counted, slot: &str) -> Takers {
        let mut takers = Takers {
            held_by: Vec::new(),
            holds: Vec::new(),
        };
        let mut inside = Vec::new();
        for service in counted
            .all()
            .filter(|service| service.slots.iter().any(|taken| taken == slot))
        {
            match &service.slot_use {
                SlotUse::WhileItRuns => {}
                SlotUse::Holds(held_for) => takers.holds.push(SlotHold {
                    job: service.name.clone(),
                    since: service.launched_at,
                    held_for: held_for.clone(),
                    inside: Vec::new(),
                }),
                SlotUse::Inside(hold) => {
                    inside.push((hold, &service.name));
                    continue;
                }
            }
            takers.held_by.push(service.name.clone());
        }
        for (hold, job) in inside {
            match takers.holds.iter_mut().find(|held| held.job == *hold) {
                Some(held) => held.inside.push(job.clone()),
                None => takers.held_by.push(job.clone()),
            }
        }
        takers
    }
}

impl Room {
    fn is_held_by(&self, slot: &str, hold: &JobName) -> bool {
        self.slots
            .iter()
            .filter(|seen| seen.name == slot)
            .any(|seen| seen.holds.iter().any(|held| held.job == *hold))
    }

    pub(crate) fn lacks_hold(&self, slot_use: &SlotUse) -> bool {
        let SlotUse::Inside(hold) = slot_use else {
            return false;
        };
        let stands = |slot: &crate::Slot| self.is_held_by(&slot.name, hold);
        self.unseen.is_none() && !self.slots.iter().any(stands)
    }

    pub(crate) fn slots_to_ask_for(&self, request: &Request, slot_use: &SlotUse) -> Vec<String> {
        let is_its_own = |slot: &String| match slot_use {
            SlotUse::Inside(hold) => self.is_held_by(slot, hold),
            SlotUse::WhileItRuns | SlotUse::Holds(_) => false,
        };
        let slots = request.slots.iter();
        slots.filter(|slot| !is_its_own(slot)).cloned().collect()
    }
}

impl Job {
    pub fn hold(&self) -> Result<&HeldFor, Error> {
        self.spec.held_for.as_ref().ok_or(Error::NoHold(self.id))
    }
}

impl Jobs<'_> {
    pub fn taking_slots(mut self, takes_slots: TakesSlots) -> Self {
        self.takes_slots = takes_slots;
        self
    }

    pub(crate) fn uses_slots<'r>(
        &self,
        request: &'r Request,
        now: Timestamp,
    ) -> Result<(Cow<'r, Request>, SlotUse), Error> {
        match &self.takes_slots {
            TakesSlots::WhileItRuns => Ok((Cow::Borrowed(request), SlotUse::WhileItRuns)),
            TakesSlots::Holding(held_for) => {
                self.refuse_a_hold_nobody_heeds(request, now)?;
                Ok((Cow::Borrowed(request), SlotUse::Holds(held_for.clone())))
            }
            TakesSlots::InsideHold(id) => {
                let hold = load_job(self.store.sql()?, *id)?;
                hold.hold()?;
                if hold.state.is_final() || hold.state == State::Stopping {
                    return Err(Error::HoldOver(*id));
                }
                let mut request = request.clone();
                for slot in hold.spec.slots {
                    if !request.slots.contains(&slot) {
                        request.slots.push(slot);
                    }
                }
                Ok((Cow::Owned(request), SlotUse::Inside(hold.name)))
            }
        }
    }

    fn refuse_a_hold_nobody_heeds(&self, request: &Request, now: Timestamp) -> Result<(), Error> {
        let limits = self.machine_limits(now)?.in_effect;
        let unlimited = |slot: &&String| {
            !limits.slots.contains_key(*slot) && !self.policy.slots.contains_key(*slot)
        };
        match request.slots.iter().find(unlimited) {
            Some(slot) => Err(Error::NoLimitToHold {
                slot: slot.clone(),
                file: self.limits_file(),
            }),
            None => Ok(()),
        }
    }

    fn limits_file(&self) -> PathBuf {
        let given = self.policy.machine_file.clone();
        given.unwrap_or_else(machine_file)
    }
}

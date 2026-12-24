use jiff::{SignedDuration, Timestamp};
use machines::place_in_line::{Event, State};
use machines::{Machine, step};
use os::{Admission, EarlierPeak, InLine, JobName, Ticket};
use serde::Serialize;

use crate::types::{Expected, Promise, Room};
use crate::{DEFAULT_ROOM_POLL, Request};

pub const FIRST_IN_LINE_POLL: SignedDuration = SignedDuration::from_secs(5);
pub const PLACE_LASTS_UNHEARD: SignedDuration = SignedDuration::from_secs(90);
pub const PLACE_IN_LINE_EVENT: &str = "job.place_in_line";
const _: () = assert!(
    PLACE_LASTS_UNHEARD.as_secs() as u64
        > DEFAULT_ROOM_POLL.as_secs() as u64 + os::ADMISSION_WAIT.as_secs(),
    "a command that waits for a slot asks every DEFAULT_ROOM_POLL and may then wait os::ADMISSION_WAIT for the lock: keep PLACE_LASTS_UNHEARD above both together, or it loses its place while it asks"
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlaceFor {
    pub slot: String,
    pub place: usize,
    pub of: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Standing {
    pub places: Vec<PlaceFor>,
    pub goes_first: Vec<JobName>,
    pub is_next: bool,
}

impl Standing {
    pub(crate) fn slots(&self) -> impl Iterator<Item = &str> {
        self.places
            .iter()
            .filter(|place| place.place > 1)
            .map(|place| place.slot.as_str())
    }
}

pub(crate) struct Asking {
    pub merge_check: bool,
    pub asked_at: Timestamp,
    pub wait: Option<JobName>,
    pub rested: Option<JobName>,
    pub asker: Option<String>,
}

#[derive(Default)]
pub(crate) struct AskedBefore {
    pub wait: Option<JobName>,
    pub asked_at: Option<Timestamp>,
}

impl Asking {
    pub(crate) fn of(
        request: &Request,
        prefix: &str,
        before: AskedBefore,
        line: &[Ticket],
        now: Timestamp,
    ) -> Asking {
        let asker = request.tag.as_ref().map(|tag| format!("{prefix}{tag}"));
        let rested = line
            .iter()
            .find(|ticket| ticket.resting && asker.is_some() && ticket.asker == asker);
        let mut asked_at = rested
            .map(|ticket| ticket.asked_at)
            .into_iter()
            .chain(before.asked_at)
            .min()
            .unwrap_or(now);
        let rested = rested.map(|ticket| ticket.wait.clone());
        let taken = |at: Timestamp| {
            line.iter().any(|ticket| {
                ticket.asked_at == at
                    && Some(&ticket.wait) != before.wait.as_ref()
                    && Some(&ticket.wait) != rested.as_ref()
            })
        };
        while taken(asked_at) {
            asked_at += SignedDuration::from_millis(1);
        }
        Asking {
            merge_check: request.merge_check,
            asked_at,
            wait: before.wait,
            rested,
            asker,
        }
    }

    pub(crate) fn refused<'r>(
        self,
        request: &'r Request,
        memory_earlier_peak: Option<EarlierPeak>,
        room: &'r Room,
        now: Timestamp,
    ) -> Refused<'r> {
        Refused {
            asking: self,
            request,
            memory_earlier_peak,
            room,
            now,
        }
    }

    fn is_behind(&self, ticket: &Ticket) -> bool {
        !ticket.resting
            && Some(&ticket.wait) != self.wait.as_ref()
            && turn(ticket) < (!self.merge_check, self.asked_at)
    }
}

pub(crate) struct Refused<'r> {
    asking: Asking,
    request: &'r Request,
    memory_earlier_peak: Option<EarlierPeak>,
    room: &'r Room,
    now: Timestamp,
}

impl Refused<'_> {
    pub(crate) fn now(&self) -> Timestamp {
        self.now
    }

    fn ticket(&self, wait: JobName) -> Ticket {
        Ticket {
            wait,
            asker: self.asking.asker.clone(),
            merge_check: self.asking.merge_check,
            asked_at: self.asking.asked_at,
            heard_at: self.now,
            resting: false,
            slots: self.request.slots.clone(),
            memory_needed: self.request.memory_needed,
            memory_earlier_peak: self.memory_earlier_peak,
            memory_reserve: self.room.reserve,
            disk_refuses: self.room.disk.refuses(),
        }
    }

    pub(crate) fn takes_its_place(
        &self,
        place: Option<PlaceInLine>,
        wait: JobName,
        admission: &Admission,
    ) -> Option<PlaceInLine> {
        let ticket = self.ticket(wait);
        match place {
            Some(mut place) if self.room.line.iter().any(|seen| seen.wait == ticket.wait) => {
                place.asks_again(admission, ticket);
                Some(place)
            }
            ended => {
                if let Some(ended) = ended {
                    ended.was_ended_by_another();
                }
                PlaceInLine::join(admission, ticket, self.asking.rested.as_ref())
            }
        }
    }

    pub(crate) fn asked_at(&self) -> Timestamp {
        self.asking.asked_at
    }
}

fn turn(ticket: &Ticket) -> (bool, Timestamp) {
    (!ticket.merge_check, ticket.asked_at)
}

fn expected_of(ticket: &Ticket) -> Option<Expected> {
    ticket
        .memory_needed
        .map(|needed| Expected::incoming(needed, ticket.memory_earlier_peak))
}

pub(crate) fn still_in_line(
    read: Vec<InLine>,
    admission: Option<&Admission>,
    now: Timestamp,
) -> Vec<Ticket> {
    let mut line = Vec::new();
    for InLine {
        ticket,
        process_gone,
    } in read
    {
        let over = if now.duration_since(ticket.heard_at) > PLACE_LASTS_UNHEARD {
            Event::StoppedAsking
        } else if process_gone && !ticket.resting {
            Event::ProcessGone
        } else {
            line.push(ticket);
            continue;
        };
        if let Some(admission) = admission {
            let from = if ticket.resting {
                State::Resting
            } else {
                State::InLine
            };
            match admission.end_place(&ticket.wait) {
                Ok(()) => {
                    moved(&ticket, from, over);
                }
                Err(error) => not_kept(&ticket.wait, &error),
            }
        }
    }
    line.sort_by(|a, b| (turn(a), &a.wait).cmp(&(turn(b), &b.wait)));
    line
}

fn not_kept(wait: &JobName, error: &os::Unreachable) {
    tracing::warn!(
        name: "job.place_in_line_not_kept",
        machine = State::NAME,
        wait = wait.as_str(),
        why = error.why,
        "job.place_in_line_not_kept"
    );
}

fn moved(ticket: &Ticket, from: State, event: Event) -> Option<State> {
    let to = step(from, event).ok()?;
    if from != to {
        tracing::info!(
            name: "job.place_in_line",
            machine = State::NAME,
            wait = ticket.wait.as_str(),
            slots = ticket.slots.join(","),
            asked_at = %ticket.asked_at,
            %from,
            %event,
            %to,
            "job.place_in_line"
        );
    }
    Some(to)
}

pub(crate) struct PlaceInLine {
    ticket: Ticket,
    state: State,
    kept: Option<os::Place>,
}

impl PlaceInLine {
    pub(crate) fn join(
        admission: &Admission,
        ticket: Ticket,
        rested: Option<&JobName>,
    ) -> Option<PlaceInLine> {
        let kept = match admission.join_line(&ticket) {
            Ok(kept) => kept,
            Err(error) => {
                not_kept(&ticket.wait, &error);
                return None;
            }
        };
        let state = match rested {
            Some(rested) => {
                if let Err(error) = admission.end_place(rested) {
                    not_kept(rested, &error);
                }
                moved(&ticket, State::Resting, Event::AskedAgain)?
            }
            None => State::INITIAL,
        };
        Some(PlaceInLine {
            ticket,
            state,
            kept: Some(kept),
        })
    }

    pub(crate) fn asks_again(&mut self, admission: &Admission, ticket: Ticket) {
        let Some(kept) = &mut self.kept else {
            return;
        };
        if let Some(to) = moved(&ticket, self.state, Event::AskedAgain) {
            self.state = to;
        }
        if let Err(error) = admission.hear_place(kept, &ticket) {
            not_kept(&ticket.wait, &error);
        }
        self.ticket = ticket;
    }

    pub(crate) fn was_ended_by_another(mut self) {
        self.kept = None;
    }

    pub(crate) fn rest(mut self, now: Timestamp) {
        let Some(kept) = self.kept.take() else {
            return;
        };
        if let Some(to) = moved(&self.ticket, self.state, Event::CallerPaused) {
            self.state = to;
            let ticket = Ticket {
                resting: true,
                heard_at: now,
                ..self.ticket.clone()
            };
            if let Err(error) = kept.rest(&ticket) {
                not_kept(&ticket.wait, &error);
            }
        }
    }

    pub(crate) fn end(&mut self, event: Event) {
        if self.kept.take().is_some()
            && let Some(to) = moved(&self.ticket, self.state, event)
        {
            self.state = to;
        }
    }
}

impl Drop for PlaceInLine {
    fn drop(&mut self) {
        self.end(Event::Left);
    }
}

pub(crate) fn took_up_its_rested_place(admission: &Admission, line: &[Ticket], asking: &Asking) {
    let Some(ticket) = line
        .iter()
        .find(|ticket| Some(&ticket.wait) == asking.rested.as_ref())
    else {
        return;
    };
    if let Err(error) = admission.end_place(&ticket.wait) {
        not_kept(&ticket.wait, &error);
    }
    if let Some(again) = moved(ticket, State::Resting, Event::AskedAgain) {
        moved(ticket, again, Event::Admitted);
    }
}

impl Room {
    fn is_limited(&self, slot: &str) -> bool {
        self.slot(slot).capacity.is_some()
    }

    fn has_memory_for_ticket(&self, ticket: &Ticket) -> bool {
        expected_of(ticket).is_none_or(|expected| {
            self.left_keeping(ticket.memory_reserve, expected.margin)
                .is_some_and(|left| left >= expected.size)
        })
    }

    fn would_admit(&self, ticket: &Ticket) -> bool {
        self.unseen.is_none()
            && !ticket.disk_refuses
            && self.has_memory_for_ticket(ticket)
            && self.full_slots(&ticket.slots).is_empty()
    }

    fn promise_to(&mut self, ticket: &Ticket, holds_memory: bool) {
        for slot in &mut self.slots {
            if ticket.slots.contains(&slot.name) {
                slot.held_by.push(ticket.wait.clone());
            }
        }
        if holds_memory && let Some(expected) = expected_of(ticket) {
            self.promised
                .push(Promise::to_one_in_line(ticket, expected));
        }
    }

    pub(crate) fn standing(
        &self,
        asking: &Asking,
        expected: Option<&Expected>,
        slots: &[String],
    ) -> Standing {
        let limited: Vec<&String> = slots.iter().filter(|slot| self.is_limited(slot)).collect();
        if limited.is_empty() {
            return Standing::default();
        }
        let ahead: Vec<&Ticket> = self
            .line
            .iter()
            .filter(|ticket| asking.is_behind(ticket))
            .collect();
        let mut after_them = self.clone();
        let mut goes_first = Vec::new();
        for ticket in &ahead {
            if !after_them.would_admit(ticket) {
                continue;
            }
            let same_slot = limited.iter().any(|slot| ticket.slots.contains(slot));
            after_them.promise_to(ticket, same_slot);
            if same_slot {
                goes_first.push(ticket.wait.clone());
            }
        }
        if self.refuses(expected, slots) || !after_them.refuses(expected, slots) {
            goes_first.clear();
        }
        let wants = |ticket: &Ticket, slot: &str| ticket.slots.iter().any(|named| named == slot);
        let is_next = limited.iter().any(|slot| {
            let could_go = ahead
                .iter()
                .filter(|ticket| {
                    wants(ticket, slot)
                        && !ticket.disk_refuses
                        && self.has_memory_for_ticket(ticket)
                })
                .count();
            self.slot(slot)
                .capacity
                .is_some_and(|capacity| could_go < capacity as usize)
        });
        let places = limited
            .iter()
            .map(|slot| {
                let others = self.line.iter().filter(|ticket| {
                    !ticket.resting
                        && Some(&ticket.wait) != asking.wait.as_ref()
                        && wants(ticket, slot)
                });
                PlaceFor {
                    slot: (*slot).clone(),
                    place: ahead.iter().filter(|ticket| wants(ticket, slot)).count() + 1,
                    of: others.count() + 1,
                }
            })
            .collect();
        Standing {
            places,
            goes_first,
            is_next,
        }
    }

    pub fn places_of(&self, wait: &str) -> Vec<PlaceFor> {
        let Some(own) = self
            .line
            .iter()
            .find(|ticket| ticket.wait.as_str() == wait && !ticket.resting)
        else {
            return Vec::new();
        };
        own.slots
            .iter()
            .filter(|slot| self.is_limited(slot))
            .filter_map(|slot| {
                let waiting = self.waiting_for(slot);
                let place = waiting.iter().position(|ticket| ticket.wait == own.wait)?;
                Some(PlaceFor {
                    slot: slot.clone(),
                    place: place + 1,
                    of: waiting.len(),
                })
            })
            .collect()
    }

    pub fn waiting_for(&self, slot: &str) -> Vec<&Ticket> {
        self.line
            .iter()
            .filter(|ticket| !ticket.resting && ticket.slots.iter().any(|named| named == slot))
            .collect()
    }
}

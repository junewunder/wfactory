use jiff::{SignedDuration, Timestamp};
use machines::place_in_line::{Event, State};
use machines::{Machine, memory_hold as hold, step};
use os::{Admission, EarlierPeak, InLine, JobName, SaidInLine, Ticket};
use serde::Serialize;

use crate::memory_hold::{self, HeldForACheck};
use crate::types::{Expected, NoRoom, Promise, Room};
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
    pub memory_held_for: Vec<HeldForACheck>,
    pub is_next: bool,
}

impl Standing {
    pub(crate) fn lets_others_go_first(&self) -> bool {
        !self.goes_first.is_empty() || !self.memory_held_for.is_empty()
    }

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
    pub factory: String,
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
            factory: prefix.to_owned(),
        }
    }

    pub(crate) fn refused<'r>(
        self,
        request: &'r Request,
        memory_earlier_peak: Option<EarlierPeak>,
        no_room: &'r NoRoom,
        now: Timestamp,
    ) -> Refused<'r> {
        Refused {
            asking: self,
            request,
            memory_earlier_peak,
            no_room,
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
    no_room: &'r NoRoom,
    now: Timestamp,
}

impl Refused<'_> {
    pub(crate) fn keeps_a_place(&self) -> bool {
        !self.no_room.standing.places.is_empty()
            || (self.asking.merge_check && self.request.memory_needed.is_some())
    }

    pub(crate) fn is_next(&self) -> bool {
        self.no_room.standing.is_next
    }

    fn told_its_memory_hold(&self, expected: &Expected) -> Option<hold::Event> {
        if self.no_room.room.unseen.is_some() || self.no_room.room.available.known().is_none() {
            return None;
        }
        let waits_for_memory = !self.no_room.room.has_memory_for(expected)
            || !self.no_room.standing.memory_held_for.is_empty();
        let lacks_nothing_else = !self.no_room.room.disk.refuses()
            && self.no_room.room.full_slots(&self.request.slots).is_empty()
            && self.no_room.standing.goes_first.is_empty();
        Some(
            if waits_for_memory
                && lacks_nothing_else
                && self.no_room.room.has_ever_memory_for(expected)
            {
                hold::Event::LacksOnlyMemory
            } else {
                hold::Event::CouldNotUseIt
            },
        )
    }

    pub(crate) fn now(&self) -> Timestamp {
        self.now
    }

    fn ticket(&self, wait: JobName, since: Timestamp) -> Ticket {
        let ticket = Ticket {
            wait,
            asker: self.asking.asker.clone(),
            merge_check: self.asking.merge_check,
            asked_at: self.asking.asked_at,
            heard_at: self.now,
            resting: false,
            slots: self.request.slots.clone(),
            memory_needed: self.request.memory_needed,
            memory_earlier_peak: self.memory_earlier_peak,
            memory_reserve: self.no_room.room.reserve,
            disk_refuses: self.no_room.room.disk.refuses(),
            memory_held: None,
            said: Some(SaidInLine {
                factory: self.asking.factory.clone(),
                pid: std::process::id(),
                argv: os::logged_argv(&self.request.command),
                dir: self.request.dir.display().to_string(),
                tag: self.request.tag.clone(),
                since,
                why: self.no_room.to_string(),
            }),
        };
        let Some(expected) = expected_of(&ticket).filter(|_| ticket.merge_check) else {
            return ticket;
        };
        let before = self
            .no_room
            .room
            .line
            .iter()
            .find(|seen| seen.wait == ticket.wait)
            .and_then(|seen| seen.memory_held.as_ref());
        let event = self.told_its_memory_hold(&expected);
        let memory_held = memory_hold::after_a_refusal(
            &ticket,
            before,
            event,
            &self.asking.factory,
            self.request,
            self.now,
        );
        Ticket {
            memory_held,
            ..ticket
        }
    }

    pub(crate) fn takes_its_place(
        &self,
        place: Option<PlaceInLine>,
        wait: JobName,
        since: Timestamp,
        admission: &Admission,
    ) -> Option<PlaceInLine> {
        let ticket = self.ticket(wait, since);
        match place {
            Some(mut place)
                if self
                    .no_room
                    .room
                    .line
                    .iter()
                    .any(|seen| seen.wait == ticket.wait) =>
            {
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

pub(crate) enum Size {
    Declared(Expected),
    OfEarlierRuns(Expected),
    OfAHold,
    Unknown,
}

impl Size {
    pub(crate) fn of(needed: Option<u64>, earlier_peak: Option<EarlierPeak>) -> Size {
        match (needed, earlier_peak) {
            (Some(needed), _) => Size::Declared(Expected::incoming(needed, earlier_peak)),
            (None, Some(peak)) => Size::OfEarlierRuns(Expected::of_earlier_runs(peak)),
            (None, None) => Size::Unknown,
        }
    }

    pub(crate) fn declared(&self) -> Option<&Expected> {
        match self {
            Size::Declared(expected) => Some(expected),
            Size::OfEarlierRuns(_) | Size::OfAHold | Size::Unknown => None,
        }
    }

    pub(crate) fn expected(&self) -> Option<&Expected> {
        match self {
            Size::Declared(expected) | Size::OfEarlierRuns(expected) => Some(expected),
            Size::OfAHold | Size::Unknown => None,
        }
    }

    fn is_known_to_fit(&self, room: &Room) -> bool {
        matches!(self, Size::OfAHold)
            || self
                .expected()
                .is_some_and(|expected| room.has_memory_for(expected))
    }
}

fn size_of(ticket: &Ticket) -> Size {
    Size::of(ticket.memory_needed, ticket.memory_earlier_peak)
}

pub(crate) fn expected_of(ticket: &Ticket) -> Option<Expected> {
    size_of(ticket).declared().cloned()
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
                    memory_hold::ends(&ticket, hold::Event::PlaceEnded, now);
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
        memory_hold::ends(&self.ticket, hold::Event::PlaceEnded, now);
        if let Some(to) = moved(&self.ticket, self.state, Event::CallerPaused) {
            self.state = to;
            let ticket = Ticket {
                resting: true,
                heard_at: now,
                memory_held: None,
                ..self.ticket.clone()
            };
            if let Err(error) = kept.rest(&ticket) {
                not_kept(&ticket.wait, &error);
            }
        }
    }

    pub(crate) fn end(&mut self, event: Event, now: Timestamp) {
        if self.kept.take().is_none() {
            return;
        }
        let hold_ends = match event {
            Event::Admitted => hold::Event::Admitted,
            _ => hold::Event::PlaceEnded,
        };
        memory_hold::ends(&self.ticket, hold_ends, now);
        if let Some(to) = moved(&self.ticket, self.state, event) {
            self.state = to;
        }
    }
}

impl Drop for PlaceInLine {
    fn drop(&mut self) {
        self.end(Event::Left, self.ticket.heard_at);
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

    pub(crate) fn hold_memory_for(&mut self, ticket: &Ticket) {
        if let Some(expected) = expected_of(ticket) {
            self.reserve = self.reserve.max(ticket.memory_reserve);
            self.promised
                .push(Promise::to_one_in_line(ticket, expected));
        }
    }

    pub(crate) fn standing(&self, asking: &Asking, size: &Size, slots: &[String]) -> Standing {
        let limited: Vec<&String> = slots.iter().filter(|slot| self.is_limited(slot)).collect();
        let ahead: Vec<&Ticket> = self
            .line
            .iter()
            .filter(|ticket| asking.is_behind(ticket))
            .collect();
        let mut after_them = self.clone();
        let mut beside_held_memory = self.clone();
        let mut goes_first = Vec::new();
        let mut memory_held_for = Vec::new();
        for ticket in &ahead {
            let can_start = after_them.would_admit(ticket)
                && (memory_held_for.is_empty()
                    || size_of(ticket).is_known_to_fit(&beside_held_memory));
            let held = HeldForACheck::of(ticket);
            if held.is_some() {
                after_them.hold_memory_for(ticket);
                beside_held_memory.hold_memory_for(ticket);
            }
            let same_slot = limited.iter().any(|slot| ticket.slots.contains(slot));
            if can_start {
                after_them.promise_to(ticket, same_slot && held.is_none());
                if same_slot {
                    goes_first.push(ticket.wait.clone());
                }
            }
            memory_held_for.extend(held);
        }
        let declared = size.declared();
        let fits_beside_held_memory =
            memory_held_for.is_empty() || size.is_known_to_fit(&beside_held_memory);
        let waits_for_those_ahead = after_them.refuses(declared, slots) || !fits_beside_held_memory;
        if self.refuses(declared, slots) || !waits_for_those_ahead {
            goes_first.clear();
            memory_held_for.clear();
        } else if fits_beside_held_memory {
            memory_held_for.clear();
        } else if after_them.full_slots(slots).is_empty() {
            goes_first.clear();
        }
        let wants = |ticket: &Ticket, slot: &str| ticket.slots.iter().any(|named| named == slot);
        let is_next_for_a_slot = limited.iter().any(|slot| {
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
        let is_next_for_memory =
            asking.merge_check && !ahead.iter().any(|ticket| ticket.merge_check);
        Standing {
            places,
            goes_first,
            memory_held_for,
            is_next: is_next_for_a_slot || is_next_for_memory,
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

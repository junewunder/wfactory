use std::fmt::Display;
use std::path::PathBuf;

use jiff::Timestamp;
use machines::memory_hold::{Event, State};
use machines::{Machine, step};
use os::{JobName, MemoryHeld, Ticket};
use serde::Serialize;

use crate::Request;
use crate::line::expected_of;
use crate::types::{Expected, Room, bytes_in_words};

pub const MEMORY_HOLD_EVENT: &str = "job.memory_hold";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HeldForACheck {
    pub wait: JobName,
    pub command: Vec<String>,
    pub dir: PathBuf,
    pub since: Timestamp,
    pub size: u64,
}

impl HeldForACheck {
    pub(crate) fn of(ticket: &Ticket) -> Option<HeldForACheck> {
        if ticket.resting {
            return None;
        }
        let held = ticket.memory_held.as_ref()?;
        Some(HeldForACheck {
            wait: ticket.wait.clone(),
            command: held.command.clone(),
            dir: held.dir.clone(),
            since: held.since,
            size: expected_of(ticket)?.size,
        })
    }
}

impl Display for HeldForACheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} for {:?} in {}, since {}",
            bytes_in_words(self.size),
            self.command,
            self.dir.display(),
            self.since.strftime("%Y-%m-%d %H:%M:%S UTC")
        )
    }
}

pub(crate) fn any_memory_is_held(line: &[Ticket]) -> bool {
    line.iter()
        .any(|ticket| HeldForACheck::of(ticket).is_some())
}

fn state_of(held: Option<&MemoryHeld>) -> State {
    match held {
        Some(_) => State::Held,
        None => State::NotHeld,
    }
}

fn moved(ticket: &Ticket, held: &MemoryHeld, event: Event, from: State, to: State, now: Timestamp) {
    if from == to {
        return;
    }
    tracing::info!(
        name: "job.memory_hold",
        machine = State::NAME,
        wait = ticket.wait.as_str(),
        argv = format!("{:?}", held.command),
        dir = %held.dir.display(),
        memory_size = expected_of(ticket).map(|expected| expected.size),
        since = %held.since,
        held_ms = i64::try_from(now.duration_since(held.since).as_millis()).unwrap_or(i64::MAX),
        %from,
        %event,
        %to,
        "job.memory_hold"
    );
}

pub(crate) fn after_a_refusal(
    ticket: &Ticket,
    before: Option<&MemoryHeld>,
    event: Option<Event>,
    request: &Request,
    now: Timestamp,
) -> Option<MemoryHeld> {
    let from = state_of(before);
    let Some((event, to)) = event.and_then(|event| Some((event, step(from, event).ok()?))) else {
        return before.cloned();
    };
    let held = before.cloned().unwrap_or_else(|| MemoryHeld {
        since: now,
        command: request.command.clone(),
        dir: request.dir.clone(),
    });
    moved(ticket, &held, event, from, to, now);
    (to == State::Held).then_some(held)
}

pub(crate) fn ends(ticket: &Ticket, event: Event, now: Timestamp) {
    if let Some(held) = &ticket.memory_held
        && let Ok(to) = step(State::Held, event)
    {
        moved(ticket, held, event, State::Held, to, now);
    }
}

impl Room {
    pub(crate) fn has_ever_memory_for(&self, incoming: &Expected) -> bool {
        self.available.known().is_some_and(|available| {
            self.promised
                .iter()
                .map(|promise| promise.held.known().unwrap_or(promise.expected.size))
                .fold(
                    available.saturating_add(self.used_by_undeclared),
                    u64::saturating_add,
                )
                .saturating_sub(self.reserve)
                .saturating_sub(incoming.margin)
                >= incoming.size
        })
    }

    pub(crate) fn holds_memory_for_a_check(&self) -> bool {
        any_memory_is_held(&self.line)
    }

    pub fn memory_held_for_checks(&self) -> Vec<HeldForACheck> {
        self.line.iter().filter_map(HeldForACheck::of).collect()
    }

    pub fn held_for_merge_checks(&self) -> u64 {
        self.memory_held_for_checks()
            .iter()
            .fold(0, |sum, held| sum.saturating_add(held.size))
    }

    pub fn left_beside_what_checks_wait_for(&self) -> Option<u64> {
        let mut beside_them = self.clone();
        for ticket in self
            .line
            .iter()
            .filter(|ticket| HeldForACheck::of(ticket).is_some())
        {
            beside_them.hold_memory_for(ticket);
        }
        beside_them.left()
    }
}

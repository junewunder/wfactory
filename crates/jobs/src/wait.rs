use std::fmt::Display;
use std::sync::atomic::{AtomicU64, Ordering};

use jiff::{SignedDuration, Timestamp};
use machines::place_in_line;
use machines::room_wait::{Event, State};
use machines::{Illegal, Machine, step};
use os::{Admission, JobName, MemoryPressure};
use serde::Serialize;

use crate::line::{AskedBefore, FIRST_IN_LINE_POLL, PlaceInLine, Refused};
use crate::{Job, NoRoom, Reads, Request, bytes_in_words};

pub const DEFAULT_ROOM_POLL: SignedDuration = SignedDuration::from_secs(15);
pub const MAX_ROOM_POLL: SignedDuration = SignedDuration::from_mins(1);
pub const ROOM_LOG_EVERY: SignedDuration = SignedDuration::from_mins(10);
pub const WAIT_HEARD_WITHIN: SignedDuration = SignedDuration::from_mins(12);
pub const REFUSED_EVENT: &str = "job.refused";
pub const LAUNCHED_EVENT: &str = "job.launched";
pub const ENDED_EVENT: &str = "job.ended";
pub const WAITS_FOR_ROOM_EVENT: &str = "job.waits_for_room";
pub const FOUND_ROOM_EVENT: &str = "job.found_room";
pub const LEFT_WITHOUT_ROOM_EVENT: &str = "job.left_without_room";
pub const CALLER_STOPPED_ASKING: &str = "its caller stopped asking";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Lacks {
    pub disk: bool,
    pub turn: bool,
    pub unseen: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub high_memory_pressure: Option<MemoryPressure>,
    pub memory: Option<u64>,
    pub memory_goes_to_a_merge_check: bool,
    pub slots: Vec<String>,
}

impl NoRoom {
    fn slots_not_given(&self) -> Vec<String> {
        let full = self.room.full_slots(&self.slots);
        let goes_to_others = |name: &String| {
            !self.standing.goes_first.is_empty() && self.standing.slots().any(|slot| slot == name)
        };
        self.slots
            .iter()
            .filter(|name| full.iter().any(|slot| slot.name == **name) || goes_to_others(name))
            .cloned()
            .collect()
    }

    pub fn lacks(&self) -> Lacks {
        Lacks {
            disk: self.room.disk.refuses(),
            unseen: self.room.unseen.is_some(),
            turn: self.lock_busy.is_some(),
            high_memory_pressure: self.high_memory_pressure(),
            memory: self
                .lacks_bytes()
                .or(self
                    .expected
                    .as_ref()
                    .filter(|_| self.waits_behind_memory_held_for_a_check()))
                .map(|expected| expected.size),
            memory_goes_to_a_merge_check: self.waits_behind_memory_held_for_a_check(),
            slots: self.slots_not_given(),
        }
    }
}

impl Display for Lacks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut lacks: Vec<String> = Vec::new();
        if self.disk {
            lacks.push(String::from("disk space"));
        }
        if self.turn {
            lacks.push(String::from("its turn at the machine's admission lock"));
        }
        if self.unseen {
            lacks.push(String::from(
                "a reading of the jobs running on this machine",
            ));
        }
        if self.high_memory_pressure.is_some() {
            lacks.push(String::from("memory pressure to ease"));
        }
        let whose = if self.memory_goes_to_a_merge_check {
            " beside what is held for a merge check"
        } else {
            ""
        };
        match self.memory {
            Some(memory) => lacks.push(format!("{} of memory{whose}", bytes_in_words(memory))),
            None if self.memory_goes_to_a_merge_check => lacks.push(format!("memory{whose}")),
            None => {}
        }
        lacks.extend(self.slots.iter().map(|slot| format!("the slot {slot}")));
        write!(f, "{}", lacks.join(", "))
    }
}

static WAITS_BEGUN: AtomicU64 = AtomicU64::new(0);

pub struct WaitForRoom<'w> {
    state: State,
    id: String,
    argv: String,
    dir: String,
    tag: Option<String>,
    merge_check: bool,
    began: Option<Timestamp>,
    heard: Option<Timestamp>,
    logged: Option<Timestamp>,
    lacks: Option<Lacks>,
    said: Vec<Lacks>,
    reads: Reads,
    place: Option<PlaceInLine>,
    asked_for_its_slots: Option<Timestamp>,
    is_next: bool,
    withdrawn: &'w dyn Fn() -> Option<String>,
}

fn never_withdrawn() -> Option<String> {
    None
}

struct Said<'s> {
    wait: &'s WaitForRoom<'s>,
    request: &'s Request,
    no_room: &'s NoRoom,
    waited_ms: i64,
}

macro_rules! waits_for_room {
    ($level:expr, $said:expr) => {{
        let said = &$said;
        let room = &said.no_room.room;
        let expected = said.no_room.expected.as_ref();
        let incoming_margin = expected.map_or(0, |expected| expected.margin);
        tracing::event!(
            name: "job.waits_for_room",
            $level,
            machine = State::NAME,
            wait = said.wait.id,
            pid = std::process::id(),
            argv = said.wait.argv,
            dir = said.wait.dir,
            tag = said.wait.tag,
            merge_check = said.wait.merge_check,
            memory_needed = said.request.memory_needed,
            memory_size = expected.map(|expected| expected.size),
            memory_basis = expected.map(|expected| expected.why()),
            available = room.available.known(),
            reserve = room.reserve,
            held_back = room.held_for_others(),
            held_for_merge_checks = room.held_for_merge_checks(),
            margin = room.margin().max(incoming_margin),
            left = room.left_with(incoming_margin),
            slots = said.request.slots.join(","),
            in_line = said.wait.place.is_some(),
            waited_ms = said.waited_ms,
            why = %said.no_room,
            "job.waits_for_room"
        )
    }};
}

enum Heard<'h> {
    Refused {
        request: &'h Request,
        no_room: &'h NoRoom,
    },
    Admitted {
        job: &'h Job,
    },
    Left {
        why: &'h str,
    },
}

impl Default for WaitForRoom<'static> {
    fn default() -> WaitForRoom<'static> {
        WaitForRoom::new()
    }
}

impl WaitForRoom<'static> {
    pub fn new() -> WaitForRoom<'static> {
        WaitForRoom::unless(&never_withdrawn)
    }
}

impl<'w> WaitForRoom<'w> {
    pub fn unless(withdrawn: &'w dyn Fn() -> Option<String>) -> WaitForRoom<'w> {
        WaitForRoom {
            state: State::INITIAL,
            id: String::new(),
            argv: String::new(),
            dir: String::new(),
            tag: None,
            merge_check: false,
            began: None,
            heard: None,
            logged: None,
            lacks: None,
            said: Vec::new(),
            reads: Reads::default(),
            place: None,
            asked_for_its_slots: None,
            is_next: false,
            withdrawn,
        }
    }

    pub(crate) fn withdrawn(&self) -> Option<String> {
        (self.withdrawn)()
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn began(&self) -> Option<Timestamp> {
        self.began
    }

    pub fn logged_at(&self) -> Option<Timestamp> {
        self.logged
    }

    pub fn lacks(&self) -> Option<&Lacks> {
        self.lacks.as_ref()
    }

    pub fn reads(&self) -> Reads {
        self.reads
    }

    pub(crate) fn read(&mut self, took: Option<std::time::Duration>) {
        if let Some(took) = took {
            self.reads.add(took);
        }
    }

    pub(crate) fn asked_before(&self) -> AskedBefore {
        AskedBefore {
            wait: JobName::new(self.id.clone()).ok(),
            asked_at: self.asked_for_its_slots.or(self.began),
        }
    }

    pub(crate) fn stands_in_line(&mut self, admission: &Admission, refused: Refused<'_>) {
        if !refused.keeps_a_place() {
            return;
        }
        self.is_named_at(refused.now());
        let since = self.began.unwrap_or(refused.now());
        if let Ok(wait) = JobName::new(self.id.clone()) {
            self.place = refused.takes_its_place(self.place.take(), wait, since, admission);
            self.asked_for_its_slots = Some(refused.asked_at());
            self.is_next = refused.is_next();
        }
    }

    pub fn asks_again_in(&self, poll: SignedDuration) -> SignedDuration {
        match &self.place {
            None => poll,
            Some(_) if self.is_next => poll.min(FIRST_IN_LINE_POLL),
            Some(_) => poll.min(DEFAULT_ROOM_POLL),
        }
    }

    pub fn leave_until_its_caller_asks_again(&mut self, why: &str, now: Timestamp) {
        if let Some(place) = self.place.take() {
            place.rest(now);
        }
        self.leave(why, now);
    }

    fn is_named_at(&mut self, now: Timestamp) {
        if self.id.is_empty() {
            self.id = format!(
                "{}-{}-{}",
                std::process::id(),
                now.as_millisecond(),
                WAITS_BEGUN.fetch_add(1, Ordering::Relaxed)
            );
        }
    }

    pub fn leave(&mut self, why: &str, now: Timestamp) {
        if !self.state.is_final() {
            let _ = self.hear(Heard::Left { why }, now);
        }
    }

    pub(crate) fn still_asks(&self) -> Result<(), Illegal> {
        step(self.state, Event::Refused).map(|_| ())
    }

    pub(crate) fn refused(
        &mut self,
        request: &Request,
        no_room: &NoRoom,
        now: Timestamp,
    ) -> Result<(), Illegal> {
        self.hear(Heard::Refused { request, no_room }, now)
    }

    pub(crate) fn admitted(&mut self, job: &Job, now: Timestamp) -> Result<(), Illegal> {
        self.hear(Heard::Admitted { job }, now)
    }

    fn hear(&mut self, heard: Heard<'_>, now: Timestamp) -> Result<(), Illegal> {
        let event = match heard {
            Heard::Refused { .. } => Event::Refused,
            Heard::Admitted { .. } => Event::Admitted,
            Heard::Left { .. } => Event::Left,
        };
        let from = self.state;
        self.state = step(from, event)?;
        let over = match event {
            Event::Refused => None,
            Event::Admitted => Some(place_in_line::Event::Admitted),
            Event::Left => Some(place_in_line::Event::Left),
        };
        if let Some(over) = over
            && let Some(mut place) = self.place.take()
        {
            place.end(over, now);
        }
        let waited_ms = self.began.map_or(0, |began| {
            i64::try_from(now.duration_since(began).as_millis()).unwrap_or(i64::MAX)
        });
        let waited_for = self
            .lacks
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        match heard {
            Heard::Refused { request, no_room } => {
                if from == State::Asking {
                    self.is_named_at(now);
                    self.argv = os::logged_argv(&request.command);
                    self.dir = request.dir.display().to_string();
                    self.tag.clone_from(&request.tag);
                    self.merge_check = request.merge_check;
                    self.began = Some(now);
                }
                self.heard = Some(now);
                let lacks = no_room.lacks();
                let said = Said {
                    wait: self,
                    request,
                    no_room,
                    waited_ms,
                };
                if !self.said.contains(&lacks) {
                    waits_for_room!(tracing::Level::INFO, said);
                    self.logged = Some(now);
                    self.said.push(lacks.clone());
                } else if self
                    .logged
                    .is_none_or(|logged| now.duration_since(logged) >= ROOM_LOG_EVERY)
                {
                    waits_for_room!(tracing::Level::DEBUG, said);
                    self.logged = Some(now);
                }
                self.lacks = Some(lacks);
            }
            Heard::Admitted { job } if from == State::Waiting => {
                tracing::info!(
                    name: "job.found_room",
                    machine = machines::job::State::NAME,
                    id = job.id.0,
                    wait = self.id,
                    argv = self.argv,
                    dir = self.dir,
                    tag = self.tag,
                    merge_check = self.merge_check,
                    waited_ms,
                    waited_for,
                    reads = self.reads.count,
                    slowest_ms = self.reads.slowest_ms(),
                    "job.found_room"
                );
            }
            Heard::Left { why } if from == State::Waiting => {
                tracing::info!(
                    name: "job.left_without_room",
                    machine = State::NAME,
                    wait = self.id,
                    argv = self.argv,
                    dir = self.dir,
                    tag = self.tag,
                    merge_check = self.merge_check,
                    waited_ms,
                    waited_for,
                    why,
                    reads = self.reads.count,
                    slowest_ms = self.reads.slowest_ms(),
                    "job.left_without_room"
                );
            }
            Heard::Admitted { .. } | Heard::Left { .. } => {}
        }
        Ok(())
    }
}

impl Drop for WaitForRoom<'_> {
    fn drop(&mut self) {
        if let Some(heard) = self.heard {
            self.leave(CALLER_STOPPED_ASKING, heard);
        }
    }
}

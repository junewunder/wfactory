use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use lane::Clock;
use machines::Machine;
use machines::tool_call::{Event, State, waits_no_longer};
use serde_json::Value;
use store::Store;

use super::Served;

pub(crate) const LOOKS_WHETHER_IT_WAS_TOLD_EVERY: SignedDuration = SignedDuration::from_millis(100);
const CANCELLED: &str = "notifications/cancelled";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Beside {
    AnyCall,
    CallsThatWait,
    CallsThatOnlyRead,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Caller {
    unit: Option<i64>,
    attempt: Option<u32>,
    effect: Option<i64>,
    owner_session: Option<String>,
    tool: Option<String>,
}

struct Call {
    number: u64,
    id: Value,
    caller: Caller,
    beside: Beside,
    state: State,
    has_begun: bool,
}

impl Call {
    fn goes(&mut self, event: Event) -> bool {
        let Some(to) = self.state.on(event) else {
            return false;
        };
        let from = std::mem::replace(&mut self.state, to);
        tracing::info!(
            name: "tool.call_moved",
            unit = self.caller.unit,
            attempt = self.caller.attempt,
            effect = self.caller.effect,
            owner_session = self.caller.owner_session,
            tool = self.caller.tool,
            machine = State::NAME,
            %from,
            %event,
            %to,
            "tool.call_moved"
        );
        true
    }

    fn only_reads(&self) -> bool {
        self.beside == Beside::AnyCall
    }
}

#[derive(Default)]
struct InFlight {
    calls: Vec<Call>,
    arrived: u64,
    works: Option<u64>,
    go_on: VecDeque<u64>,
    instructions_unheard: bool,
    not_sent: Option<std::io::Error>,
    idle_stores: Vec<Store>,
}

impl InFlight {
    fn call(&mut self, number: u64) -> Option<&mut Call> {
        self.calls.iter_mut().find(|call| call.number == number)
    }

    fn state_of(&self, number: u64) -> Option<State> {
        let call = self.calls.iter().find(|call| call.number == number)?;
        Some(call.state)
    }

    fn next_to_begin(&self) -> Option<u64> {
        let under_way = |beside: fn(Beside) -> bool| {
            self.calls
                .iter()
                .any(|call| call.has_begun && beside(call.beside))
        };
        let mut waits_before = false;
        for call in self.calls.iter().filter(|call| !call.has_begun) {
            let may_begin = match call.beside {
                Beside::AnyCall => true,
                Beside::CallsThatWait => {
                    !waits_before && !under_way(|beside| beside == Beside::CallsThatOnlyRead)
                }
                Beside::CallsThatOnlyRead => {
                    !waits_before && !under_way(|beside| beside != Beside::AnyCall)
                }
            };
            if may_begin {
                return Some(call.number);
            }
            waits_before |= !call.only_reads();
        }
        None
    }

    fn may_begin(&self, number: u64) -> bool {
        self.works.is_none() && self.go_on.is_empty() && self.next_to_begin() == Some(number)
    }

    fn may_go_on(&self, number: u64) -> bool {
        self.works.is_none() && self.go_on.front() == Some(&number)
    }
}

#[derive(Default)]
struct Shared {
    in_flight: Mutex<InFlight>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, InFlight> {
        self.in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn change<T>(&self, change: impl FnOnce(&mut InFlight) -> T) -> T {
        let changed = change(&mut self.lock());
        self.changed.notify_all();
        changed
    }

    fn wait_while(&self, still: impl FnMut(&mut InFlight) -> bool) -> MutexGuard<'_, InFlight> {
        self.changed
            .wait_while(self.lock(), still)
            .unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Clone, Default)]
pub(super) struct Calls(Arc<Shared>);

pub(super) fn cancels(message: &Value) -> Option<&Value> {
    (message.get("method").and_then(Value::as_str) == Some(CANCELLED))
        .then(|| message.pointer("/params/requestId"))
        .flatten()
}

impl Calls {
    pub(super) fn arrives(
        &self,
        id: Value,
        session: &Served,
        (tool, beside): (Option<&str>, Beside),
    ) -> ThisCall {
        let (lanes, owners) = match session {
            Served::Lane(scope) => (Some(scope), None),
            Served::Owner(owner) => (None, Some(owner.scope.server.clone())),
        };
        let caller = Caller {
            unit: lanes.map(|scope| scope.unit.id.0),
            attempt: lanes.map(|scope| scope.attempt),
            effect: lanes.map(|scope| scope.effect),
            owner_session: owners,
            tool: tool.map(str::to_owned),
        };
        let number = self.0.change(|in_flight| {
            if beside == Beside::CallsThatOnlyRead {
                for earlier in &mut in_flight.calls {
                    if earlier.beside == Beside::CallsThatWait {
                        earlier.goes(Event::Hurry);
                    }
                }
            }
            in_flight.arrived += 1;
            in_flight.calls.push(Call {
                number: in_flight.arrived,
                id,
                caller,
                beside,
                state: State::INITIAL,
                has_begun: false,
            });
            in_flight.arrived
        });
        ThisCall {
            calls: self.clone(),
            number,
        }
    }

    pub(super) fn cancel(&self, id: &Value) {
        self.0.change(|in_flight| {
            for call in in_flight.calls.iter_mut().filter(|call| call.id == *id) {
                if call.goes(Event::Cancel) {
                    break;
                }
            }
        });
    }

    pub(super) fn all_answer_now(&self) {
        self.0.change(|in_flight| {
            for call in &mut in_flight.calls {
                call.goes(Event::Hurry);
            }
        });
        drop(self.0.wait_while(|in_flight| !in_flight.calls.is_empty()));
    }

    pub(super) fn none_goes_on(&self) -> bool {
        let is_leaving = |call: &Call| State::is_final(call.state);
        self.0
            .wait_while(|in_flight| in_flight.calls.iter().any(is_leaving))
            .calls
            .is_empty()
    }

    pub(super) fn left_instructions_unheard(&self) -> bool {
        std::mem::take(&mut self.0.lock().instructions_unheard)
    }

    pub(super) fn could_not_send(&self, error: std::io::Error) {
        self.0.lock().not_sent.get_or_insert(error);
    }

    pub(super) fn not_sent(&self) -> Option<std::io::Error> {
        self.0.lock().not_sent.take()
    }

    pub(super) fn idle_store(&self) -> Option<Store> {
        self.0.lock().idle_stores.pop()
    }

    pub(super) fn is_done_with(&self, store: Store, instructions_unheard: bool) {
        let mut in_flight = self.0.lock();
        in_flight.idle_stores.push(store);
        in_flight.instructions_unheard |= instructions_unheard;
    }
}

#[derive(Clone)]
pub struct ThisCall {
    calls: Calls,
    number: u64,
}

impl ThisCall {
    pub(super) fn begins(&self) -> bool {
        let shared = &self.calls.0;
        let is_cancelled =
            |in_flight: &InFlight| in_flight.state_of(self.number) == Some(State::Cancelled);
        let mut in_flight = shared
            .wait_while(|in_flight| !in_flight.may_begin(self.number) && !is_cancelled(in_flight));
        if is_cancelled(&in_flight) {
            return false;
        }
        in_flight.works = Some(self.number);
        if let Some(call) = in_flight.call(self.number) {
            call.has_begun = true;
        }
        true
    }

    pub(super) fn lets_others_work_during<T>(&self, rest: impl FnOnce() -> T) -> T {
        let shared = &self.calls.0;
        let gave_way = shared.change(|in_flight| {
            let works = in_flight.works == Some(self.number);
            if works {
                in_flight.works = None;
            }
            works
        });
        let rested = rest();
        if gave_way {
            shared.lock().go_on.push_back(self.number);
            let mut in_flight = shared.wait_while(|in_flight| !in_flight.may_go_on(self.number));
            in_flight.go_on.pop_front();
            in_flight.works = Some(self.number);
        }
        rested
    }

    pub(super) fn lets_calls_that_wait_begin(&self) {
        self.calls.0.change(|in_flight| {
            if let Some(call) = in_flight.call(self.number) {
                call.beside = Beside::CallsThatWait;
            }
        });
    }

    fn waits_no_longer(&self) -> bool {
        let state = self.calls.0.lock().state_of(self.number);
        state.is_none_or(waits_no_longer)
    }

    pub(super) fn is_cancelled(&self) -> bool {
        matches!(
            self.calls.0.lock().state_of(self.number),
            Some(State::Cancelled | State::LeftUnanswered)
        )
    }

    pub(super) fn ends(&self) -> bool {
        self.calls.0.change(|in_flight| {
            if let Some(call) = in_flight.call(self.number) {
                call.goes(Event::End);
            }
        });
        !self.is_cancelled()
    }

    pub(super) fn leaves_when_dropped(&self) -> Leaves {
        Leaves(self.clone())
    }
}

pub(super) struct Leaves(ThisCall);

impl Drop for Leaves {
    fn drop(&mut self) {
        let number = self.0.number;
        self.0.calls.0.change(|in_flight| {
            in_flight.calls.retain(|call| call.number != number);
            in_flight.go_on.retain(|waiting| *waiting != number);
            if in_flight.works == Some(number) {
                in_flight.works = None;
            }
        });
    }
}

pub(super) struct UntilTold<'c> {
    pub(super) clock: &'c (dyn Clock + Sync),
    pub(super) call: &'c ThisCall,
}

impl Clock for UntilTold<'_> {
    fn now(&self) -> Timestamp {
        self.clock.now()
    }

    fn awake(&self) -> SignedDuration {
        self.clock.awake()
    }

    fn sleep(&self, duration: SignedDuration) {
        self.call.lets_others_work_during(|| {
            let mut left = duration;
            while left > SignedDuration::ZERO {
                let rest = left.min(LOOKS_WHETHER_IT_WAS_TOLD_EVERY);
                self.clock.sleep(rest);
                left -= rest;
                if self.is_called_off() {
                    break;
                }
            }
        });
    }

    fn is_called_off(&self) -> bool {
        self.clock.is_called_off() || self.call.waits_no_longer()
    }

    fn zone(&self) -> TimeZone {
        self.clock.zone()
    }
}

#[cfg(test)]
mod tests;

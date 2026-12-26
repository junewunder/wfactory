use std::collections::HashMap;

use jiff::Timestamp;

use super::{LONG_GAP, Part};
use crate::event::What;
use crate::line::{Sender, was_kept_by_the_app, was_stopped_while_it_ran};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Did {
    Spoke {
        ends_the_turn: bool,
    },
    Called {
        call: Option<String>,
        part: Part,
    },
    Answered {
        call: Option<String>,
        never_ran_as_a_person_refused: bool,
    },
    WasTold(Sender),
    TypedToTheApp,
    WasInterrupted,
    Failed,
    NothingOfItsOwn,
}

impl From<What> for Did {
    fn from(what: What) -> Did {
        match what {
            What::Answer { ends_the_turn, .. } => Did::Spoke { ends_the_turn },
            What::Tokens { reply: Some(_), .. } => Did::Spoke {
                ends_the_turn: false,
            },
            What::Call { id, .. } => Did::Called {
                call: id,
                part: Part::OtherTools,
            },
            What::Result {
                call,
                refused_by_a_person,
                said,
                ..
            } => Did::Answered {
                call,
                never_ran_as_a_person_refused: refused_by_a_person.is_some()
                    && !was_stopped_while_it_ran(&said),
            },
            What::Message {
                from: Sender::App,
                text,
            } if was_kept_by_the_app(&text) => Did::TypedToTheApp,
            What::Message {
                from: Sender::App, ..
            } => Did::NothingOfItsOwn,
            What::Message { from, .. } => Did::WasTold(from),
            What::Interruption => Did::WasInterrupted,
            What::ProviderError {
                ends_the_turn: true,
            } => Did::Failed,
            What::Tokens { reply: None, .. }
            | What::HookAnswered { .. }
            | What::Compaction { .. }
            | What::ProviderError {
                ends_the_turn: false,
            } => Did::NothingOfItsOwn,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Stretch {
    pub(super) from: i64,
    pub(super) until: i64,
    pub(super) part: Part,
    pub(super) unsure: bool,
}

#[derive(Default)]
pub(super) struct Thread {
    did: Vec<(Option<Timestamp>, Did)>,
}

struct Moment {
    at: Timestamp,
    has_a_time: bool,
    did: Did,
}

struct Open {
    call: Option<String>,
    part: Part,
    is_answered: bool,
}

struct Now {
    open: Vec<Open>,
    turn_is_over: bool,
}

#[derive(Default)]
struct Stretches {
    in_turns: Vec<Stretch>,
    between_turns: Vec<Stretch>,
    tail: Option<Stretch>,
}

fn as_part(stretches: Vec<Stretch>, part: Part) -> impl Iterator<Item = Stretch> {
    stretches
        .into_iter()
        .map(move |stretch| Stretch { part, ..stretch })
}

fn is_long(stretch: Stretch) -> bool {
    stretch.until - stretch.from > LONG_GAP.as_secs()
}

impl Did {
    fn is_by_the_model(&self) -> bool {
        matches!(self, Did::Spoke { .. } | Did::Called { .. })
    }
}

impl Now {
    fn before_anything_was_asked() -> Now {
        Now {
            open: Vec::new(),
            turn_is_over: true,
        }
    }

    fn at_work() -> Now {
        Now {
            open: Vec::new(),
            turn_is_over: false,
        }
    }

    fn after(&mut self, did: &Did, refused_by_a_person: &HashMap<&str, bool>) {
        if !matches!(
            did,
            Did::Answered { .. } | Did::NothingOfItsOwn | Did::TypedToTheApp
        ) {
            self.open.retain(|open| open.is_answered);
        }
        match did {
            Did::Spoke { ends_the_turn } => self.turn_is_over = *ends_the_turn,
            Did::Called { call, part } => {
                self.turn_is_over = false;
                let refused = call
                    .as_deref()
                    .and_then(|call| refused_by_a_person.get(call));
                self.open.push(Open {
                    call: call.clone(),
                    part: match refused {
                        Some(true) => Part::Person,
                        _ => *part,
                    },
                    is_answered: refused.is_some(),
                });
            }
            Did::Answered { call, .. } => {
                self.turn_is_over = false;
                self.open.retain(|open| open.call != *call);
            }
            Did::WasTold(_) => self.turn_is_over = false,
            Did::WasInterrupted | Did::Failed => self.turn_is_over = true,
            Did::TypedToTheApp | Did::NothingOfItsOwn => {}
        }
    }

    fn waits_for_the_next_turn(&self) -> bool {
        self.turn_is_over && self.open.is_empty()
    }

    fn first_open(&self, of: impl Fn(&Open) -> bool) -> Option<Part> {
        let open = self.open.iter().filter(|open| of(open));
        open.map(|open| open.part).min()
    }

    fn part_until(&self, next: &Did) -> Part {
        if next.is_by_the_model() {
            return Part::Model;
        }
        let answered = self.first_open(|open| open.is_answered);
        let interrupted = || self.first_open(|_| *next == Did::WasInterrupted);
        match answered.or_else(interrupted) {
            Some(part) => part,
            None if self.open.is_empty() => Part::Model,
            None => Part::Unaccounted,
        }
    }

    fn part_when_the_model_was_silent_for_long(&self) -> Part {
        self.first_open(|open| open.is_answered)
            .unwrap_or(Part::Unaccounted)
    }

    fn part_to_the_end(&self) -> Part {
        match self.waits_for_the_next_turn() {
            true => Part::ToBeWoken,
            false => self.first_open(|_| true).unwrap_or(Part::Unaccounted),
        }
    }
}

struct Waiting {
    stretches: Vec<Stretch>,
}

impl Waiting {
    fn ended_by(&mut self, next: &Did, stretches: &mut Stretches) {
        let waited_for = match next {
            Did::NothingOfItsOwn => return,
            Did::WasTold(Sender::Person) | Did::TypedToTheApp | Did::WasInterrupted => Part::Person,
            Did::WasTold(_) => Part::ToBeWoken,
            Did::Spoke { .. } | Did::Called { .. } | Did::Answered { .. } | Did::Failed => {
                let worked = self.stretches.pop().map(|last| Stretch {
                    part: if is_long(last) {
                        Part::Unaccounted
                    } else {
                        Part::Model
                    },
                    ..last
                });
                stretches.in_turns.extend(worked);
                Part::ToBeWoken
            }
        };
        let waited = std::mem::take(&mut self.stretches);
        stretches.between_turns.extend(as_part(waited, waited_for));
    }
}

impl Thread {
    pub(super) fn did(&mut self, at: Option<Timestamp>, did: Did) {
        self.did.push((at, did));
    }

    pub(super) fn instants(&self) -> impl Iterator<Item = i64> {
        self.did
            .iter()
            .filter_map(|(at, _)| at.map(Timestamp::as_second))
    }

    fn in_order(self) -> Vec<Moment> {
        let Some(first) = self.did.iter().find_map(|(at, _)| *at) else {
            return Vec::new();
        };
        let mut last = first;
        let mut moments: Vec<Moment> = self
            .did
            .into_iter()
            .map(|(at, did)| {
                last = at.unwrap_or(last);
                Moment {
                    at: last,
                    has_a_time: at.is_some(),
                    did,
                }
            })
            .collect();
        moments.sort_by_key(|moment| moment.at);
        moments
    }

    pub(super) fn stretches_of_the_session(self, end: i64) -> Vec<Stretch> {
        let mut stretches = self.stretches(end, Now::before_anything_was_asked());
        let mut all = stretches.in_turns;
        all.append(&mut stretches.between_turns);
        all.extend(stretches.tail);
        all
    }

    pub(super) fn stretches_of_a_subagent(self, end: i64) -> Vec<Stretch> {
        self.stretches(end, Now::at_work()).in_turns
    }

    fn stretches(self, end: i64, mut now: Now) -> Stretches {
        let moments = self.in_order();
        let refused_by_a_person: HashMap<&str, bool> = moments
            .iter()
            .filter_map(|moment| match &moment.did {
                Did::Answered {
                    call,
                    never_ran_as_a_person_refused,
                } => Some((call.as_deref()?, *never_ran_as_a_person_refused)),
                _ => None,
            })
            .collect();
        let mut waiting = Waiting {
            stretches: Vec::new(),
        };
        let mut stretches = Stretches::default();
        for (at, moment) in moments.iter().enumerate() {
            now.after(&moment.did, &refused_by_a_person);
            let from = moment.at.as_second();
            let Some(next) = moments.get(at + 1) else {
                stretches.tail = Some(Stretch {
                    from,
                    until: end,
                    part: now.part_to_the_end(),
                    unsure: false,
                });
                break;
            };
            let mut stretch = Stretch {
                from,
                until: next.at.as_second(),
                part: Part::Unaccounted,
                unsure: !(moment.has_a_time && next.has_a_time),
            };
            if now.waits_for_the_next_turn() {
                waiting.stretches.push(stretch);
                waiting.ended_by(&next.did, &mut stretches);
                continue;
            }
            stretch.part = now.part_until(&next.did);
            if stretch.part == Part::Model && is_long(stretch) {
                stretches.in_turns.push(Stretch {
                    until: from,
                    ..stretch
                });
                stretch.part = now.part_when_the_model_was_silent_for_long();
            }
            stretches.in_turns.push(stretch);
        }
        let after_the_last_turn = as_part(waiting.stretches, Part::Person);
        stretches.between_turns.extend(after_the_last_turn);
        stretches
    }
}

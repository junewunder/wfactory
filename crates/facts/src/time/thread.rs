use std::collections::HashMap;

use jiff::Timestamp;

use super::{LONG_GAP, Part};
use crate::event::What;
use crate::line::{Sender, was_kept_by_the_app};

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
        refused_by_a_person: bool,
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
                ..
            } => Did::Answered {
                call,
                refused_by_a_person: refused_by_a_person.is_some(),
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
            | What::Compaction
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

#[derive(Default)]
struct Now {
    open: Vec<Open>,
    turn_is_over: bool,
}

pub(super) struct Stretches {
    stretches: Vec<Stretch>,
    after_the_last_turn: Vec<Stretch>,
    tail: Option<Stretch>,
}

impl Stretches {
    pub(super) fn of_the_session(self) -> Vec<Stretch> {
        let mut all = self.stretches;
        all.extend(as_part(self.after_the_last_turn, Part::Person));
        all.extend(self.tail);
        all
    }

    pub(super) fn of_a_subagent(self) -> Vec<Stretch> {
        self.stretches
    }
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
    fn ended_by(&mut self, next: &Did) -> Vec<Stretch> {
        let waited_for = match next {
            Did::NothingOfItsOwn => return Vec::new(),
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
                let woken = std::mem::take(&mut self.stretches);
                return as_part(woken, Part::ToBeWoken).chain(worked).collect();
            }
        };
        as_part(std::mem::take(&mut self.stretches), waited_for).collect()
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

    pub(super) fn stretches(self, end: i64) -> Stretches {
        let moments = self.in_order();
        let refused_by_a_person: HashMap<&str, bool> = moments
            .iter()
            .filter_map(|moment| match &moment.did {
                Did::Answered {
                    call,
                    refused_by_a_person,
                } => Some((call.as_deref()?, *refused_by_a_person)),
                _ => None,
            })
            .collect();
        let mut now = Now::default();
        let mut waiting = Waiting {
            stretches: Vec::new(),
        };
        let mut stretches = Vec::new();
        let mut tail = None;
        for (at, moment) in moments.iter().enumerate() {
            now.after(&moment.did, &refused_by_a_person);
            let from = moment.at.as_second();
            let Some(next) = moments.get(at + 1) else {
                tail = Some(Stretch {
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
                stretches.extend(waiting.ended_by(&next.did));
                continue;
            }
            stretch.part = now.part_until(&next.did);
            if stretch.part == Part::Model && is_long(stretch) {
                stretches.push(Stretch {
                    until: from,
                    ..stretch
                });
                stretch.part = now.part_when_the_model_was_silent_for_long();
            }
            stretches.push(stretch);
        }
        Stretches {
            stretches,
            after_the_last_turn: waiting.stretches,
            tail,
        }
    }
}

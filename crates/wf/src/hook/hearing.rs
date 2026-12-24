use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use super::{Answer, Event, Handler};
use crate::hand::Hand;
use crate::output::Output;

#[derive(Clone)]
pub struct Hooked {
    pub name: String,
    pub handler: Handler,
}

#[derive(Clone)]
pub struct Surroundings {
    pub state_dir: PathBuf,
    pub root: Option<PathBuf>,
    pub gh: lane::Gh,
    pub scopes: Option<lane::Scopes>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    Error(String),
    Panicked { at: String },
    OverTime,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Said {
    pub handler: String,
    pub answer: Result<Answer, Failure>,
    pub took: Duration,
}

pub struct Hearing {
    pub said: Vec<Said>,
    pub together: Duration,
}

impl Hearing {
    pub fn left_one_behind(&self) -> bool {
        self.said
            .iter()
            .any(|said| said.answer == Err(Failure::OverTime))
    }

    pub fn answers(&self) -> Vec<Answer> {
        self.said
            .iter()
            .filter_map(|said| said.answer.as_ref().ok().cloned())
            .collect()
    }
}

thread_local! {
    static PANICKED_AT: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub fn note_where_a_handler_panics() {
    let shows_it = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panicked| {
        let at = panicked.location().map(ToString::to_string);
        PANICKED_AT.with_borrow_mut(|noted| *noted = at);
        shows_it(panicked);
    }));
}

pub fn hear(
    hooked: &[&Hooked],
    event: &Arc<Event>,
    surroundings: &Surroundings,
    limit: Duration,
) -> Hearing {
    let began = os::call_began();
    let (sender, receiver) = mpsc::channel();
    let mut said: Vec<Said> = Vec::new();
    for (n, hooked) in hooked.iter().enumerate() {
        let handler = hooked.handler;
        let event = Arc::clone(event);
        let surroundings = surroundings.clone();
        let sender = sender.clone();
        let span = tracing::Span::current();
        let started = std::thread::Builder::new()
            .name(hooked.name.replace('\0', ""))
            .spawn(move || {
                let _entered = span.enter();
                let answer = ask(handler, &event, surroundings);
                let _ = sender.send((n, answer, began.elapsed()));
            });
        let answer = match started {
            Ok(_) => Err(Failure::OverTime),
            Err(error) => Err(Failure::Error(format!("cannot start its thread: {error}"))),
        };
        said.push(Said {
            handler: hooked.name.clone(),
            answer,
            took: limit,
        });
    }
    drop(sender);
    while let Ok((n, answer, took)) = receiver.recv_timeout(limit.saturating_sub(began.elapsed())) {
        if let Some(said) = said.get_mut(n) {
            said.answer = answer;
            said.took = took;
        }
    }
    Hearing {
        said,
        together: began.elapsed(),
    }
}

fn ask(handler: Handler, event: &Event, surroundings: Surroundings) -> Result<Answer, Failure> {
    let Surroundings {
        state_dir,
        root,
        gh,
        scopes,
    } = surroundings;
    let hand = Hand {
        store: (),
        state_dir: &state_dir,
        clock: &crate::now,
        root,
        gh,
        scopes,
        out: Output::ASIDE,
    };
    match catch_unwind(AssertUnwindSafe(|| handler.call(event, hand))) {
        Ok(Ok(answer)) => Ok(answer),
        Ok(Err(error)) => Err(Failure::Error(format!("{error:#}"))),
        Err(_) => Err(Failure::Panicked {
            at: PANICKED_AT
                .take()
                .unwrap_or_else(|| String::from("an unknown place")),
        }),
    }
}

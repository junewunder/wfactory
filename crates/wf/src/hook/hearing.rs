use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::{Answer, Concerns, Event, Handler, StateDir};
use crate::hand::{DefaultBranch, Hand};
use crate::mcp::ToolsOffered;
use crate::opened::WAITS_FOR_THE_STORE;
use crate::output::Output;

#[derive(Clone)]
pub struct Hooked {
    pub name: String,
    pub concerns: Option<Concerns>,
    pub handler: Handler,
}

impl Hooked {
    pub fn is_concerned_by(&self, event: &Event, state_dir: &StateDir) -> bool {
        self.concerns.is_none_or(|concerns| {
            catch_unwind(AssertUnwindSafe(|| concerns(event, state_dir))).unwrap_or(true)
        })
    }
}

#[derive(Clone)]
pub struct Surroundings {
    pub state_dir: PathBuf,
    pub root: Option<PathBuf>,
    pub gh: lane::Gh,
    pub scopes: Option<lane::Scopes>,
    pub owner_checks: Vec<lane::OwnerCheck>,
    pub issue_queues: Vec<lane::IssueQueue>,
    pub owner_jobs: Vec<lane::Run>,
    pub default_branch: DefaultBranch,
    pub memory_reserve: u64,
    pub offers: ToolsOffered,
    pub guards: Vec<crate::guard::Guard>,
    pub answer_by: Option<Instant>,
}

impl Surroundings {
    pub fn hand(&self) -> Hand<'_, ()> {
        Hand {
            store: (),
            state_dir: &self.state_dir,
            clock: &crate::now,
            root: self.root.clone(),
            gh: self.gh.clone(),
            scopes: self.scopes.clone(),
            owner_checks: self.owner_checks.clone(),
            issue_queues: self.issue_queues.clone(),
            owner_jobs: self.owner_jobs.clone(),
            default_branch: self.default_branch.clone(),
            memory_reserve: self.memory_reserve,
            offers: self.offers.clone(),
            guards: self.guards.clone(),
            answer_by: self.answer_by,
            out: Output::ASIDE,
        }
    }
}

pub type Ask<T> = Box<dyn FnOnce() -> anyhow::Result<T> + Send>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    Error(String),
    Panicked { at: String },
    OverTime,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Said<T = Answer> {
    pub handler: String,
    pub answer: Result<T, Failure>,
    pub took: Duration,
}

pub struct Hearing {
    pub said: Vec<Said>,
    pub together: Duration,
}

impl Hearing {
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
    wfs_own: impl IntoIterator<Item = (String, Ask<Answer>)>,
    event: &Arc<Event>,
    surroundings: &Surroundings,
    limit: Duration,
) -> Hearing {
    let answer_by = os::call_began().checked_add(limit);
    let handlers = hooked.iter().map(|hooked| {
        let handler = hooked.handler;
        let event = Arc::clone(event);
        let surroundings = Surroundings {
            answer_by,
            ..surroundings.clone()
        };
        let ask: Ask<Answer> = Box::new(move || handler.call(&event, surroundings.hand()));
        (hooked.name.clone(), ask)
    });
    let asked = handlers.chain(wfs_own).map(|(name, ask)| {
        let ask: Ask<Answer> = Box::new(move || os::busy_for_at_most(WAITS_FOR_THE_STORE, ask));
        (name, ask)
    });
    let asking = Asking::all_at_once(asked, limit);
    let began = asking.began;
    Hearing {
        said: asking.said(),
        together: began.elapsed(),
    }
}

pub struct Asking<T> {
    said: Vec<Said<T>>,
    answers: mpsc::Receiver<(usize, Result<T, Failure>, Duration)>,
    began: Instant,
    limit: Duration,
}

impl<T: Send + 'static> Asking<T> {
    pub fn all_at_once(
        asked: impl IntoIterator<Item = (String, Ask<T>)>,
        limit: Duration,
    ) -> Asking<T> {
        let began = os::call_began();
        let (sender, answers) = mpsc::channel();
        let mut said = Vec::new();
        for (n, (handler, ask)) in asked.into_iter().enumerate() {
            let sender = sender.clone();
            let span = tracing::Span::current();
            let started = std::thread::Builder::new()
                .name(handler.replace('\0', ""))
                .spawn(move || {
                    let _entered = span.enter();
                    let _ = sender.send((n, answer(ask), began.elapsed()));
                });
            let answer = match started {
                Ok(_) => Err(Failure::OverTime),
                Err(error) => Err(Failure::Error(format!("cannot start its thread: {error}"))),
            };
            said.push(Said {
                handler,
                answer,
                took: limit,
            });
        }
        Asking {
            said,
            answers,
            began,
            limit,
        }
    }

    pub fn said(self) -> Vec<Said<T>> {
        let Asking {
            mut said,
            answers,
            began,
            limit,
        } = self;
        while let Ok((n, answer, took)) =
            answers.recv_timeout(limit.saturating_sub(began.elapsed()))
        {
            if let Some(said) = said.get_mut(n) {
                said.answer = answer;
                said.took = took;
            }
        }
        said
    }
}

fn answer<T>(ask: Ask<T>) -> Result<T, Failure> {
    match catch_unwind(AssertUnwindSafe(ask)) {
        Ok(Ok(answer)) => Ok(answer),
        Ok(Err(error)) => Err(Failure::Error(format!("{error:#}"))),
        Err(_) => Err(Failure::Panicked {
            at: PANICKED_AT
                .take()
                .unwrap_or_else(|| String::from("an unknown place")),
        }),
    }
}

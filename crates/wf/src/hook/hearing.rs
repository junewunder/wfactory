use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::{Answer, Concerns, Event, Handler, StateDir, state_not_opened};
use crate::hand::{DefaultBranch, Hand};
use crate::mcp::ToolsOffered;
use crate::output::Output;
use crate::panics::caught;

#[derive(Clone)]
pub struct Hooked {
    pub name: String,
    pub concerns: Option<Concerns>,
    pub handler: Handler,
}

impl Hooked {
    pub fn is_concerned_by(&self, event: &Event, state_dir: &StateDir) -> bool {
        self.concerns
            .is_none_or(|concerns| caught(|| concerns(event, state_dir)).unwrap_or(true))
    }
}

#[derive(Clone)]
pub struct Surroundings {
    pub state_dir: PathBuf,
    pub root: Option<PathBuf>,
    pub gh: lane::Gh,
    pub scopes: Option<lane::Scopes>,
    pub owner_checks: Vec<lane::OperatorCheck>,
    pub checks_by_eye: Vec<lane::CheckByEye>,
    pub deciding_files: Option<lane::DecidingFiles>,
    pub issue_queues: Vec<lane::IssueQueue>,
    pub owner_jobs: Vec<lane::Run>,
    pub default_worker: Option<crate::on_a_copy::DefaultWorker>,
    pub(crate) stack_gates: Vec<crate::checks::GateOfStacks>,
    pub default_branch: DefaultBranch,
    pub(crate) starts: crate::hand::StartsBy,
    pub memory_reserve: u64,
    pub slot_limits: std::collections::BTreeMap<String, u32>,
    pub offers: ToolsOffered,
    pub guards: Vec<crate::guard::Guard>,
    pub answer_by: Option<Instant>,
}

impl Surroundings {
    pub fn of(hand: &Hand<'_, ()>) -> Surroundings {
        Surroundings {
            state_dir: hand.state_dir.to_path_buf(),
            root: hand.root.clone(),
            gh: hand.gh.clone(),
            scopes: hand.scopes.clone(),
            owner_checks: hand.owner_checks.clone(),
            checks_by_eye: hand.checks_by_eye.clone(),
            deciding_files: hand.deciding_files.clone(),
            issue_queues: hand.issue_queues.clone(),
            owner_jobs: hand.owner_jobs.clone(),
            default_worker: hand.default_worker.clone(),
            stack_gates: hand.stack_gates.clone(),
            default_branch: hand.default_branch.clone(),
            starts: hand.starts,
            memory_reserve: hand.memory_reserve,
            slot_limits: hand.slot_limits.clone(),
            offers: hand.offers.clone(),
            guards: hand.guards.clone(),
            answer_by: hand.answer_by,
        }
    }

    pub fn hand(&self) -> Hand<'_, ()> {
        Hand {
            store: (),
            state_dir: &self.state_dir,
            clock: &crate::now,
            root: self.root.clone(),
            gh: self.gh.clone(),
            scopes: self.scopes.clone(),
            owner_checks: self.owner_checks.clone(),
            checks_by_eye: self.checks_by_eye.clone(),
            deciding_files: self.deciding_files.clone(),
            issue_queues: self.issue_queues.clone(),
            owner_jobs: self.owner_jobs.clone(),
            default_worker: self.default_worker.clone(),
            stack_gates: self.stack_gates.clone(),
            default_branch: self.default_branch.clone(),
            starts: self.starts,
            memory_reserve: self.memory_reserve,
            slot_limits: self.slot_limits.clone(),
            runs_checks_with: None,
            offers: self.offers.clone(),
            guards: self.guards.clone(),
            answer_by: self.answer_by,
            out: Output::ASIDE,
        }
    }
}

pub type Ask<T> = Box<dyn FnOnce() -> anyhow::Result<T> + Send>;

const KEPT_TO_ANSWER_IN: Duration = Duration::from_millis(100);
const PART_OF_A_SHORT_LIMIT_KEPT_TO_ANSWER_IN: u32 = 5;
const LONGEST_WAIT_FOR_THE_STORE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy)]
pub struct WaitForTheStore {
    until: Instant,
}

impl WaitForTheStore {
    pub fn within(limit: Duration) -> WaitForTheStore {
        let kept = KEPT_TO_ANSWER_IN.min(limit / PART_OF_A_SHORT_LIMIT_KEPT_TO_ANSWER_IN);
        WaitForTheStore {
            until: os::call_began() + (limit - kept),
        }
    }

    pub fn bounds<T>(self, run: impl FnOnce() -> T) -> T {
        os::busy_until(self.until, || {
            os::busy_for_at_most(LONGEST_WAIT_FOR_THE_STORE, run)
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    Error(String),
    StateNotOpened(String),
    Panicked { at: String },
    OverTime,
}

impl Failure {
    pub fn why(&self, limit: Duration) -> String {
        match self {
            Failure::Error(error) | Failure::StateNotOpened(error) => error.clone(),
            Failure::Panicked { at } => format!("it panicked at {at}"),
            Failure::OverTime => format!("it gave no answer within {limit:?}"),
        }
    }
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
    let waits = WaitForTheStore::within(limit);
    let asked = handlers.chain(wfs_own).map(|(name, ask)| {
        let ask: Ask<Answer> = Box::new(move || waits.bounds(ask));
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
    match caught(ask) {
        Ok(Ok(answer)) => Ok(answer),
        Ok(Err(error)) if state_not_opened::is_why(&error) => {
            Err(Failure::StateNotOpened(format!("{error:#}")))
        }
        Ok(Err(error)) => Err(Failure::Error(format!("{error:#}"))),
        Err(panicked) => Err(Failure::Panicked { at: panicked.at }),
    }
}

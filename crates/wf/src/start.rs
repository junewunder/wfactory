mod checkout;
pub(crate) mod git;
mod left;
#[cfg(test)]
mod tests;
mod work;

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use jiff::Timestamp;

pub use checkout::{BRANCH, DISTANCE, UNCOMMITTED};
pub use left::LEFT;
pub use work::WORK;

use crate::hook::hearing::WaitForTheStore;
use crate::last_look::AskedBy;
use crate::unit_stands::AskingSession;
use git::{GitTime, OutOfTime};

pub const DEFAULT_START_TEXT_BYTES: usize = 600;
pub const START_TEXT: &str = "start text";
pub(crate) const LINES_WAIT: Duration = Duration::from_millis(800);
const LEFT_TO_ANSWER_AFTER_GIT: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy)]
pub struct StartLine {
    pub name: &'static str,
    pub rank: u8,
    pub says: fn(&Start) -> anyhow::Result<Says>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Says {
    Nothing,
    InTheFirstLine(String),
    OnItsOwnLine(String),
}

#[derive(Debug, Clone)]
pub struct Start {
    folder: PathBuf,
    remote: String,
    branch: String,
    now: Timestamp,
    git_time: GitTime,
    asked_by: Option<AskedBy>,
    database: Option<PathBuf>,
    asking: AskingSession,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display, strum::IntoStaticStr)]
#[strum(serialize_all = "lowercase")]
pub(crate) enum Why {
    Slow,
    Failed,
    #[strum(serialize = "no room")]
    NoRoom,
}

#[derive(Debug)]
pub(crate) struct LeftOut {
    pub(crate) name: &'static str,
    pub(crate) why: Why,
    pub(crate) error: Option<String>,
}

#[derive(Debug)]
pub(crate) struct StartText {
    pub(crate) text: String,
    pub(crate) left_out: Vec<LeftOut>,
}

struct Told {
    name: &'static str,
    says: Says,
}

impl Start {
    pub(crate) fn new(
        folder: PathBuf,
        (remote, branch): (&str, &str),
        now: Timestamp,
        wait: Duration,
    ) -> Start {
        Start {
            folder,
            remote: remote.to_owned(),
            branch: branch.to_owned(),
            now,
            git_time: GitTime::of(wait.saturating_sub(LEFT_TO_ANSWER_AFTER_GIT)),
            asked_by: None,
            database: None,
            asking: AskingSession::default(),
        }
    }

    pub(crate) fn knowing_the_units_in(
        self,
        database: Option<PathBuf>,
        asking: AskingSession,
    ) -> Start {
        Start {
            database,
            asking,
            ..self
        }
    }

    pub(crate) fn asked_by(self, asked_by: Option<AskedBy>) -> Start {
        Start { asked_by, ..self }
    }

    pub fn folder(&self) -> &std::path::Path {
        &self.folder
    }

    pub fn now(&self) -> Timestamp {
        self.now
    }
}

pub(crate) struct Asked {
    lines: Vec<StartLine>,
    answers: mpsc::Receiver<(usize, anyhow::Result<Says>)>,
    began: Instant,
    wait: Duration,
}

pub(crate) fn ask(lines: &[StartLine], start: &Start, wait: Duration) -> Asked {
    let began = os::call_began();
    let mut lines = lines.to_vec();
    lines.sort_by_key(|line| std::cmp::Reverse(line.rank));
    let (sender, answers) = mpsc::channel();
    let waits = WaitForTheStore::within(wait);
    for (at, line) in lines.iter().enumerate() {
        let (says, start, sender) = (line.says, start.clone(), sender.clone());
        std::thread::spawn(move || {
            let _ = sender.send((at, waits.bounds(|| says(&start))));
        });
    }
    Asked {
        lines,
        answers,
        began,
        wait,
    }
}

impl Asked {
    pub(crate) fn text(self, most_bytes: usize) -> StartText {
        let (told, left_out) = self.answered();
        fit(told, left_out, most_bytes)
    }

    fn answered(self) -> (Vec<Told>, Vec<LeftOut>) {
        let Asked {
            lines,
            answers: receiver,
            began,
            wait,
        } = self;
        let mut answers: Vec<Option<anyhow::Result<Says>>> = lines.iter().map(|_| None).collect();
        let unanswered = loop {
            match receiver.recv_timeout(wait.saturating_sub(began.elapsed())) {
                Ok((at, answer)) => answers[at] = Some(answer),
                Err(mpsc::RecvTimeoutError::Timeout) => break Why::Slow,
                Err(mpsc::RecvTimeoutError::Disconnected) => break Why::Failed,
            }
        };
        let mut told = Vec::new();
        let mut left_out = Vec::new();
        for (StartLine { name, .. }, answer) in lines.into_iter().zip(answers) {
            let (why, error) = match answer {
                Some(Ok(Says::Nothing)) => continue,
                Some(Ok(says)) => {
                    told.push(Told { name, says });
                    continue;
                }
                Some(Err(error)) if error.is::<OutOfTime>() => (Why::Slow, Some(error)),
                Some(Err(error)) => (Why::Failed, Some(error)),
                None => (unanswered, None),
            };
            left_out.push(LeftOut {
                name,
                why,
                error: error.map(|error| format!("{error:#}")),
            });
        }
        (told, left_out)
    }
}

fn fit(mut told: Vec<Told>, mut left_out: Vec<LeftOut>, most_bytes: usize) -> StartText {
    loop {
        let text = laid_out(&told, &left_out);
        if text.len() <= most_bytes {
            return StartText { text, left_out };
        }
        let Some(lowest) = told.pop() else {
            let text = cut(&text, most_bytes).to_owned();
            return StartText { text, left_out };
        };
        left_out.push(LeftOut {
            name: lowest.name,
            why: Why::NoRoom,
            error: None,
        });
    }
}

fn laid_out(told: &[Told], left_out: &[LeftOut]) -> String {
    let mut first = Vec::new();
    let mut own = Vec::new();
    for Told { says, .. } in told {
        match says {
            Says::Nothing => {}
            Says::InTheFirstLine(said) => first.push(on_one_line(said)),
            Says::OnItsOwnLine(said) => own.push(on_one_line(said)),
        }
    }
    let mut lines = Vec::new();
    if !first.is_empty() {
        lines.push(first.join(" "));
    }
    lines.append(&mut own);
    if !left_out.is_empty() {
        let named: Vec<String> = left_out
            .iter()
            .map(|LeftOut { name, why, .. }| format!("{name} ({why})"))
            .collect();
        lines.push(format!("Left out: {}.", named.join(", ")));
    }
    lines.join("\n")
}

pub(crate) fn on_one_line(said: &str) -> String {
    said.trim().replace(char::is_control, " ")
}

fn cut(text: &str, most_bytes: usize) -> &str {
    let end = (0..=most_bytes.min(text.len()))
        .rev()
        .find(|end| text.is_char_boundary(*end))
        .unwrap_or(0);
    &text[..end]
}

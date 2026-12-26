use std::collections::{BTreeSet, VecDeque};
use std::io::BufRead;
use std::path::PathBuf;

use jiff::Timestamp;
use secrets::Secrets;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use facts::line::{Head, Line};

use crate::held::HeldUnit;

pub const MAX_CALLS: usize = 10;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FollowUp {
    pub id: String,
    pub session: String,
    pub at: Timestamp,
    pub unit: Option<HeldUnit>,
    pub text: String,
    pub turn_before_interrupted: bool,
    pub calls_before: Vec<Call>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub at: Timestamp,
    pub tool: String,
    pub input: Value,
}

#[derive(Debug, Default)]
pub struct Transcript {
    pub follow_ups: Vec<FollowUp>,
    pub folders: BTreeSet<PathBuf>,
    pub unreadable_lines: usize,
}

#[derive(Default)]
struct SoFar {
    follow_ups: Vec<FollowUp>,
    folders: BTreeSet<PathBuf>,
    last_calls: VecDeque<Call>,
    interrupted: bool,
}

pub fn read(mut lines: impl BufRead) -> std::io::Result<Transcript> {
    let mut so_far = SoFar::default();
    let mut unreadable_lines = 0;
    let mut line = Vec::new();
    while lines.read_until(b'\n', &mut line)? > 0 {
        if !line.trim_ascii().is_empty() {
            match serde_json::from_slice(&line) {
                Ok(read) => so_far.take(read),
                Err(_) => unreadable_lines += 1,
            }
        }
        line.clear();
    }
    Ok(Transcript {
        follow_ups: so_far.follow_ups,
        folders: so_far.folders,
        unreadable_lines,
    })
}

impl FollowUp {
    pub fn hide(&mut self, secrets: &Secrets) {
        self.text = secrets.hide(&self.text);
        for call in &mut self.calls_before {
            secrets.hide_in(&mut call.input);
        }
    }
}

impl SoFar {
    fn take(&mut self, line: Line) {
        let head = match &line {
            Line::User(user) => Some(&user.head),
            Line::Attachment(attached) => Some(&attached.head),
            Line::Assistant(assistant) => Some(&assistant.head),
            Line::System(_) | Line::CostState(_) | Line::HoldsNoFact | Line::Other => None,
        };
        if let Some(folder) = head.and_then(|head| head.cwd.as_ref())
            && !self.folders.contains(folder)
        {
            self.folders.insert(folder.clone());
        }
        match line {
            Line::User(user) if !user.head.is_sidechain => {
                if user.interrupts() {
                    self.interrupted = true;
                } else if let Some(text) = user.typed() {
                    self.typed(user.head, text);
                }
            }
            Line::Attachment(attached) if !attached.head.is_sidechain => {
                if let Some(text) = attached.typed() {
                    self.typed(attached.head, text);
                }
            }
            Line::Assistant(assistant) if !assistant.head.is_sidechain && assistant.is_a_turn() => {
                self.interrupted = false;
                let at = assistant.head.timestamp;
                for (tool, input) in assistant.into_calls() {
                    if self.last_calls.len() == MAX_CALLS {
                        self.last_calls.pop_front();
                    }
                    self.last_calls.push_back(Call { at, tool, input });
                }
            }
            _ => {}
        }
    }

    fn typed(&mut self, head: Head, text: String) {
        let interrupted = std::mem::take(&mut self.interrupted);
        if self.last_calls.is_empty() {
            return;
        }
        self.follow_ups.push(FollowUp {
            id: head.uuid,
            session: head.session_id,
            at: head.timestamp,
            unit: None,
            text,
            turn_before_interrupted: interrupted,
            calls_before: self.last_calls.iter().cloned().collect(),
        });
    }
}

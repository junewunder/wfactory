use std::collections::VecDeque;
use std::io::BufRead;

use jiff::Timestamp;
use serde::Serialize;
use serde_json::Value;

use crate::line::{Head, Line};

pub const MAX_CALLS: usize = 10;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FollowUp {
    pub id: String,
    pub session: String,
    pub at: Timestamp,
    pub text: String,
    pub turn_before_interrupted: bool,
    pub calls_before: Vec<Call>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Call {
    pub at: Timestamp,
    pub tool: String,
    pub input: Value,
}

#[derive(Debug, Default)]
pub struct Transcript {
    pub follow_ups: Vec<FollowUp>,
    pub unreadable_lines: usize,
}

#[derive(Default)]
struct SoFar {
    follow_ups: Vec<FollowUp>,
    last_calls: VecDeque<Call>,
    request_seen: bool,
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
        unreadable_lines,
    })
}

impl SoFar {
    fn take(&mut self, line: Line) {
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
        let is_the_request = !std::mem::replace(&mut self.request_seen, true);
        if is_the_request || self.last_calls.is_empty() {
            return;
        }
        self.follow_ups.push(FollowUp {
            id: head.uuid,
            session: head.session_id,
            at: head.timestamp,
            text,
            turn_before_interrupted: interrupted,
            calls_before: self.last_calls.iter().cloned().collect(),
        });
    }
}

use std::collections::BTreeMap;
use std::io::BufRead;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use lane::{CheckAnswer, CheckInTree};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wf::report::{BASH_TOOL, EDIT_TOOLS, shell};

use crate::check::{NamedChecks, Tally, ToldByExit};
use crate::event::{Event, What, events_of};
use crate::facts::{DerivedAs, Ended, Facts, Source, StartedBy};
use crate::formats::{EndTold, Formats};
use crate::line::Sender;
use crate::read::{Seen, read_lines};

pub const CLAUDE_CODE: &str = "claude-code";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Awaited {
    Check {
        name: String,
        directory: Option<PathBuf>,
    },
    InShell(Vec<ToldByExit>),
    Submit,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct ReadSoFar {
    started_in: Option<PathBuf>,
    started_by: Option<StartedBy>,
    models: Vec<String>,
    first: Option<Timestamp>,
    last: Option<Timestamp>,
    calls: u64,
    failed_calls: u64,
    edits: u64,
    checks: Tally,
    reply: Option<String>,
    awaited: BTreeMap<String, Awaited>,
    ended: Option<Ended>,
    formats: Formats,
}

pub struct Reading<'a> {
    named: &'a NamedChecks,
    so_far: ReadSoFar,
}

pub(crate) fn edits(tool: &str, command: Option<&str>, directory: Option<&Path>) -> bool {
    EDIT_TOOLS.contains(&tool)
        || (tool == BASH_TOOL
            && command.is_some_and(|command| shell::writes_file(command, directory)))
}

fn check_asked_for(tool: &str, input: &Value) -> Option<Awaited> {
    (tool == lane::served_name(lane::RUN_CHECK_TOOL)).then(|| Awaited::Check {
        name: lane::check_asked_for(input),
        directory: input["directory"].as_str().map(PathBuf::from),
    })
}

impl<'a> Reading<'a> {
    pub fn new(named: &'a NamedChecks) -> Reading<'a> {
        Reading::going_on(named, ReadSoFar::default())
    }

    pub(crate) fn going_on(named: &'a NamedChecks, so_far: ReadSoFar) -> Reading<'a> {
        Reading { named, so_far }
    }

    pub(crate) fn so_far(&self) -> &ReadSoFar {
        &self.so_far
    }

    pub(crate) fn see(&mut self, seen: Seen) {
        self.so_far.see(seen, self.named);
    }

    pub fn take(&mut self, event: Event) {
        self.so_far.take(event, self.named);
    }

    pub fn facts(self, session: &str, broken_lines: u64) -> Facts {
        self.so_far.facts(session, broken_lines, self.named)
    }
}

impl ReadSoFar {
    pub(crate) fn started_in(&self) -> Option<&Path> {
        self.started_in.as_deref()
    }

    fn see(&mut self, seen: Seen, named: &NamedChecks) {
        let end = self.formats.see(&seen);
        match seen {
            Seen::Line(line) => events_of(*line)
                .into_iter()
                .for_each(|event| self.take(event, named)),
            Seen::NotUnderstood(what) => {
                if let Some(at) = what.at_in_the_session() {
                    self.saw_at(at);
                }
            }
        }
        if end == EndTold::NotRead {
            self.formats.end_is_not_read();
        }
    }

    fn saw_at(&mut self, at: Timestamp) {
        self.first = Some(self.first.map_or(at, |first| first.min(at)));
        self.last = Some(self.last.map_or(at, |last| last.max(at)));
    }

    fn take(&mut self, event: Event, named: &NamedChecks) {
        if self.started_in.is_none() {
            self.started_in.clone_from(&event.folder);
        }
        if event.by_subagent {
            return;
        }
        if self.started_by.is_none() {
            self.started_by = event.headless.map(|headless| match headless {
                true => StartedBy::Program,
                false => StartedBy::Person,
            });
        }
        self.saw_at(event.at);
        if let Some(ended) = self.ended_by(&event.what) {
            self.ended = Some(ended);
            self.formats.end_is_read();
        }
        match event.what {
            What::Tokens { reply, model, .. } => self.replied(reply, model),
            What::Call {
                id,
                tool,
                input,
                cwd,
            } => self.called(id, &tool, &input, cwd.as_deref(), named),
            What::Result {
                call,
                failed,
                refused,
                exit,
                said,
                ..
            } => {
                self.failed_calls += u64::from(failed);
                let awaited = call.and_then(|call| self.awaited.remove(&call));
                if let Some(awaited) = awaited.filter(|_| !refused) {
                    self.answered(awaited, failed, exit, &said);
                }
            }
            What::Message { .. }
            | What::Answer { .. }
            | What::HookAnswered { .. }
            | What::Compaction { .. }
            | What::Interruption
            | What::ProviderError { .. } => {}
        }
    }

    fn ended_by(&self, what: &What) -> Option<Ended> {
        Some(match what {
            What::Answer {
                ends_the_turn: true,
                ..
            } => Ended::AfterAnAnswer,
            What::Result {
                call: Some(call),
                failed: false,
                ..
            } if matches!(self.awaited.get(call), Some(Awaited::Submit)) => Ended::AfterAnAnswer,
            What::Interruption => Ended::Interrupted,
            What::ProviderError { .. } => Ended::OnAProviderError,
            What::Tokens {
                reply: Some(reply), ..
            } if self.reply.as_ref() == Some(reply) => return None,
            What::Message {
                from: Sender::App, ..
            }
            | What::HookAnswered { .. }
            | What::Compaction { .. }
            | What::Tokens { reply: None, .. } => {
                return self.ended.is_none().then_some(Ended::StillOpen);
            }
            What::Message { .. }
            | What::Answer { .. }
            | What::Call { .. }
            | What::Result { .. }
            | What::Tokens { .. } => Ended::StillOpen,
        })
    }

    fn replied(&mut self, reply: Option<String>, model: Option<String>) {
        if reply.is_none() || self.reply != reply {
            self.leave_unanswered();
        }
        self.reply = reply;
        if let Some(model) = model
            && !self.models.contains(&model)
        {
            self.models.push(model);
        }
    }

    fn leave_unanswered(&mut self) {
        for awaited in std::mem::take(&mut self.awaited).into_values() {
            match awaited {
                Awaited::Check { name, directory } => {
                    let trees = &self.checks.still_running;
                    let tree = trees.tree_asked_about(directory.as_deref());
                    self.checks.asked(CheckInTree { check: name, tree }, None);
                }
                Awaited::InShell(runs) => {
                    for run in runs {
                        self.checks.ended(run.outcome(None));
                    }
                }
                Awaited::Submit => {}
            }
        }
    }

    fn called(
        &mut self,
        id: Option<String>,
        tool: &str,
        input: &Value,
        cwd: Option<&Path>,
        named: &NamedChecks,
    ) {
        self.calls += 1;
        let command = input["command"].as_str().filter(|_| tool == BASH_TOOL);
        self.edits += u64::from(edits(tool, command, cwd));
        let in_shell = command
            .map(|command| named.run_by(command, cwd))
            .filter(|runs| !runs.is_empty());
        let awaited = if let Some(check) = check_asked_for(tool, input) {
            check
        } else if let Some(runs) = in_shell {
            Awaited::InShell(runs.into_iter().map(|run| run.told).collect())
        } else if tool == lane::served_name(lane::SUBMIT_TOOL) {
            Awaited::Submit
        } else {
            return;
        };
        self.awaited.insert(
            id.unwrap_or_else(|| format!("call {}", self.calls)),
            awaited,
        );
    }

    fn answered(&mut self, awaited: Awaited, failed: bool, exit: Option<i32>, said: &str) {
        match awaited {
            Awaited::Check { name, directory } if !failed => {
                let trees = &mut self.checks.still_running;
                let tree = trees.tree_answered_about(directory.as_deref(), said);
                let answers = match name == lane::ALL_NEEDED {
                    true => CheckAnswer::each_in_words(said),
                    false => vec![(name.as_str(), said)],
                };
                for (check, answer) in answers {
                    let of = CheckInTree {
                        check: check.to_owned(),
                        tree: tree.clone(),
                    };
                    self.checks.asked(of, CheckAnswer::in_words(answer));
                }
            }
            Awaited::InShell(runs) => {
                for run in runs {
                    self.checks.ended(run.outcome(exit));
                }
            }
            Awaited::Check { .. } | Awaited::Submit => {}
        }
    }

    fn facts(mut self, session: &str, broken_lines: u64, named: &NamedChecks) -> Facts {
        self.leave_unanswered();
        let mut facts = Facts {
            session: session.to_owned(),
            started_by: self.started_by,
            app: String::from(CLAUDE_CODE),
            models: Some(self.models),
            first_event: self.first,
            last_event: self.last,
            calls: Some(self.calls),
            failed_calls: Some(self.failed_calls),
            edits: Some(self.edits),
            checks: Some(self.checks.checks()),
            guards: None,
            guides: None,
            harness: None,
            ended: self.ended,
            read_from: Source::Transcript,
            broken_lines: Some(broken_lines),
            unknown_items: Some(0),
            derived_as: DerivedAs::now(named),
            formats: Some(self.formats.judged()),
        };
        facts.distrust();
        facts
    }
}

pub fn facts_of(
    session: &str,
    transcript: impl BufRead,
    named: &NamedChecks,
) -> std::io::Result<Facts> {
    let mut reading = Reading::new(named);
    let broken_lines = read_lines(transcript, |seen| reading.see(seen))?;
    Ok(reading.facts(session, broken_lines))
}

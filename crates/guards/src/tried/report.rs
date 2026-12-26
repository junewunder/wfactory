use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use facts::past::{End, Known, Of, PastCall, PastSession, known};
use jiff::Timestamp;
use secrets::Secrets;
use serde_json::{Value, json};
use wf::guard::{Answer, CheckoutsThen, Guard, InThePast};
use wf::hook::Event;
use wf::report::one_line;

const MOST_EXAMPLES: usize = 10;

#[derive(Default)]
struct Matched {
    calls: usize,
    sessions: BTreeSet<String>,
    succeeded: usize,
    failed: usize,
    end_not_recorded: usize,
}

struct Example {
    event: Event,
    end: End,
    at: Option<Timestamp>,
}

pub struct Tried<'g> {
    guard: &'g Guard,
    checkouts: &'g CheckoutsThen,
    stopped: Matched,
    depends: Matched,
    checkout_not_known: Matched,
    calls: usize,
    sessions_opened: usize,
    sessions_of_lanes: usize,
    cut_short: usize,
    broken_lines: u64,
    failed_on: usize,
    first_failure: Option<String>,
    examples: BTreeMap<String, Example>,
}

pub struct Around<'a> {
    pub forgotten_sessions: usize,
    pub secrets: &'a Secrets,
    pub case: Option<&'a Path>,
}

impl Matched {
    fn count(&mut self, session: &str, end: End) {
        self.calls += 1;
        self.sessions.insert(session.to_owned());
        *match end {
            End::Succeeded => &mut self.succeeded,
            End::Failed => &mut self.failed,
            End::NotRecorded => &mut self.end_not_recorded,
        } += 1;
    }

    fn in_words(&self) -> String {
        let counted = format!("{} calls in {} sessions", self.calls, self.sessions.len());
        if self.calls == 0 {
            return counted;
        }
        format!(
            "{counted}: {} had succeeded, {} had failed or were refused, and how {} ended is not recorded",
            self.succeeded, self.failed, self.end_not_recorded
        )
    }

    fn json(&self) -> Value {
        json!({
            "calls": self.calls,
            "sessions": self.sessions.len(),
            "succeeded": self.succeeded,
            "failed": self.failed,
            "end_not_recorded": self.end_not_recorded,
        })
    }
}

impl Example {
    fn call(&self, secrets: &Secrets) -> String {
        match known(&self.event) {
            Some(Known::Command(command)) => secrets.hide(command),
            Some(Known::Edited(files)) => {
                let files: Vec<_> = files.iter().map(|file| file.to_string_lossy()).collect();
                secrets.hide(&files.join(", "))
            }
            None => String::from("a call of another tool"),
        }
    }

    fn words(&self) -> String {
        self.call(&Secrets::default())
    }
}

impl<'g> Tried<'g> {
    pub fn of(guard: &'g Guard, checkouts: &'g CheckoutsThen) -> Tried<'g> {
        Tried {
            guard,
            checkouts,
            stopped: Matched::default(),
            depends: Matched::default(),
            checkout_not_known: Matched::default(),
            calls: 0,
            sessions_opened: 0,
            sessions_of_lanes: 0,
            cut_short: 0,
            broken_lines: 0,
            failed_on: 0,
            first_failure: None,
            examples: BTreeMap::new(),
        }
    }

    pub fn judge(&mut self, session: PastSession) -> anyhow::Result<()> {
        if let Some(error) = session.not_read {
            return Err(error);
        }
        match session.of {
            Of::SomeoneOpened => self.sessions_opened += 1,
            Of::ALane | Of::AReviewer => self.sessions_of_lanes += 1,
        }
        self.cut_short += session.cut_short.len();
        self.broken_lines += session.broken_lines;
        self.calls += session.calls.len();
        for PastCall {
            asked_as, end, at, ..
        } in session.calls
        {
            let Some((answer, event)) = self.strongest_answer(asked_as) else {
                continue;
            };
            let matched = match answer {
                Ok(InThePast::LetsItThrough) => continue,
                Ok(InThePast::Stops) => &mut self.stopped,
                Ok(InThePast::DependsOnTheStateThen) => &mut self.depends,
                Ok(InThePast::DependsOnWhichFoldersWereCheckouts) => {
                    self.checkout_not_known.count(&session.id, end);
                    continue;
                }
                Err(error) => {
                    self.failed_on += 1;
                    self.first_failure.get_or_insert(format!("{error:#}"));
                    continue;
                }
            };
            matched.count(&session.id, end);
            self.examples
                .entry(session.id.clone())
                .or_insert(Example { event, end, at });
        }
        Ok(())
    }

    fn strongest_answer(&self, events: Vec<Event>) -> Option<(anyhow::Result<InThePast>, Event)> {
        events
            .into_iter()
            .map(|event| (self.guard.on_a_past_call(&event, self.checkouts), event))
            .min_by_key(|(answer, _)| match answer {
                Ok(InThePast::Stops) => 0,
                Ok(InThePast::DependsOnTheStateThen) => 1,
                Err(_) => 2,
                Ok(InThePast::DependsOnWhichFoldersWereCheckouts) => 3,
                Ok(InThePast::LetsItThrough) => 4,
            })
    }

    fn examples(&self) -> Vec<(&str, &Example)> {
        let mut newest_first: Vec<(&str, &Example)> = self
            .examples
            .iter()
            .map(|(session, example)| (session.as_str(), example))
            .collect();
        newest_first.sort_by_key(|(_, example)| Reverse(example.at));
        let mut seen = HashSet::new();
        let (mut first, again): (Vec<_>, Vec<_>) = newest_first
            .into_iter()
            .partition(|(_, example)| seen.insert(example.words()));
        first.extend(again);
        first
    }

    pub fn in_order(&self) -> Vec<&Event> {
        self.examples()
            .into_iter()
            .map(|(_, example)| &example.event)
            .collect()
    }

    pub fn human(&self, around: &Around<'_>) -> String {
        let answers = match self.guard.answer {
            Answer::Refuse | Answer::RefuseOnce => "would have stopped",
            Answer::Ask => "would have asked a person about",
            Answer::Warn => "would have warned about",
        };
        let mut lines = vec![
            format!(
                "asked {} about {} past calls in {} sessions someone opened and {} of lanes",
                self.guard.name, self.calls, self.sessions_opened, self.sessions_of_lanes
            ),
            format!("{answers} {}", self.stopped.in_words()),
        ];
        if self.guard.looks_again.is_some() {
            lines.push(format!(
                "depends on the state then: {}",
                self.depends.in_words()
            ));
        }
        if self.checkout_not_known.calls > 0 {
            lines.push(format!(
                "depends on which folders were checkouts then, which is not recorded: {}",
                self.checkout_not_known.in_words()
            ));
        }
        let left_out = [
            (
                self.cut_short,
                "calls are not judged: the log kept only their start",
            ),
            (
                around.forgotten_sessions,
                "sessions are left out: they were forgotten on request",
            ),
        ];
        lines.extend(
            left_out
                .into_iter()
                .filter(|(count, _)| *count > 0)
                .map(|(count, what)| format!("{count} {what}")),
        );
        if self.broken_lines > 0 {
            lines.push(format!(
                "{} lines of transcripts could not be read",
                self.broken_lines
            ));
        }
        if let Some(failure) = &self.first_failure {
            lines.push(format!(
                "the guard failed on {} calls, first with: {failure}",
                self.failed_on
            ));
        }
        if !self.examples.is_empty() {
            lines.push(String::from("examples, each from another session:"));
        }
        lines.extend(
            self.examples()
                .into_iter()
                .take(MOST_EXAMPLES)
                .map(|(session, example)| {
                    let whose = match example.event.step {
                        None => format!("session {session}"),
                        Some(step) => format!("unit {}, attempt {}", step.unit, step.attempt),
                    };
                    let end = match example.end {
                        End::Succeeded => ", succeeded",
                        End::Failed => ", failed",
                        End::NotRecorded => "",
                    };
                    format!(
                        "  {whose}{end}: {}",
                        one_line(&example.call(around.secrets))
                    )
                }),
        );
        if let Some(case) = around.case {
            lines.push(format!("wrote an example to {}", case.display()));
        }
        lines.join("\n")
    }

    pub fn json(&self, around: &Around<'_>) -> Value {
        let examples: Vec<Value> = self
            .examples()
            .into_iter()
            .take(MOST_EXAMPLES)
            .map(|(session, example)| {
                let step = example.event.step;
                json!({
                    "session": session,
                    "unit": step.map(|step| step.unit.0),
                    "attempt": step.map(|step| step.attempt),
                    "at": example.at,
                    "end": example.end,
                    "call": example.call(around.secrets),
                })
            })
            .collect();
        json!({
            "guard": self.guard.name,
            "answer": self.guard.answer.to_string(),
            "calls": self.calls,
            "sessions_opened": self.sessions_opened,
            "sessions_of_lanes": self.sessions_of_lanes,
            "would_have_stopped": self.stopped.json(),
            "depends_on_the_state_then": self.depends.json(),
            "depends_on_which_folders_were_checkouts": self.checkout_not_known.json(),
            "calls_cut_short": self.cut_short,
            "sessions_forgotten_on_request": around.forgotten_sessions,
            "broken_lines": self.broken_lines,
            "guard_failed_on": self.failed_on,
            "first_failure": self.first_failure,
            "examples": examples,
            "case": around.case.map(Path::to_string_lossy),
        })
    }
}

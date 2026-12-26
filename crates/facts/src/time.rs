mod commands;
mod part;
mod thread;

use std::collections::BTreeMap;

use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use wf::report::BASH_TOOL;

use self::commands::Commands;
pub(crate) use self::commands::ShapeTime;
pub(crate) use self::part::Part;
use self::thread::{Did, Stretch, Thread};
use crate::check::NamedChecks;
use crate::event::{Event, What};
use crate::read::Lacks;

pub(crate) const LONG_GAP: SignedDuration = SignedDuration::from_hours(1);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub(crate) struct PartTime {
    pub(crate) seconds: i64,
    pub(crate) seconds_without_long_gaps: i64,
    pub(crate) unsure: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Divided {
    pub(crate) seconds: i64,
    pub(crate) seconds_without_long_gaps: i64,
    pub(crate) parts: BTreeMap<Part, PartTime>,
    pub(crate) events_without_a_time: u64,
    pub(crate) broken_lines: u64,
    pub(crate) commands: Vec<ShapeTime>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct SessionTime {
    pub(crate) session: String,
    pub(crate) first_event: Option<Timestamp>,
    pub(crate) last_event: Option<Timestamp>,
    #[serde(flatten)]
    pub(crate) time: Divided,
}

pub(crate) struct Timing<'a> {
    named: &'a NamedChecks,
    files: usize,
    threads: BTreeMap<Option<String>, Thread>,
    commands: Commands,
    first: Option<Timestamp>,
    last: Option<Timestamp>,
    lacks: Lacks,
}

impl PartTime {
    fn add(&mut self, other: PartTime) {
        self.seconds += other.seconds;
        self.seconds_without_long_gaps += other.seconds_without_long_gaps;
        self.unsure |= other.unsure;
    }
}

impl<'a> Timing<'a> {
    pub(crate) fn new(named: &'a NamedChecks) -> Timing<'a> {
        Timing {
            named,
            files: 0,
            threads: BTreeMap::new(),
            commands: Commands::default(),
            first: None,
            last: None,
            lacks: Lacks::default(),
        }
    }

    pub(crate) fn has_read_a_file(&mut self, lacks: Lacks) {
        self.files += 1;
        self.lacks.broken_lines += lacks.broken_lines;
        self.lacks.events_without_a_time += lacks.events_without_a_time;
    }

    pub(crate) fn take(&mut self, at: Option<Timestamp>, event: Event) {
        self.first = self.first.into_iter().chain(at).min();
        self.last = self.last.into_iter().chain(at).max();
        let is_its_own = self.files == 0 && !event.by_subagent;
        let thread = (!is_its_own).then(|| {
            event
                .subagent
                .unwrap_or_else(|| format!("file {}", self.files))
        });
        self.commands.take(at, &event.what);
        let did = self.did(event.what);
        self.threads.entry(thread).or_default().did(at, did);
    }

    fn did(&self, what: What) -> Did {
        match what {
            What::Call {
                id,
                tool,
                input,
                cwd,
            } => {
                let is_a_check = || {
                    let command = input["command"].as_str().filter(|_| tool == BASH_TOOL);
                    command.is_some_and(|command| {
                        !self.named.run_by(command, cwd.as_deref()).is_empty()
                    })
                };
                Did::Called {
                    part: Part::of_call(&tool, is_a_check),
                    call: id,
                }
            }
            what => Did::from(what),
        }
    }

    pub(crate) fn divided(self, session: &str) -> SessionTime {
        let end = self.last.map_or(0, Timestamp::as_second);
        let instants: Vec<i64> = self.threads.values().flat_map(Thread::instants).collect();
        let stretches = self.threads.into_iter().flat_map(|(thread, did)| {
            let its_own = did.stretches(end);
            match thread {
                None => its_own.of_the_session(),
                Some(_) => its_own.of_a_subagent(),
            }
        });
        let parts = each_moment_once(&instants, stretches);
        SessionTime {
            session: session.to_owned(),
            first_event: self.first,
            last_event: self.last,
            time: Divided {
                seconds: parts.values().map(|part| part.seconds).sum(),
                seconds_without_long_gaps: parts
                    .values()
                    .map(|part| part.seconds_without_long_gaps)
                    .sum(),
                parts,
                events_without_a_time: self.lacks.events_without_a_time,
                broken_lines: self.lacks.broken_lines,
                commands: self.commands.by_shape(),
            },
        }
    }
}

fn each_moment_once(
    instants: &[i64],
    stretches: impl Iterator<Item = Stretch>,
) -> BTreeMap<Part, PartTime> {
    let mut parts: BTreeMap<Part, PartTime> =
        Part::ALL.map(|part| (part, PartTime::default())).into();
    let mut changes: BTreeMap<i64, Vec<(Part, i64)>> =
        instants.iter().map(|at| (*at, Vec::new())).collect();
    for stretch in stretches {
        parts.entry(stretch.part).or_default().unsure |= stretch.unsure;
        if stretch.from < stretch.until {
            changes
                .entry(stretch.from)
                .or_default()
                .push((stretch.part, 1));
            changes
                .entry(stretch.until)
                .or_default()
                .push((stretch.part, -1));
        }
    }
    let mut under_way: BTreeMap<Part, i64> = BTreeMap::new();
    let mut since = None;
    for (at, changed) in changes {
        if let Some(since) = since {
            let part = under_way
                .iter()
                .find(|(_, count)| **count > 0)
                .map_or(Part::Unaccounted, |(part, _)| *part);
            let seconds = at - since;
            let is_a_long_gap = seconds > LONG_GAP.as_secs();
            parts.entry(part).or_default().add(PartTime {
                seconds,
                seconds_without_long_gaps: if is_a_long_gap { 0 } else { seconds },
                unsure: false,
            });
        }
        for (part, change) in changed {
            *under_way.entry(part).or_default() += change;
        }
        since = Some(at);
    }
    parts
}

pub(crate) fn all_of(sessions: &[SessionTime]) -> Divided {
    let mut all = Divided {
        seconds: 0,
        seconds_without_long_gaps: 0,
        parts: Part::ALL.map(|part| (part, PartTime::default())).into(),
        events_without_a_time: 0,
        broken_lines: 0,
        commands: commands::together(sessions.iter().flat_map(|session| &session.time.commands)),
    };
    for SessionTime { time, .. } in sessions {
        all.seconds += time.seconds;
        all.seconds_without_long_gaps += time.seconds_without_long_gaps;
        all.events_without_a_time += time.events_without_a_time;
        all.broken_lines += time.broken_lines;
        for (part, of_one) in &time.parts {
            all.parts.entry(*part).or_default().add(*of_one);
        }
    }
    all
}

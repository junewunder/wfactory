use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::BufReader;
use std::path::PathBuf;

use facts::{Event, Sender, What};
use jiff::Timestamp;
use lane::{AboutSubagent, SubagentFiles};
use serde_json::Value;
use wf::hook::{App, Call};

use crate::answers::{
    TaskNow, agent_answered_as, agent_named_in, agent_resumed_in, task_now_in, tasks_ended_in,
};
use crate::evidence::{NAMES_A_TASK, START_AN_AGENT, TASK_IS_ASKED, TASK_IS_STOPPED};
use crate::recap::Stands;

const SENDS_A_MESSAGE: &str = "SendMessage";
const HANDS_A_REPORT_BACK: &str = "SubagentHandback";
const HANDS_AN_OBJECT_BACK: &str = "StructuredOutput";
const NO_DESCRIPTION: &str = "a subagent without a description";

#[derive(Debug, Clone)]
struct Of {
    call: Option<String>,
    agent: Option<String>,
}

#[derive(Debug, Clone)]
struct Told {
    of: Of,
    at: Timestamp,
    stands: Stands,
}

#[derive(Debug, Clone)]
struct Started {
    call: Option<String>,
    agent: Option<String>,
    description: Option<String>,
    began: Option<Timestamp>,
    refused: bool,
}

#[derive(Debug)]
enum Awaited {
    Subagent(usize),
    Edits(Vec<PathBuf>),
    Report(String),
    Resumes(Option<String>),
    TaskAsked,
    TaskStops(String),
}

#[derive(Debug, Default)]
pub struct Walk {
    calls: HashSet<String>,
    awaited: HashMap<String, Awaited>,
    started: Vec<Started>,
    told: Vec<Told>,
    edited: Vec<PathBuf>,
    may_change_more: bool,
    first: Option<Timestamp>,
    reply: Option<String>,
    reply_text: Vec<String>,
    report: Option<String>,
    end: Option<(Timestamp, Stands)>,
}

#[derive(Debug)]
enum Kept {
    Read(Box<Walk>),
    Unreadable,
}

#[derive(Debug)]
struct OfOne {
    id: String,
    about: AboutSubagent,
    kept: Kept,
}

#[derive(Debug, Default)]
pub struct Subagents {
    own: Walk,
    files: Vec<OfOne>,
    some_not_listed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reported {
    Whole(String),
    NoLongerKept,
    CouldNotBeRead,
    NoneSeen,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub n: u64,
    pub depth: u64,
    pub agent: Option<String>,
    pub description: String,
    pub began: Option<Timestamp>,
    pub ended: Option<Timestamp>,
    pub stands: Stands,
    pub edited: Vec<PathBuf>,
    pub may_have_changed_more: bool,
    pub report: Option<Reported>,
    pub without_its_file: Option<Reported>,
    pub last_told_running: Option<Timestamp>,
}

struct Placed {
    seen: Seen,
    started_by: Option<String>,
}

impl Of {
    fn call(call: &str) -> Of {
        Of {
            call: Some(call.to_owned()),
            agent: None,
        }
    }

    fn agent(agent: String) -> Of {
        Of {
            call: None,
            agent: Some(agent),
        }
    }

    fn is_one_of(&self, call: Option<&String>, agent: Option<&String>) -> bool {
        let is_the_call = self.call.is_some() && self.call.as_ref() == call;
        let is_the_agent = self.agent.is_some() && self.agent.as_ref() == agent;
        is_the_call || is_the_agent
    }
}

impl Walk {
    pub fn take(&mut self, event: &Event, known: &HashSet<String>) {
        let at = event.at;
        self.first = Some(self.first.map_or(at, |first| first.min(at)));
        match &event.what {
            What::Call {
                id: Some(id),
                tool,
                input,
                cwd,
            } => {
                self.end = None;
                if !known.contains(id) && self.calls.insert(id.clone()) {
                    self.called(at, id, (tool, input), cwd.clone().unwrap_or_default());
                }
            }
            What::Call { .. } => self.end = None,
            What::Result {
                call: Some(call),
                failed,
                refused,
                said,
                ..
            } => {
                self.end = None;
                if let Some(awaited) = self.awaited.remove(call) {
                    self.answered(at, call, awaited, (*failed, *refused), said);
                }
            }
            What::Result { .. } => self.end = None,
            What::Message { from, text } => {
                if *from != Sender::App {
                    self.end = None;
                }
                if *from == Sender::Program {
                    self.told_of_ends(at, text);
                }
            }
            What::Tokens { reply, .. } => {
                if reply.is_none() || *reply != self.reply {
                    self.reply.clone_from(reply);
                    self.reply_text.clear();
                }
            }
            What::Answer {
                ends_the_turn,
                text,
            } => {
                self.reply_text.push(text.clone());
                self.end = None;
                if *ends_the_turn {
                    self.report = Some(self.reply_text.join("\n"));
                    self.end = Some((at, Stands::Finished));
                }
            }
            What::Interruption => self.end = Some((at, Stands::Stopped)),
            What::ProviderError {
                ends_the_turn: true,
            } => self.end = Some((at, Stands::Failed)),
            What::ProviderError { .. } | What::HookAnswered { .. } | What::Compaction { .. } => {}
        }
    }

    fn called(&mut self, at: Timestamp, id: &str, (tool, input): (&str, &Value), folder: PathBuf) {
        let app = App::ClaudeCode;
        let call = Call {
            id: None,
            tool: tool.to_owned(),
            input: input.clone(),
        };
        let named = |key: &str| input[key].as_str().map(str::to_owned);
        let edited = app.edited_files(&call);
        let awaited = if !edited.is_empty() {
            Awaited::Edits(edited.into_iter().map(|file| folder.join(file)).collect())
        } else if START_AN_AGENT.contains(&tool) {
            self.started.push(Started {
                call: Some(id.to_owned()),
                agent: None,
                description: named("description"),
                began: Some(at),
                refused: false,
            });
            Awaited::Subagent(self.started.len() - 1)
        } else if tool == HANDS_A_REPORT_BACK {
            Awaited::Report(named("message").unwrap_or_default())
        } else if tool == HANDS_AN_OBJECT_BACK {
            Awaited::Report(input.to_string())
        } else if tool == SENDS_A_MESSAGE {
            Awaited::Resumes(named("to"))
        } else if tool == TASK_IS_ASKED {
            Awaited::TaskAsked
        } else if TASK_IS_STOPPED.contains(&tool) {
            let task = NAMES_A_TASK.iter().find_map(|key| named(key));
            Awaited::TaskStops(task.unwrap_or_default())
        } else {
            let is_served = tool.starts_with(&lane::all_served_tools());
            self.may_change_more |= !is_served && together::may_change_files(app, &call);
            return;
        };
        self.awaited.insert(id.to_owned(), awaited);
    }

    fn answered(
        &mut self,
        at: Timestamp,
        call: &str,
        awaited: Awaited,
        (failed, refused): (bool, bool),
        said: &str,
    ) {
        let mut tell = |of: Of, stands: Stands| self.told.push(Told { of, at, stands });
        match awaited {
            Awaited::Subagent(nth) => {
                let was_interrupted = facts::line::INTERRUPTED
                    .iter()
                    .any(|interrupted| said.contains(interrupted));
                let stands = if refused || (failed && was_interrupted) {
                    Stands::Stopped
                } else if failed {
                    Stands::Failed
                } else {
                    agent_answered_as(said)
                };
                tell(Of::call(call), stands);
                if let Some(started) = self.started.get_mut(nth) {
                    started.agent = agent_named_in(said);
                    started.refused = refused;
                }
            }
            _ if failed => {}
            Awaited::Edits(files) => self.edited.extend(files),
            Awaited::Report(report) => {
                self.report = Some(report);
                self.end = Some((at, Stands::Finished));
            }
            Awaited::Resumes(to) => {
                if let Some((agent, stands)) = agent_resumed_in(said)
                    && let Some(agent) = agent.or(to)
                {
                    tell(Of::agent(agent), stands);
                }
            }
            Awaited::TaskAsked => {
                if let Some(TaskNow::Ended(ended)) = task_now_in(said)
                    && let Some(stands) = ended.stands
                {
                    tell(Of::agent(ended.task), stands);
                }
            }
            Awaited::TaskStops(task) => tell(Of::agent(task), Stands::Stopped),
        }
    }

    fn told_of_ends(&mut self, at: Timestamp, message: &str) {
        for ended in tasks_ended_in(message) {
            let Some(stands) = ended.stands else {
                continue;
            };
            let of = Of {
                call: ended.call,
                agent: Some(ended.task),
            };
            self.told.push(Told { of, at, stands });
        }
    }
}

impl Subagents {
    pub fn take(&mut self, event: &Event) {
        self.own.take(event, &HashSet::new());
    }

    pub fn read(&mut self, found: SubagentFiles) {
        self.some_not_listed = !found.not_listed.is_empty();
        let mut files: Vec<_> = found
            .files
            .into_iter()
            .map(|file| (lane::about_subagent(&file.path), file))
            .collect();
        files.sort_by_key(|(about, file)| {
            let depth = about.as_ref().map_or(1, |about| about.depth);
            (depth, file.id.clone())
        });
        let mut known = self.own.calls.clone();
        for (about, file) in files {
            let mut walk = Walk::default();
            let read = File::open(&file.path).and_then(|opened| {
                facts::read(BufReader::new(opened), |event| walk.take(&event, &known))
            });
            let kept = match read {
                Ok(_) => {
                    known.extend(walk.calls.iter().cloned());
                    Kept::Read(Box::new(walk))
                }
                Err(_) => Kept::Unreadable,
            };
            self.files.push(OfOne {
                id: file.id,
                about: about.unwrap_or_default(),
                kept,
            });
        }
    }

    fn walks(&self) -> impl Iterator<Item = (Option<&str>, &Walk)> {
        let of_files = self.files.iter().filter_map(|file| match &file.kept {
            Kept::Read(walk) => Some((Some(file.id.as_str()), walk.as_ref())),
            Kept::Unreadable => None,
        });
        std::iter::once((None, &self.own)).chain(of_files)
    }

    fn file_of(&self, started: &Started) -> Option<&OfOne> {
        let by_call = self
            .files
            .iter()
            .find(|file| started.call.is_some() && file.about.started_by_call == started.call);
        by_call.or_else(|| {
            let agent = started.agent.as_ref()?;
            self.files.iter().find(|file| file.id == *agent)
        })
    }

    fn placed(&self, started: &Started, by: Option<&str>, file: Option<&OfOne>) -> Placed {
        let agent = file.map(|file| file.id.clone()).or(started.agent.clone());
        let mut told: Vec<&Told> = self
            .walks()
            .flat_map(|(_, walk)| &walk.told)
            .filter(|told| told.of.is_one_of(started.call.as_ref(), agent.as_ref()))
            .collect();
        told.sort_by_key(|told| told.at);
        let last_told = told.last().copied();
        let ran_still = told
            .iter()
            .rfind(|told| told.stands == Stands::StillRunning)
            .map(|told| told.at);
        let walk = file.and_then(|file| match &file.kept {
            Kept::Read(walk) => Some(walk.as_ref()),
            Kept::Unreadable => None,
        });
        let in_its_file = walk
            .and_then(|walk| walk.end)
            .filter(|(at, _)| ran_still.is_none_or(|ran_still| *at >= ran_still));
        let (stands, ended) = match (last_told, in_its_file) {
            (Some(told), in_its_file) if told.stands != Stands::StillRunning => {
                let at = in_its_file.map_or(told.at, |(at, _)| at.min(told.at));
                (told.stands, Some(at))
            }
            (_, Some((at, stands))) => (stands, Some(at)),
            (_, None) => (Stands::StillRunning, None),
        };
        let without_its_file = match (file, walk) {
            (_, Some(_)) => None,
            (None, None) if !self.some_not_listed => Some(Reported::NoLongerKept),
            (_, None) => Some(Reported::CouldNotBeRead),
        };
        let in_its_words = walk
            .and_then(|walk| walk.report.clone())
            .filter(|report| !report.trim().is_empty())
            .map_or(Reported::NoneSeen, Reported::Whole);
        let report =
            (stands == Stands::Finished).then(|| without_its_file.clone().unwrap_or(in_its_words));
        let description = started
            .description
            .clone()
            .or_else(|| file?.about.description.clone());
        Placed {
            started_by: by.map(str::to_owned),
            seen: Seen {
                n: 0,
                depth: 0,
                agent,
                description: description.unwrap_or_else(|| NO_DESCRIPTION.to_owned()),
                began: started.began,
                ended,
                stands,
                edited: walk.map(|walk| walk.edited.clone()).unwrap_or_default(),
                may_have_changed_more: walk.is_none_or(|walk| walk.may_change_more),
                report,
                without_its_file,
                last_told_running: ran_still,
            },
        }
    }

    pub fn each(&self) -> Vec<Seen> {
        let mut placed = Vec::new();
        let mut with_a_start = HashSet::new();
        for (by, walk) in self.walks() {
            for started in &walk.started {
                let file = self.file_of(started);
                if started.refused && file.is_none() {
                    continue;
                }
                with_a_start.extend(file.map(|file| file.id.as_str()));
                placed.push(self.placed(started, by, file));
            }
        }
        for file in &self.files {
            if with_a_start.contains(file.id.as_str()) || file.about.description.is_none() {
                continue;
            }
            let started = Started {
                call: file.about.started_by_call.clone(),
                agent: Some(file.id.clone()),
                description: None,
                began: match &file.kept {
                    Kept::Read(walk) => walk.first,
                    Kept::Unreadable => None,
                },
                refused: false,
            };
            let by = file.about.started_by_agent.as_deref();
            placed.push(self.placed(&started, by, Some(file)));
        }
        placed.sort_by_key(|placed| (placed.seen.began.is_none(), placed.seen.began));
        for (n, placed) in (1..).zip(&mut placed) {
            placed.seen.n = n;
        }
        each_under_its_starter(placed)
    }
}

fn each_under_its_starter(placed: Vec<Placed>) -> Vec<Seen> {
    let known: HashSet<String> = placed
        .iter()
        .filter_map(|placed| placed.seen.agent.clone())
        .collect();
    let mut under: BTreeMap<Option<String>, Vec<Seen>> = BTreeMap::new();
    for Placed { seen, started_by } in placed {
        let starter = started_by.filter(|by| known.contains(by) && seen.agent.as_ref() != Some(by));
        under.entry(starter).or_default().push(seen);
    }
    let mut waiting = under.remove(&None).unwrap_or_default();
    waiting.reverse();
    let mut each = Vec::new();
    while let Some(seen) = waiting.pop() {
        let its_own = under.remove(&seen.agent).unwrap_or_default();
        let depth = seen.depth + 1;
        let its_own = its_own.into_iter().map(|own| Seen { depth, ..own });
        waiting.extend(its_own.rev());
        each.push(seen);
    }
    each
}

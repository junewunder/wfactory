use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};

use jiff::Timestamp;
use serde::Serialize;
use wf::report::BASH_TOOL;
use wf::report::shell::{Simple, only_reads, pipelines};

use super::part::WAITS_FOR_A_TASK;
use crate::event::What;
use crate::line::{Sender, between, was_stopped_while_it_ran};

const STOPS_A_TASK: [&str; 3] = ["TaskStop", "KillShell", "KillBash"];
const NAMES_THE_TASK_TO_STOP: [&str; 2] = ["task_id", "shell_id"];
const HAS_ENDED: [&str; 4] = ["completed", "failed", "killed", "stopped"];
const NOTICE_OF_A_TASK: &str = "<task-notification>";
const REDIRECTS: [&str; 4] = [">", "1>", "2>", "&>"];
const SLEEP: &str = "sleep";
const PIPELINES_SHOWN: usize = 4;
const NOTHING_RUN: &str = "(only sets variables or changes folder)";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ShapeTime {
    pub(crate) shape: String,
    pub(crate) seconds: i64,
    pub(crate) sessions: u64,
    pub(crate) calls: u64,
    pub(crate) calls_of_unknown_length: u64,
}

struct Ran {
    shape: String,
    from: Option<Timestamp>,
    ends: Ends,
}

enum Ends {
    NotSeen,
    At(Option<Timestamp>),
    WithTheTask(String),
}

#[derive(Default)]
pub(super) struct Commands {
    ran: HashMap<String, Ran>,
    asked_about_a_task: HashSet<String>,
    tasks_ended: HashMap<String, Option<Timestamp>>,
}

impl Commands {
    pub(super) fn take(&mut self, at: Option<Timestamp>, what: &What) {
        match what {
            What::Call {
                id, tool, input, ..
            } => {
                if STOPS_A_TASK.contains(&tool.as_str()) {
                    let task = NAMES_THE_TASK_TO_STOP
                        .iter()
                        .find_map(|name| input[name].as_str());
                    self.ended(task, at);
                }
                let Some(id) = id else { return };
                if tool == WAITS_FOR_A_TASK {
                    self.asked_about_a_task.insert(id.clone());
                }
                if let Some(command) = input["command"].as_str().filter(|_| tool == BASH_TOOL) {
                    self.ran.entry(id.clone()).or_insert_with(|| Ran {
                        shape: shape_of(command),
                        from: at,
                        ends: Ends::NotSeen,
                    });
                }
            }
            What::Result {
                call: Some(call),
                refused,
                refused_by_a_person,
                left_running,
                said,
                ..
            } => {
                if self.asked_about_a_task.remove(call) {
                    let (about, _) = said.split_once("<output>").unwrap_or((said, ""));
                    self.ended(ended_in(about, "<task_id>", "</task_id>"), at);
                }
                let was_refused = *refused || refused_by_a_person.is_some();
                if was_refused && !was_stopped_while_it_ran(said) {
                    self.ran.remove(call);
                } else if let Some(ran) = self.ran.get_mut(call) {
                    ran.ends = match left_running {
                        Some(task) => Ends::WithTheTask(task.clone()),
                        None => Ends::At(at),
                    };
                }
            }
            What::Message {
                from: Sender::Program,
                text,
            } => {
                for notice in text.split(NOTICE_OF_A_TASK).skip(1) {
                    let (about, _) = notice.split_once("<summary>").unwrap_or((notice, ""));
                    self.ended(ended_in(about, "<task-id>", "</task-id>"), at);
                }
            }
            _ => {}
        }
    }

    fn ended(&mut self, task: Option<&str>, at: Option<Timestamp>) {
        if let Some(task) = task {
            self.tasks_ended.entry(task.to_owned()).or_insert(at);
        }
    }

    pub(super) fn by_shape(self) -> Vec<ShapeTime> {
        let mut shapes: BTreeMap<String, ShapeTime> = BTreeMap::new();
        for ran in self.ran.into_values() {
            let until = match ran.ends {
                Ends::NotSeen => None,
                Ends::At(at) => at,
                Ends::WithTheTask(task) => self.tasks_ended.get(&task).copied().flatten(),
            };
            let seconds = ran
                .from
                .zip(until)
                .map(|(from, until)| (until.as_second() - from.as_second()).max(0));
            let of_it = ShapeTime {
                shape: ran.shape,
                seconds: seconds.unwrap_or_default(),
                sessions: 1,
                calls: 1,
                calls_of_unknown_length: u64::from(seconds.is_none()),
            };
            match shapes.get_mut(&of_it.shape) {
                Some(shape) => shape.add_calls(&of_it),
                None => drop(shapes.insert(of_it.shape.clone(), of_it)),
            }
        }
        longest_first(shapes)
    }
}

impl ShapeTime {
    fn add_calls(&mut self, other: &ShapeTime) {
        self.seconds += other.seconds;
        self.calls += other.calls;
        self.calls_of_unknown_length += other.calls_of_unknown_length;
    }
}

pub(super) fn together<'a>(of_sessions: impl Iterator<Item = &'a ShapeTime>) -> Vec<ShapeTime> {
    let mut shapes: BTreeMap<String, ShapeTime> = BTreeMap::new();
    for of_one in of_sessions {
        match shapes.get_mut(&of_one.shape) {
            Some(shape) => {
                shape.add_calls(of_one);
                shape.sessions += of_one.sessions;
            }
            None => drop(shapes.insert(of_one.shape.clone(), of_one.clone())),
        }
    }
    longest_first(shapes)
}

fn longest_first(shapes: BTreeMap<String, ShapeTime>) -> Vec<ShapeTime> {
    let mut shapes: Vec<ShapeTime> = shapes.into_values().collect();
    shapes.sort_by_key(|shape| Reverse((shape.seconds, shape.sessions, shape.calls)));
    shapes
}

fn ended_in<'a>(about: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let status = between(about, "<status>", "</status>")?.trim();
    let task = between(about, open, close)?.trim();
    HAS_ENDED.contains(&status).then_some(task)
}

fn only_prepares(command: &Simple) -> bool {
    command.only_sets_variables() || command.changes_directory_to().is_some()
}

fn only_looks(command: &Simple) -> bool {
    let words = command.program_and_arguments_after_keywords_and_assignments();
    words
        .split_first()
        .is_none_or(|(program, args)| *program != SLEEP && only_reads(program, args))
}

fn without_redirects(shape: &str) -> String {
    let words = shape
        .split(' ')
        .filter(|word| !REDIRECTS.iter().any(|start| word.starts_with(start)));
    words.collect::<Vec<_>>().join(" ")
}

fn shape_of(command: &str) -> String {
    let pipelines: Vec<Vec<Simple>> = pipelines(command)
        .into_iter()
        .map(|pipeline| pipeline.commands)
        .filter(|commands| !commands.iter().all(only_prepares))
        .collect();
    let works = |command: &&Simple| !only_looks(command) && !only_prepares(command);
    let that_work = pipelines
        .iter()
        .map(|commands| commands.iter().filter(works).collect::<Vec<_>>())
        .filter(|commands| !commands.is_empty());
    let mut told: Vec<Vec<&Simple>> = that_work.collect();
    if told.is_empty() {
        told = pipelines.iter().map(|all| all.iter().collect()).collect();
    }
    let mut shapes: Vec<String> = told
        .iter()
        .map(|commands| {
            let shapes = commands
                .iter()
                .map(|command| without_redirects(&command.shape_without_paths()));
            shapes.collect::<Vec<_>>().join(" | ")
        })
        .collect();
    shapes.dedup();
    if shapes.is_empty() {
        return String::from(NOTHING_RUN);
    }
    if shapes.len() > PIPELINES_SHOWN {
        shapes.truncate(PIPELINES_SHOWN);
        shapes.push(String::from("…"));
    }
    shapes.join("; ")
}

#[cfg(test)]
mod tests {
    use super::shape_of;

    #[test]
    fn a_shape_names_what_a_call_ran_without_values_and_without_what_only_looked() {
        for (command, shape) in [
            ("cargo test -p a 2>&1 | tail -5", "cargo test -p <arg>"),
            (
                "cd /w && A=1 cargo build --jobs=4; echo done",
                "cargo build --jobs=<v>",
            ),
            (
                "grep -n 'secret' a.txt | head",
                "grep -n <str> <path> | head",
            ),
            ("sleep 30; cat a.txt", "sleep <n>"),
            ("cd /w", "(only sets variables or changes folder)"),
            ("a; b; c; d; e", "a; b; c; d; …"),
        ] {
            assert_eq!(shape_of(command), shape, "{command}");
        }
    }
}

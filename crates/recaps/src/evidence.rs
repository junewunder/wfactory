use std::collections::HashMap;
use std::io::BufRead;
use std::path::PathBuf;

use facts::{Event, InShell, NamedChecks, Outcome, Sender, What};
use jiff::Timestamp;
use lane::CheckAnswer;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wf::hook::{App, Call};

use crate::answers::{job_said_in, job_started_in, tasks_ended_in};

const ASKS_THE_PERSON: &str = "AskUserQuestion";
const START_AN_AGENT: [&str; 2] = ["Agent", "Task"];
const LEFT_AN_AGENT_RUNNING: &str = "Async agent launched";
const COMMITS: &str = "commit";
const FEWEST_LETTERS_OF_A_COMMIT: usize = 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Passed,
    Failed,
    NotKnown,
    EndNotSeen,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRun {
    pub name: String,
    pub began: Timestamp,
    pub ended: Option<Timestamp>,
    pub verdict: Verdict,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Typed {
    pub at: Timestamp,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edited {
    pub at: Timestamp,
    pub file: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MayChange {
    pub began: Timestamp,
    pub ended: Option<Timestamp>,
    pub names_a_commit: bool,
    pub commits_told: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Evidence {
    pub first: Option<Timestamp>,
    pub last: Option<Timestamp>,
    pub folders: Vec<PathBuf>,
    pub typed: Vec<Typed>,
    pub edited: Vec<Edited>,
    pub may_change: Vec<MayChange>,
    pub checks: Vec<CheckRun>,
    pub left_running: Vec<String>,
    pub question: Option<Timestamp>,
    pub unread_lines: u64,
}

enum Awaited {
    Edit(PathBuf),
    Shell(Ran),
    Check(String),
    JobStarts(String),
    JobAsked,
    Question,
    Other,
}

struct Ran {
    command: String,
    runs: Vec<InShell>,
}

struct Pending {
    began: Timestamp,
    may_change: Option<MayChange>,
    awaited: Awaited,
}

struct Answer<'a> {
    at: Timestamp,
    failed: bool,
    refused: bool,
    exit: Option<i32>,
    left_running: Option<String>,
    said: &'a str,
}

struct Reading<'a> {
    named: &'a NamedChecks,
    found: Evidence,
    pending: HashMap<String, Pending>,
    without_an_id: Vec<Pending>,
    tasks: HashMap<String, Pending>,
    jobs: HashMap<String, CheckRun>,
    asked_checks: HashMap<String, Timestamp>,
}

impl Evidence {
    pub fn read(transcript: impl BufRead, named: &NamedChecks) -> std::io::Result<Evidence> {
        let mut reading = Reading {
            named,
            found: Evidence::default(),
            pending: HashMap::new(),
            without_an_id: Vec::new(),
            tasks: HashMap::new(),
            jobs: HashMap::new(),
            asked_checks: HashMap::new(),
        };
        let unread_lines = facts::read(transcript, |event| reading.take(event))?;
        Ok(reading.end(unread_lines))
    }
}

fn verdict_of(outcome: Outcome) -> Verdict {
    match outcome {
        Outcome::Passed => Verdict::Passed,
        Outcome::Failed => Verdict::Failed,
        Outcome::Unknown => Verdict::NotKnown,
    }
}

fn commits_told_in(said: &str) -> Vec<String> {
    said.split(|letter: char| !letter.is_ascii_alphanumeric())
        .filter(|word| {
            word.len() >= FEWEST_LETTERS_OF_A_COMMIT
                && word.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        .map(str::to_owned)
        .collect()
}

impl Reading<'_> {
    fn take(&mut self, event: Event) {
        let Event {
            at,
            by_subagent,
            folder,
            what,
            ..
        } = event;
        let found = &mut self.found;
        found.first = Some(found.first.map_or(at, |first| first.min(at)));
        found.last = Some(found.last.map_or(at, |last| last.max(at)));
        if let Some(folder) = folder.filter(|folder| !found.folders.contains(folder)) {
            found.folders.push(folder);
        }
        match what {
            What::Message { from, text } if !by_subagent => match from {
                Sender::Person => {
                    found.question = None;
                    found.typed.push(Typed { at, text });
                }
                Sender::Program => self.tasks_ended(at, &text),
                Sender::App => {}
            },
            What::Call {
                id,
                tool,
                input,
                cwd,
            } => {
                let pending = self.called(at, tool, input, cwd, by_subagent);
                match id {
                    Some(id) => {
                        self.pending.insert(id, pending);
                    }
                    None => self.without_an_id.push(pending),
                }
            }
            What::Result {
                call,
                failed,
                refused,
                exit,
                left_running,
                said,
            } => {
                if let Some(pending) = call.and_then(|call| self.pending.remove(&call)) {
                    let answer = Answer {
                        at,
                        failed,
                        refused,
                        exit,
                        left_running,
                        said: &said,
                    };
                    self.answered(pending, answer);
                }
            }
            What::Message { .. }
            | What::Answer { .. }
            | What::Tokens { .. }
            | What::Compaction
            | What::Interruption
            | What::ProviderError => {}
        }
    }

    fn called(
        &mut self,
        at: Timestamp,
        tool: String,
        input: Value,
        cwd: Option<PathBuf>,
        by_subagent: bool,
    ) -> Pending {
        let app = App::ClaudeCode;
        let call = Call {
            id: None,
            tool,
            input,
        };
        let served = |tool: &str| call.tool == lane::served_name(tool);
        let named = |key: &str| call.input[key].as_str().unwrap_or_default();
        let awaited = if let Some(file) = app.edited_file(&call) {
            Awaited::Edit(cwd.unwrap_or_default().join(file))
        } else if let Some(command) = app.shell_command(&call) {
            Awaited::Shell(Ran {
                command: command.to_owned(),
                runs: match by_subagent {
                    true => Vec::new(),
                    false => self.named.run_by(command),
                },
            })
        } else if by_subagent {
            Awaited::Other
        } else if served(lane::RUN_CHECK_TOOL) {
            Awaited::Check(named("check").to_owned())
        } else if served(lane::START_JOB_TOOL) {
            let name = format!("{} {}", named("name"), named("target"));
            Awaited::JobStarts(name.trim().to_owned())
        } else if served(lane::JOB_TOOL) {
            Awaited::JobAsked
        } else if call.tool == ASKS_THE_PERSON {
            self.found.question = Some(at);
            Awaited::Question
        } else {
            Awaited::Other
        };
        let is_served = call.tool.starts_with(&lane::all_served_tools());
        let starts_an_agent = START_AN_AGENT.contains(&call.tool.as_str());
        let changes = starts_an_agent || (!is_served && together::may_change_files(app, &call));
        let names_a_commit = app
            .shell_command(&call)
            .is_some_and(|command| command.contains(COMMITS));
        Pending {
            began: at,
            may_change: changes.then(|| MayChange {
                began: at,
                ended: None,
                names_a_commit,
                commits_told: Vec::new(),
            }),
            awaited,
        }
    }

    fn answered(&mut self, mut pending: Pending, answer: Answer<'_>) {
        let Answer { at, said, .. } = answer;
        if answer.refused {
            return;
        }
        if let Awaited::Shell(_) = &pending.awaited
            && let Some(task) = answer.left_running
        {
            self.tasks.insert(task, pending);
            return;
        }
        if let Some(may_change) = &mut pending.may_change {
            may_change.ended = (!said.starts_with(LEFT_AN_AGENT_RUNNING)).then_some(at);
            may_change.commits_told = commits_told_in(said);
        }
        match pending.awaited {
            Awaited::Edit(file) => {
                if !answer.failed {
                    self.found.edited.push(Edited { at, file });
                }
                return;
            }
            Awaited::Shell(ran) => {
                let verdict = |run: &InShell| verdict_of(run.outcome(answer.exit));
                self.checks_ran(pending.began, Some(at), &ran, verdict);
            }
            Awaited::Check(name) if !answer.failed => {
                self.check_said(name, pending.began, at, said)
            }
            Awaited::JobStarts(name) if !answer.failed => {
                if let Some(job) = job_started_in(said) {
                    self.jobs.entry(job).or_insert(CheckRun {
                        name,
                        began: pending.began,
                        ended: None,
                        verdict: Verdict::EndNotSeen,
                    });
                }
            }
            Awaited::JobAsked if !answer.failed => self.job_said(at, said),
            Awaited::Question => self.found.question = None,
            Awaited::Check(_) | Awaited::JobStarts(_) | Awaited::JobAsked | Awaited::Other => {}
        }
        self.found.may_change.extend(pending.may_change);
    }

    fn checks_ran(
        &mut self,
        began: Timestamp,
        ended: Option<Timestamp>,
        ran: &Ran,
        verdict: impl Fn(&InShell) -> Verdict,
    ) {
        self.found
            .checks
            .extend(ran.runs.iter().map(|run| CheckRun {
                name: wf::shell_join(&run.command),
                began,
                ended,
                verdict: verdict(run),
            }));
    }

    fn check_said(&mut self, name: String, began: Timestamp, at: Timestamp, said: &str) {
        let verdict = match CheckAnswer::in_words(said) {
            Some(CheckAnswer::Passed | CheckAnswer::AlreadyPassed) => Verdict::Passed,
            Some(CheckAnswer::Failed) => Verdict::Failed,
            Some(CheckAnswer::NoVerdict) => Verdict::NotKnown,
            Some(CheckAnswer::NotStarted) => return,
            Some(CheckAnswer::Running) | None => {
                self.asked_checks.entry(name).or_insert(began);
                return;
            }
        };
        let began = self.asked_checks.remove(&name).unwrap_or(began);
        self.found.checks.push(CheckRun {
            name,
            began,
            ended: Some(at),
            verdict,
        });
    }

    fn job_said(&mut self, at: Timestamp, said: &str) {
        let Some(told) = job_said_in(said) else {
            return;
        };
        let run = self.jobs.entry(told.job).or_insert(CheckRun {
            name: told.name,
            began: at,
            ended: None,
            verdict: Verdict::EndNotSeen,
        });
        if run.ended.is_none() && told.verdict != Verdict::EndNotSeen {
            run.ended = Some(at);
            run.verdict = told.verdict;
        }
    }

    fn tasks_ended(&mut self, at: Timestamp, message: &str) {
        for ended in tasks_ended_in(message) {
            let Some(mut pending) = self.tasks.remove(&ended.task) else {
                continue;
            };
            if let Some(may_change) = &mut pending.may_change {
                may_change.ended = Some(at);
            }
            self.found.may_change.extend(pending.may_change);
            if let Awaited::Shell(ran) = pending.awaited {
                let verdict = |run: &InShell| verdict_of(run.outcome(ended.exit));
                self.checks_ran(pending.began, Some(at), &ran, verdict);
            }
        }
    }

    fn end(mut self, unread_lines: u64) -> Evidence {
        let mut in_the_background: Vec<Pending> =
            self.tasks.drain().map(|(_, task)| task).collect();
        in_the_background.sort_by_key(|pending| pending.began);
        for pending in &in_the_background {
            if let Awaited::Shell(ran) = &pending.awaited {
                self.found.left_running.push(ran.command.clone());
            }
        }
        for run in self.jobs.values().filter(|run| run.ended.is_none()) {
            self.found.left_running.push(format!("job {}", run.name));
        }
        let unanswered: Vec<Pending> = self
            .pending
            .drain()
            .map(|(_, pending)| pending)
            .chain(self.without_an_id.drain(..))
            .chain(in_the_background)
            .collect();
        for pending in unanswered {
            match pending.awaited {
                Awaited::Shell(ran) => {
                    self.checks_ran(pending.began, None, &ran, |_| Verdict::EndNotSeen);
                }
                Awaited::Check(name) => {
                    self.asked_checks.entry(name).or_insert(pending.began);
                }
                _ => {}
            }
            self.found.may_change.extend(pending.may_change);
        }
        for (name, began) in self.asked_checks.drain() {
            self.found.left_running.push(format!("check {name}"));
            self.found.checks.push(CheckRun {
                name,
                began,
                ended: None,
                verdict: Verdict::EndNotSeen,
            });
        }
        let jobs = self.jobs.into_values().map(|run| CheckRun {
            name: format!("job {}", run.name),
            ..run
        });
        self.found.checks.extend(jobs);
        self.found
            .checks
            .sort_by(|one, other| (one.began, &one.name).cmp(&(other.began, &other.name)));
        self.found.left_running.sort_unstable();
        self.found.unread_lines = unread_lines;
        self.found
    }
}

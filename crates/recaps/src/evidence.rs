use std::collections::HashMap;
use std::io::BufRead;
use std::path::PathBuf;

use facts::{Event, InShell, NamedChecks, Outcome, Sender, What};
use jiff::{SignedDuration, Timestamp};
use lane::{CheckAnswer, RunTimes};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wf::hook::{App, Call};

use crate::answers::{TaskNow, job_said_in, job_started_in, task_now_in, tasks_ended_in};

const ASKS_THE_PERSON: &str = "AskUserQuestion";
const START_AN_AGENT: [&str; 2] = ["Agent", "Task"];
const STARTED_BY_THIS_CALL: &str = "started the job ";
const LEFT_AN_AGENT_RUNNING: &str = "Async agent launched";
const TASK_IS_ASKED: &str = "TaskOutput";
const TASK_IS_STOPPED: [&str; 3] = ["TaskStop", "KillShell", "KillBash"];
const NAMES_A_TASK: [&str; 2] = ["task_id", "shell_id"];
const ROUNDED_OFF: SignedDuration = SignedDuration::from_secs(1);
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Between {
    pub earliest: Timestamp,
    pub latest: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum RanIn {
    TheSessionsFolder,
    Folder(PathBuf),
    NotKnown { command: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRun {
    pub name: String,
    pub ran_in: RanIn,
    pub call: Option<String>,
    pub asked: Timestamp,
    pub began: Option<Timestamp>,
    pub ended: Option<Between>,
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
    pub call: Option<String>,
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
    Edits(Vec<PathBuf>),
    Shell(Ran),
    Check { name: String, starts_over: bool },
    JobStarts(String),
    JobAsked,
    TaskAsked,
    TaskStops(String),
    Question,
    Other,
}

struct Ran {
    command: String,
    runs: Vec<InShell>,
}

struct Pending {
    call: Option<String>,
    began: Timestamp,
    may_change: Option<MayChange>,
    awaited: Awaited,
}

struct Task {
    pending: Pending,
    ran_still: Timestamp,
}

struct Served {
    name: String,
    job: Option<String>,
    call_without_an_answer: Option<Timestamp>,
    asked: Timestamp,
    began: Option<Between>,
    ran_still: Option<Timestamp>,
    ended: Option<(Between, Verdict)>,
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
    tasks: HashMap<String, Task>,
    jobs: HashMap<String, Served>,
    asked_checks: HashMap<String, Served>,
}

impl Between {
    fn exactly(at: Timestamp) -> Between {
        Between {
            earliest: at,
            latest: at,
        }
    }
}

impl Served {
    fn asked_for(name: String, asked: Timestamp, answered: Option<Timestamp>) -> Served {
        Served {
            name,
            job: None,
            call_without_an_answer: None,
            asked,
            began: answered.map(|latest| Between {
                earliest: asked,
                latest,
            }),
            ran_still: None,
            ended: None,
        }
    }

    fn without_an_answer(name: String, asked: Timestamp) -> Served {
        let mut run = Served::asked_for(name, asked, None);
        run.ran_still = Some(asked);
        run
    }

    fn unless_another_than(self, job: Option<&str>) -> Option<Served> {
        match (self.job.as_deref(), job) {
            (Some(its), Some(told)) if its != told => self
                .call_without_an_answer
                .map(|asked| Served::without_an_answer(self.name, asked)),
            _ => Some(self),
        }
    }

    fn runs_still(&mut self, at: Timestamp, times: RunTimes) {
        self.ran_still = Some(at);
        if let Some(began) = times.began {
            self.began = Some(Between::exactly(began));
        }
    }

    fn end_told(&self, at: Timestamp, times: RunTimes) -> Between {
        let worked_out = self
            .began
            .zip(times.ran_whole_seconds)
            .map(|(began, ran)| Between {
                earliest: began.earliest + ran,
                latest: began.latest + ran + ROUNDED_OFF,
            });
        let earliest = worked_out.map(|end| end.earliest);
        let known_to_run = self.began.map(|began| began.earliest).max(self.ran_still);
        let earliest = earliest.max(known_to_run).unwrap_or(Timestamp::MIN).min(at);
        let latest = worked_out.map_or(at, |end| end.latest.min(at));
        Between {
            earliest,
            latest: latest.max(earliest),
        }
    }

    fn into_run(self, name: String) -> CheckRun {
        CheckRun {
            name,
            ran_in: RanIn::TheSessionsFolder,
            call: None,
            asked: self.asked,
            began: self.began.map(|began| began.earliest),
            ended: self.ended.map(|(ended, _)| ended),
            verdict: self
                .ended
                .map_or(Verdict::EndNotSeen, |(_, verdict)| verdict),
        }
    }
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
                let pending = self.called(at, id.clone(), (tool, input), cwd, by_subagent);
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
        id: Option<String>,
        (tool, input): (String, Value),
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
        let edited = app.edited_files(&call);
        let awaited = if !edited.is_empty() {
            let folder = cwd.unwrap_or_default();
            Awaited::Edits(edited.into_iter().map(|file| folder.join(file)).collect())
        } else if let Some(command) = app.shell_command(&call) {
            Awaited::Shell(Ran {
                command: command.to_owned(),
                runs: match by_subagent {
                    true => Vec::new(),
                    false => self.named.run_by(command, cwd.as_deref()),
                },
            })
        } else if call.tool == TASK_IS_ASKED {
            Awaited::TaskAsked
        } else if TASK_IS_STOPPED.contains(&call.tool.as_str()) {
            let task = NAMES_A_TASK.iter().find_map(|key| call.input[key].as_str());
            Awaited::TaskStops(task.unwrap_or_default().to_owned())
        } else if by_subagent {
            Awaited::Other
        } else if served(lane::RUN_CHECK_TOOL) {
            Awaited::Check {
                name: named("check").to_owned(),
                starts_over: call.input["restart"] == true,
            }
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
            call: id.clone(),
            began: at,
            may_change: changes.then(|| MayChange {
                call: id,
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
            let ran_still = at;
            self.tasks.insert(task, Task { pending, ran_still });
            return;
        }
        if let Some(may_change) = &mut pending.may_change {
            may_change.ended = (!said.starts_with(LEFT_AN_AGENT_RUNNING)).then_some(at);
            may_change.commits_told = commits_told_in(said);
        }
        match pending.awaited {
            Awaited::Edits(files) => {
                if !answer.failed {
                    let edited = files.into_iter().map(|file| Edited { at, file });
                    self.found.edited.extend(edited);
                }
                return;
            }
            Awaited::Shell(ran) => {
                let verdict = |run: &InShell| verdict_of(run.outcome(answer.exit));
                let ended = Some(Between::exactly(at));
                self.checks_ran((pending.call, pending.began), ended, &ran, verdict);
            }
            Awaited::Check { name, .. } if !answer.failed && name == lane::ALL_NEEDED => {
                for check in CheckAnswer::not_counted_in_words(said) {
                    self.asked_checks.remove(check);
                }
                for (check, answer) in CheckAnswer::each_in_words(said) {
                    self.check_said(check.to_owned(), pending.began, at, answer);
                }
            }
            Awaited::Check { name, starts_over } if !answer.failed => {
                if starts_over {
                    self.asked_checks.remove(&name);
                }
                self.check_said(name, pending.began, at, said);
            }
            Awaited::JobStarts(name) if !answer.failed => {
                if let Some(job) = job_started_in(said) {
                    let its_start_was_seen = said.starts_with(STARTED_BY_THIS_CALL);
                    let answered = its_start_was_seen.then_some(at);
                    self.jobs
                        .entry(job)
                        .or_insert_with(|| Served::asked_for(name, pending.began, answered))
                        .ran_still = Some(pending.began);
                }
            }
            Awaited::JobAsked if !answer.failed => self.job_said(at, said),
            Awaited::Question => self.found.question = None,
            Awaited::TaskAsked if !answer.failed => self.task_said(at, said),
            Awaited::TaskStops(task) if !answer.failed => self.task_ended(&task, at, None),
            Awaited::Check { .. }
            | Awaited::JobStarts(_)
            | Awaited::JobAsked
            | Awaited::TaskAsked
            | Awaited::TaskStops(_)
            | Awaited::Other => {}
        }
        self.found.may_change.extend(pending.may_change);
    }

    fn checks_ran(
        &mut self,
        (call, asked): (Option<String>, Timestamp),
        ended: Option<Between>,
        ran: &Ran,
        verdict: impl Fn(&InShell) -> Verdict,
    ) {
        self.found
            .checks
            .extend(ran.runs.iter().map(|run| CheckRun {
                name: wf::shell_join(&run.command),
                ran_in: match &run.folder {
                    Some(folder) => RanIn::Folder(folder.clone()),
                    None => RanIn::NotKnown {
                        command: ran.command.clone(),
                    },
                },
                call: call.clone(),
                asked,
                began: Some(asked),
                ended,
                verdict: verdict(run),
            }));
    }

    fn check_said(&mut self, name: String, asked: Timestamp, at: Timestamp, said: &str) {
        let times = RunTimes::in_words(said);
        let job = CheckAnswer::job_in_words(said);
        let verdict = match CheckAnswer::in_words(said) {
            Some(CheckAnswer::Passed) => Verdict::Passed,
            Some(CheckAnswer::AlreadyPassed) => {
                self.asked_checks.remove(&name);
                Verdict::Passed
            }
            Some(CheckAnswer::Failed) => Verdict::Failed,
            Some(CheckAnswer::NoVerdict) => Verdict::NotKnown,
            Some(CheckAnswer::NotStarted) => return,
            Some(CheckAnswer::Running) => {
                let mut run = self
                    .asked_before(&name, job)
                    .unwrap_or_else(|| Served::asked_for(name.clone(), asked, Some(at)));
                run.runs_still(at, times);
                run.call_without_an_answer = None;
                run.job = job.map(str::to_owned).or(run.job);
                self.asked_checks.insert(name, run);
                return;
            }
            None => {
                self.no_answer_to(name, asked);
                return;
            }
        };
        let (mut run, ended) = match self.asked_before(&name, job) {
            Some(run) => {
                let ended = run.end_told(at, times);
                (run, ended)
            }
            None => {
                let run = Served::asked_for(name.clone(), asked, Some(at));
                (run, Between::exactly(at))
            }
        };
        run.ended = Some((ended, verdict));
        self.found.checks.push(run.into_run(name));
    }

    fn no_answer_to(&mut self, check: String, asked: Timestamp) {
        self.asked_checks
            .entry(check)
            .or_insert_with_key(|name| Served::without_an_answer(name.clone(), asked))
            .call_without_an_answer
            .get_or_insert(asked);
    }

    fn asked_before(&mut self, check: &str, job: Option<&str>) -> Option<Served> {
        self.asked_checks.remove(check)?.unless_another_than(job)
    }

    fn job_said(&mut self, at: Timestamp, said: &str) {
        let Some(told) = job_said_in(said) else {
            return;
        };
        let times = RunTimes::in_words(said);
        let run = self
            .jobs
            .entry(told.job)
            .or_insert_with(|| Served::asked_for(told.name, at, None));
        if run.ended.is_some() {
            return;
        }
        match told.verdict {
            Verdict::EndNotSeen => run.runs_still(at, times),
            verdict => run.ended = Some((run.end_told(at, times), verdict)),
        }
    }

    fn tasks_ended(&mut self, at: Timestamp, message: &str) {
        for ended in tasks_ended_in(message) {
            self.task_ended(&ended.task, at, ended.exit);
        }
    }

    fn task_said(&mut self, at: Timestamp, said: &str) {
        match task_now_in(said) {
            Some(TaskNow::Runs { task }) => {
                if let Some(task) = self.tasks.get_mut(&task) {
                    task.ran_still = at;
                }
            }
            Some(TaskNow::Ended(ended)) => self.task_ended(&ended.task, at, ended.exit),
            None => {}
        }
    }

    fn task_ended(&mut self, task: &str, at: Timestamp, exit: Option<i32>) {
        let Some(Task {
            mut pending,
            ran_still,
        }) = self.tasks.remove(task)
        else {
            return;
        };
        if let Some(may_change) = &mut pending.may_change {
            may_change.ended = Some(at);
        }
        self.found.may_change.extend(pending.may_change);
        if let Awaited::Shell(ran) = pending.awaited {
            let ended = Between {
                earliest: ran_still.min(at),
                latest: at,
            };
            let verdict = |run: &InShell| verdict_of(run.outcome(exit));
            self.checks_ran((pending.call, pending.began), Some(ended), &ran, verdict);
        }
    }

    fn end(mut self, unread_lines: u64) -> Evidence {
        let mut in_the_background: Vec<Pending> =
            self.tasks.drain().map(|(_, task)| task.pending).collect();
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
                    let asked = (pending.call, pending.began);
                    self.checks_ran(asked, None, &ran, |_| Verdict::EndNotSeen);
                }
                Awaited::Check { name, .. } => {
                    self.no_answer_to(name, pending.began);
                }
                _ => {}
            }
            self.found.may_change.extend(pending.may_change);
        }
        for (name, run) in self.asked_checks.drain() {
            self.found.left_running.push(format!("check {name}"));
            self.found.checks.push(run.into_run(name));
        }
        let jobs = self.jobs.into_values().map(|run| {
            let name = format!("job {}", run.name);
            run.into_run(name)
        });
        self.found.checks.extend(jobs);
        self.found
            .checks
            .sort_by(|one, other| (one.asked, &one.name).cmp(&(other.asked, &other.name)));
        self.found.left_running.sort_unstable();
        self.found.unread_lines = unread_lines;
        self.found
    }
}

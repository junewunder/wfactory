use std::collections::{BTreeMap, HashMap};
use std::io::BufRead;
use std::path::{Path, PathBuf};

use facts::{Event, InShell, NamedChecks, Outcome, Sender, What};
use jiff::{SignedDuration, Timestamp};
use lane::{CheckAnswer, CheckInTree, RunTimes, SubagentFiles, UnfinishedChecks};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wf::hook::{App, Call};

use crate::answers::{
    TaskNow, how_a_job_stands_in, job_said_in, job_started_in, left_an_agent_running, task_now_in,
    tasks_ended_in,
};
use crate::exchanges::{ASKS_THE_PERSON, Exchanges};
use crate::subagents::Subagents;

pub const START_AN_AGENT: [&str; 2] = ["Agent", "Task"];
const STARTED_BY_THIS_CALL: &str = "started the job ";
pub const TASK_IS_ASKED: &str = "TaskOutput";
pub const TASK_IS_STOPPED: [&str; 3] = ["TaskStop", "KillShell", "KillBash"];
pub const NAMES_A_TASK: [&str; 2] = ["task_id", "shell_id"];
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
    pub asked: Timestamp,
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

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct LeftRunning {
    pub what: String,
    pub ran_in: RanIn,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Used {
    Read {
        at: Timestamp,
        file: PathBuf,
    },
    ByACommand {
        at: Timestamp,
        command: String,
        folder: PathBuf,
        exit: Option<i32>,
    },
}

#[derive(Debug, Default)]
pub struct Evidence {
    pub first: Option<Timestamp>,
    pub last: Option<Timestamp>,
    pub folders: Vec<PathBuf>,
    pub typed: Vec<Typed>,
    pub edited: Vec<Edited>,
    pub edits_with_no_answer: Vec<Edited>,
    pub may_change: Vec<MayChange>,
    pub used: Vec<Used>,
    pub checks: Vec<CheckRun>,
    pub left_running: Vec<LeftRunning>,
    pub question: Option<Timestamp>,
    pub exchanges: Exchanges,
    pub unread_lines: u64,
    pub(crate) subagents: Subagents,
}

enum Awaited {
    Edits(Vec<PathBuf>),
    Shell(Ran),
    Check {
        name: String,
        directory: Option<PathBuf>,
        starts_over: bool,
    },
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
    used: Option<Used>,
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
    asked_checks: UnfinishedChecks<Served>,
    ended_check_jobs: HashMap<String, BTreeMap<CheckInTree, CheckRun>>,
}

impl Between {
    fn exactly(at: Timestamp) -> Between {
        Between {
            earliest: at,
            latest: at,
        }
    }
}

impl RanIn {
    fn the_tree(tree: Option<PathBuf>) -> RanIn {
        tree.map_or(RanIn::TheSessionsFolder, RanIn::Folder)
    }
}

impl LeftRunning {
    fn in_the_sessions_folder(what: String) -> LeftRunning {
        LeftRunning {
            what,
            ran_in: RanIn::TheSessionsFolder,
        }
    }
}

impl Used {
    fn that_ended_with(mut self, told: Option<i32>) -> Used {
        if let Used::ByACommand { exit, .. } = &mut self {
            *exit = told;
        }
        self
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

    fn job_answered(&mut self, at: Timestamp, times: RunTimes, verdict: Verdict) {
        if self.ended.is_some() {
            return;
        }
        match verdict {
            Verdict::EndNotSeen => self.runs_still(at, times),
            verdict => self.ended = Some((self.end_told(at, times), verdict)),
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

    fn into_run(self, name: String, ran_in: RanIn) -> CheckRun {
        CheckRun {
            name,
            ran_in,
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
        Evidence::read_events(transcript, named, |_| true)
    }

    pub fn read_without_subagents(
        transcript: impl BufRead,
        named: &NamedChecks,
    ) -> std::io::Result<Evidence> {
        Evidence::read_events(transcript, named, |event| !event.by_subagent)
    }

    fn read_events(
        transcript: impl BufRead,
        named: &NamedChecks,
        is_wanted: impl Fn(&Event) -> bool,
    ) -> std::io::Result<Evidence> {
        let mut reading = Reading {
            named,
            found: Evidence::default(),
            pending: HashMap::new(),
            without_an_id: Vec::new(),
            tasks: HashMap::new(),
            jobs: HashMap::new(),
            asked_checks: UnfinishedChecks::default(),
            ended_check_jobs: HashMap::new(),
        };
        let unread_lines = facts::read(transcript, |event| {
            if is_wanted(&event) {
                reading.take(event);
            }
        })?;
        Ok(reading.end(unread_lines))
    }

    pub fn read_subagents(&mut self, files: SubagentFiles) {
        self.subagents.read(files);
    }
}

fn used_by(app: App, call: &Call, at: Timestamp, cwd: Option<&Path>) -> Option<Used> {
    let folder = cwd.unwrap_or(Path::new(""));
    if let Some(command) = app.shell_command(call) {
        return Some(Used::ByACommand {
            at,
            command: command.to_owned(),
            folder: folder.to_path_buf(),
            exit: None,
        });
    }
    app.read_file(call).map(|file| Used::Read {
        at,
        file: folder.join(file),
    })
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
        self.found.subagents.take(&event);
        self.found.exchanges.take(&event, None);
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
                ..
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
            | What::HookAnswered { .. }
            | What::Compaction { .. }
            | What::Interruption
            | What::ProviderError { .. } => {}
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
        let used = used_by(app, &call, at, cwd.as_deref());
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
                name: lane::check_asked_for(&call.input),
                directory: call.input["directory"].as_str().map(PathBuf::from),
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
            used,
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
        let used = pending.used.take();
        let used = used.map(|used| used.that_ended_with(answer.exit));
        self.found.used.extend(used);
        if let Some(may_change) = &mut pending.may_change {
            may_change.ended = (!left_an_agent_running(said)).then_some(at);
            may_change.commits_told = commits_told_in(said);
        }
        match pending.awaited {
            Awaited::Edits(files) => {
                if !answer.failed {
                    let edited = files.into_iter().map(|file| Edited {
                        asked: pending.began,
                        at,
                        file,
                    });
                    self.found.edited.extend(edited);
                }
                return;
            }
            Awaited::Shell(ran) => {
                let verdict = |run: &InShell| verdict_of(run.outcome(answer.exit));
                let ended = Some(Between::exactly(at));
                self.checks_ran((pending.call, pending.began), ended, &ran, verdict);
            }
            Awaited::Check {
                name,
                directory,
                starts_over,
            } if !answer.failed => {
                let tree = self
                    .asked_checks
                    .tree_answered_about(directory.as_deref(), said);
                let in_the_tree = |check: &str| CheckInTree {
                    check: check.to_owned(),
                    tree: tree.clone(),
                };
                if name == lane::ALL_NEEDED {
                    for check in CheckAnswer::not_counted_in_words(said) {
                        self.asked_checks.runs.remove(&in_the_tree(check));
                    }
                    for (check, answer) in CheckAnswer::each_in_words(said) {
                        self.check_said(in_the_tree(check), pending.began, at, answer);
                    }
                } else {
                    let of = in_the_tree(&name);
                    if starts_over {
                        self.asked_checks.runs.remove(&of);
                    }
                    self.check_said(of, pending.began, at, said);
                }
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

    fn check_said(&mut self, of: CheckInTree, asked: Timestamp, at: Timestamp, said: &str) {
        let times = RunTimes::in_words(said);
        let job = CheckAnswer::job_in_words(said);
        let verdict = match CheckAnswer::in_words(said) {
            Some(CheckAnswer::Passed) => Verdict::Passed,
            Some(CheckAnswer::AlreadyPassed) => {
                self.asked_checks.runs.remove(&of);
                Verdict::Passed
            }
            Some(CheckAnswer::Failed) => Verdict::Failed,
            Some(CheckAnswer::NoVerdict) => Verdict::NotKnown,
            Some(CheckAnswer::NotStarted) => return,
            Some(CheckAnswer::Running) => Verdict::EndNotSeen,
            None => {
                self.no_answer_to(of, asked);
                return;
            }
        };
        if let Some(runs) = job.and_then(|id| self.ended_check_jobs.get_mut(id))
            && let Some(ended) = runs.get_mut(&of)
        {
            if verdict != Verdict::EndNotSeen {
                ended.verdict = verdict;
            }
            if let Some(run) = self.asked_checks.runs.get(&of)
                && run.job.is_none()
                && run.began.is_none()
            {
                self.asked_checks.runs.remove(&of);
            }
            return;
        }
        let earlier = self.asked_before(&of, job);
        let first_answer = earlier.is_none();
        let mut run =
            earlier.unwrap_or_else(|| Served::asked_for(of.check.clone(), asked, Some(at)));
        run.job = run.job.or_else(|| job.map(str::to_owned));
        run.call_without_an_answer = None;
        match &mut run.ended {
            Some((_, told)) if verdict != Verdict::EndNotSeen => *told = verdict,
            None if first_answer && verdict != Verdict::EndNotSeen => {
                run.ended = Some((Between::exactly(at), verdict));
            }
            _ => run.job_answered(at, times, verdict),
        }
        self.record_check(of, run);
    }

    fn record_check(&mut self, of: CheckInTree, mut run: Served) {
        if run.ended.is_none() {
            self.asked_checks.runs.insert(of, run);
            return;
        }
        if let Some(asked) = run.call_without_an_answer {
            self.asked_checks.runs.insert(
                of.clone(),
                Served::without_an_answer(of.check.clone(), asked),
            );
        }
        if let Some(job) = run.job.take() {
            let ended = run.into_run(of.check.clone(), RanIn::the_tree(of.tree.clone()));
            self.ended_check_jobs
                .entry(job)
                .or_default()
                .insert(of, ended);
        } else {
            self.found
                .checks
                .push(run.into_run(of.check, RanIn::the_tree(of.tree)));
        }
    }

    fn no_answer_to(&mut self, of: CheckInTree, asked: Timestamp) {
        self.asked_checks
            .runs
            .entry(of)
            .or_insert_with_key(|of| Served::without_an_answer(of.check.clone(), asked))
            .call_without_an_answer
            .get_or_insert(asked);
    }

    fn asked_before(&mut self, of: &CheckInTree, job: Option<&str>) -> Option<Served> {
        let check = self
            .asked_checks
            .runs
            .remove(of)
            .and_then(|run| run.unless_another_than(job));
        let Some(mut known) = job.and_then(|id| self.jobs.remove(id)) else {
            return check;
        };
        if let Some(check) = check {
            known.asked = known.asked.min(check.asked);
            known.began = known.began.or(check.began);
            known.ran_still = known.ran_still.max(check.ran_still);
        }
        Some(known)
    }

    fn job_said(&mut self, at: Timestamp, said: &str) {
        let said = how_a_job_stands_in(said);
        let Some(told) = job_said_in(said) else {
            return;
        };
        let times = RunTimes::in_words(said);
        let checks: Vec<_> = self
            .asked_checks
            .runs
            .extract_if(.., |_, run| run.job.as_ref() == Some(&told.job))
            .collect();
        if !checks.is_empty() || self.ended_check_jobs.contains_key(&told.job) {
            for (of, mut run) in checks {
                run.job_answered(at, times, told.verdict);
                self.record_check(of, run);
            }
            return;
        }
        self.jobs
            .entry(told.job)
            .or_insert_with(|| Served::asked_for(told.name, at, None))
            .job_answered(at, times, told.verdict);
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
        let used = pending.used.map(|used| used.that_ended_with(exit));
        self.found.used.extend(used);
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
                let left = LeftRunning::in_the_sessions_folder(ran.command.clone());
                self.found.left_running.push(left);
            }
        }
        for run in self.jobs.values().filter(|run| run.ended.is_none()) {
            let left = LeftRunning::in_the_sessions_folder(format!("job {}", run.name));
            self.found.left_running.push(left);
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
                Awaited::Check {
                    name, directory, ..
                } => {
                    let tree = self.asked_checks.tree_asked_about(directory.as_deref());
                    self.no_answer_to(CheckInTree { check: name, tree }, pending.began);
                }
                Awaited::Edits(files) => {
                    let began = pending.began;
                    let edits = files.into_iter().map(|file| Edited {
                        asked: began,
                        at: began,
                        file,
                    });
                    self.found.edits_with_no_answer.extend(edits);
                }
                _ => {}
            }
            self.found.used.extend(pending.used);
            self.found.may_change.extend(pending.may_change);
        }
        for (CheckInTree { check, tree }, run) in self.asked_checks.runs {
            let ran_in = RanIn::the_tree(tree);
            self.found.left_running.push(LeftRunning {
                what: format!("check {check}"),
                ran_in: ran_in.clone(),
            });
            self.found.checks.push(run.into_run(check, ran_in));
        }
        let jobs = self.jobs.into_values().map(|run| {
            let name = format!("job {}", run.name);
            run.into_run(name, RanIn::TheSessionsFolder)
        });
        self.found.checks.extend(jobs);
        self.found.checks.extend(
            self.ended_check_jobs
                .into_values()
                .flat_map(BTreeMap::into_values),
        );
        self.found
            .checks
            .sort_by(|one, other| (one.asked, &one.name).cmp(&(other.asked, &other.name)));
        self.found.left_running.sort_unstable();
        self.found.unread_lines = unread_lines;
        self.found.exchanges.end();
        self.found
    }
}

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use machines::task::State;
use serde::{Serialize, Serializer};
use serde_json::{Map, Value};
use store::Store;
use tracker::{
    Candidate, Claim, Ensured, Need, Needed, NewQuestion, NewTask, Question, Settled, Task, TaskId,
    Tracker, Transition, Wait,
};

use crate::cli::{Command, QuestionCommand, ReportCommand, TrackerCommand};
use crate::logging::log_path;
use crate::output::{Output, Render};

pub const DATABASE_FILE: &str = "state.db";

pub fn execute(
    command: &Command,
    state_dir: &Path,
    clock: &dyn Fn() -> Timestamp,
    memory_reserve: u64,
    factory_branch: Option<&str>,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let now = clock();
    let shown = match command {
        Command::Job(job) => {
            return crate::job::execute(job, state_dir, clock, memory_reserve, out);
        }
        Command::Checks { at } => {
            let root = crate::logging::git_toplevel().context(
                "checks reads commits from the factory's checkout, and this directory is not in a git checkout: run it from the checkout the lanes work",
            )?;
            let rev = match at {
                Some(rev) => rev.clone(),
                None => crate::checks::default_at(&root, factory_branch)?,
            };
            let mut store = open_store(state_dir, now)?;
            out.show(&crate::checks::checks_at(&mut store, &root, &rev)?)
        }
        Command::Machines => out.show(&Diagrams(
            machines::diagrams()
                .into_iter()
                .map(|(name, mermaid)| Diagram { name, mermaid })
                .collect(),
        )),
        Command::Log {
            name,
            task,
            job,
            since,
            level,
            limit,
            sql,
        } => {
            let state = state_dir.join(DATABASE_FILE);
            let log = log_path(state_dir);
            let reader = logdb::Reader::open(&log, state.exists().then_some(state.as_path()))
                .with_context(|| format!("cannot read the log at {}", log.display()))?;
            match sql {
                Some(sql) => out.show(&QueryRows(reader.query(sql)?)),
                None => {
                    let since_micros = since_micros(now, *since)?;
                    let filter = logdb::Filter {
                        name: name.clone(),
                        task: *task,
                        job: *job,
                        since_micros,
                        level: *level,
                        limit: *limit,
                    };
                    out.show(&EventTable(
                        reader
                            .events(&filter)?
                            .into_iter()
                            .map(LoggedEvent::from)
                            .collect(),
                    ))
                }
            }
        }
        Command::Report(ReportCommand::Tools { kind, since, top }) => {
            let state = state_dir.join(DATABASE_FILE);
            let log = log_path(state_dir);
            let state_attached = state.exists();
            let reader = logdb::Reader::open(&log, state_attached.then_some(state.as_path()))
                .with_context(|| format!("cannot read the log at {}", log.display()))?;
            let since_micros = since_micros(now, *since)?;
            let sources = crate::report::load(&reader, state_attached, state_dir, since_micros)?;
            out.show(&crate::report::tools_report(
                &sources,
                kind.as_deref(),
                *top,
            ))
        }
        Command::StateDir => out.show(&StateDir {
            state_dir: state_dir.to_path_buf(),
        }),
        Command::Tracker(command) => execute_tracker(command, state_dir, now, out),
        Command::Submit {
            outcome,
            report,
            task,
            attempt,
            effect,
        } => {
            let (Some(task), Some(attempt), Some(effect)) = (task, attempt, effect) else {
                anyhow::bail!(
                    "submit is run by a session the harness started: WF_TASK, WF_ATTEMPT and WF_EFFECT are not all set"
                );
            };
            let mut store = open_store(state_dir, now)?;
            lane::submit(
                &mut store,
                TaskId(*task),
                *attempt,
                *effect,
                outcome.submitted(),
                report,
                now,
            )?;
            out.show(&Submitted {
                task: TaskId(*task),
                attempt: *attempt,
                outcome: outcome.submitted().stored(),
            })
        }
    };
    shown.map(|()| ExitCode::SUCCESS)
}

fn since_micros(now: Timestamp, since: Option<SignedDuration>) -> anyhow::Result<Option<i64>> {
    since
        .map(|since| {
            now.checked_sub(since)
                .map(|from| from.as_microsecond())
                .with_context(|| format!("--since {since} reaches before any time wf can name"))
        })
        .transpose()
}

fn execute_tracker(
    command: &TrackerCommand,
    state_dir: &Path,
    now: Timestamp,
    out: Output,
) -> anyhow::Result<()> {
    match command {
        TrackerCommand::Add {
            title,
            body,
            kind,
            needs,
            from,
            payload,
            key,
            labels,
            priority,
        } => {
            let start = from.as_deref().map(resolve_start).transpose()?;
            let new = NewTask {
                title,
                body,
                kind,
                needs,
                starts_from: start.as_ref().map(|start| start.commit.as_str()),
                payload: payload.as_ref(),
                labels,
                priority: *priority,
            };
            let (ensured, needs) = tracker(state_dir, now, |tracker| {
                let ensured = match key {
                    Some(key) => tracker.ensure(key, &new, now)?,
                    None => Ensured::Added(tracker.add_task(&new, now)?),
                };
                let needs = tracker.needs(ensured.id())?;
                Ok((ensured, needs))
            })?;
            match ensured {
                Ensured::Exists(task) => out.show(&AlreadyOpen {
                    added: false,
                    task: *task,
                }),
                Ensured::Added(id) => {
                    if let Some(start) = &start {
                        pin_start(start, id)?;
                    }
                    out.show(&Added {
                        added: true,
                        id,
                        title: title.clone(),
                        kind: kind.clone(),
                        needs,
                        starts_from: start.map(|start| start.commit),
                        key: key.clone(),
                        labels: labels.clone(),
                        priority: *priority,
                    })
                }
            }
        }
        TrackerCommand::Label { id, changes } => {
            out.show(&Relabelled(tracker(state_dir, now, |tracker| {
                tracker.label(TaskId(*id), changes)
            })?))
        }
        TrackerCommand::Prioritize { id, priority } => {
            out.show(&Reprioritized(tracker(state_dir, now, |tracker| {
                tracker.prioritize(TaskId(*id), *priority)
            })?))
        }
        TrackerCommand::List { state, labels } => {
            let (tasks, needs) = tracker(state_dir, now, |tracker| {
                Ok((tracker.list_labelled(*state, labels)?, tracker.all_needs()?))
            })?;
            out.show(&TaskTable(
                tasks
                    .into_iter()
                    .map(|task| Listed {
                        waits_on: waits_on(&task, &needs),
                        task,
                    })
                    .collect(),
            ))
        }
        TrackerCommand::Show { id } => {
            let (task, transitions, candidates, needs) = tracker(state_dir, now, |tracker| {
                let (task, transitions) = tracker.show(TaskId(*id))?;
                Ok((
                    task,
                    transitions,
                    tracker.candidates(TaskId(*id))?,
                    tracker.needs(TaskId(*id))?,
                ))
            })?;
            out.show(&Shown {
                task,
                needs,
                transitions,
                candidates,
            })
        }
        TrackerCommand::Need { id, on } => out.show(&NeedsOf {
            task: TaskId(*id),
            needs: tracker(state_dir, now, |tracker| tracker.need(TaskId(*id), on))?,
        }),
        TrackerCommand::Unneed { id, on } => out.show(&NeedsOf {
            task: TaskId(*id),
            needs: tracker(state_dir, now, |tracker| tracker.unneed(TaskId(*id), on))?,
        }),
        TrackerCommand::Question(QuestionCommand::Add {
            title,
            name,
            detail,
            options,
            default,
            blocks,
        }) => {
            let blocks: Vec<TaskId> = blocks.iter().copied().map(TaskId).collect();
            let new = NewQuestion {
                title,
                detail,
                name: name.as_deref(),
                options,
                default: default.as_deref(),
                asked_by: None,
                blocks: &blocks,
            };
            out.show(&QuestionAdded {
                question: tracker(state_dir, now, |tracker| tracker.add_question(&new, now))?,
                blocks,
            })
        }
        TrackerCommand::Question(QuestionCommand::List) => {
            out.show(&QuestionTable(tracker(state_dir, now, |tracker| {
                tracker.questions()
            })?))
        }
        TrackerCommand::Question(QuestionCommand::Show { question }) => {
            let (question, tasks) = tracker(state_dir, now, |tracker| tracker.question(question))?;
            out.show(&QuestionShown { question, tasks })
        }
        TrackerCommand::Answer {
            question,
            key,
            note,
        } => out.show(&Resolved(tracker(state_dir, now, |tracker| {
            tracker.answer(question, key.as_deref(), note, now)
        })?)),
        TrackerCommand::Withdraw { question, note } => {
            out.show(&Resolved(tracker(state_dir, now, |tracker| {
                tracker.withdraw(question, note, now)
            })?))
        }
        TrackerCommand::Claim { holder, ttl } => {
            let mut store = open_store(state_dir, now)?;
            lane::expire_claims_of_gone_holders(
                &mut store,
                state_dir,
                tracker::DEFAULT_MAX_ATTEMPTS,
                now,
            )?;
            match Tracker::new(&mut store).claim(holder, *ttl, now)? {
                Ok(claim) => out.show(&Claimed(claim)),
                Err(wait) => out.show(&Waiting { wait }),
            }
        }
        TrackerCommand::Renew { id, attempt, ttl } => {
            out.show(&Moved(tracker(state_dir, now, |tracker| {
                tracker.renew(TaskId(*id), *attempt, *ttl, now)
            })?))
        }
        TrackerCommand::Finish { id, attempt, note } => {
            out.show(&Moved(tracker(state_dir, now, |tracker| {
                tracker.finish(TaskId(*id), *attempt, note, now)
            })?))
        }
        TrackerCommand::Release {
            id,
            attempt,
            reason,
        } => out.show(&Moved(tracker(state_dir, now, |tracker| {
            tracker.release(TaskId(*id), *attempt, reason, now)
        })?)),
        TrackerCommand::Escalate {
            id,
            attempt,
            reason,
        } => out.show(&Moved(tracker(state_dir, now, |tracker| {
            tracker.escalate(TaskId(*id), *attempt, reason, now)
        })?)),
        TrackerCommand::Requeue { id, note } => {
            out.show(&Moved(tracker(state_dir, now, |tracker| {
                tracker.requeue(TaskId(*id), note, now)
            })?))
        }
        TrackerCommand::Recall { id, note } => {
            out.show(&Moved(tracker(state_dir, now, |tracker| {
                tracker.recall(TaskId(*id), note, now)
            })?))
        }
        TrackerCommand::Park { id, note } => {
            out.show(&Moved(tracker(state_dir, now, |tracker| {
                tracker.park(TaskId(*id), note, now)
            })?))
        }
        TrackerCommand::Unpark { id, note } => {
            out.show(&Moved(tracker(state_dir, now, |tracker| {
                tracker.unpark(TaskId(*id), note, now)
            })?))
        }
        TrackerCommand::Drop { id, note } => {
            out.show(&Moved(tracker(state_dir, now, |tracker| {
                tracker.drop_task(TaskId(*id), note, now)
            })?))
        }
    }
}

struct Start {
    checkout: PathBuf,
    commit: String,
}

fn resolve_start(rev: &str) -> anyhow::Result<Start> {
    let checkout = crate::logging::git_toplevel().context(
        "--from names a commit in the factory's checkout, and this directory is not in a git checkout: run tracker add from the checkout the lanes work",
    )?;
    let resolved = std::process::Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
        .arg(format!("{rev}^{{commit}}"))
        .current_dir(&checkout)
        .output()
        .with_context(|| format!("cannot run git in {}", checkout.display()))?;
    let commit = String::from_utf8_lossy(&resolved.stdout).trim().to_owned();
    if !resolved.status.success() || commit.is_empty() {
        anyhow::bail!(
            "--from {rev:?} does not resolve to a commit in {}: name a branch, tag or commit id that git rev-parse finds there",
            checkout.display()
        );
    }
    Ok(Start { checkout, commit })
}

fn pin_start(start: &Start, id: TaskId) -> anyhow::Result<()> {
    let name = lane::start_ref(id);
    let pinned = std::process::Command::new("git")
        .args(["update-ref", &name, &start.commit])
        .current_dir(&start.checkout)
        .output()
        .with_context(|| format!("cannot run git in {}", start.checkout.display()))?;
    if !pinned.status.success() {
        anyhow::bail!(
            "task {id} was added to start from {}, but writing {name} to keep that commit failed: {}",
            start.commit,
            String::from_utf8_lossy(&pinned.stderr).trim()
        );
    }
    Ok(())
}

pub fn open_store(state_dir: &Path, now: Timestamp) -> anyhow::Result<Store> {
    let path = state_dir.join(DATABASE_FILE);
    Store::open(&path, crate::uuid_v7(now))
        .with_context(|| format!("cannot open the state at {}", path.display()))
}

fn tracker<T>(
    state_dir: &Path,
    now: Timestamp,
    work: impl FnOnce(&mut Tracker<'_>) -> Result<T, tracker::Error>,
) -> anyhow::Result<T> {
    let mut store = open_store(state_dir, now)?;
    Ok(work(&mut Tracker::new(&mut store))?)
}

#[derive(Debug, Serialize)]
pub(crate) struct Submitted {
    pub(crate) task: TaskId,
    pub(crate) attempt: u32,
    pub(crate) outcome: &'static str,
}

impl Render for Submitted {
    fn human(&self) -> String {
        format!(
            "recorded {} for task {} at attempt {}: the session is over, so stop now",
            self.outcome, self.task, self.attempt
        )
    }
}

#[derive(Debug, Serialize)]
struct StateDir {
    state_dir: PathBuf,
}

impl Render for StateDir {
    fn human(&self) -> String {
        self.state_dir.display().to_string()
    }
}

#[derive(Debug, Serialize)]
struct Diagram {
    name: &'static str,
    mermaid: String,
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Diagrams(Vec<Diagram>);

impl Render for Diagrams {
    fn human(&self) -> String {
        self.0
            .iter()
            .map(|diagram| format!("%% {}\n{}", diagram.name, diagram.mermaid))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Debug, Serialize)]
struct Added {
    added: bool,
    id: TaskId,
    title: String,
    kind: String,
    needs: Vec<Need>,
    starts_from: Option<String>,
    key: Option<String>,
    labels: Vec<String>,
    priority: i64,
}

impl Render for Added {
    fn human(&self) -> String {
        let mut lines = vec![format!("added task {}: {}", self.id, self.title)];
        lines.extend(self.key.iter().map(|key| format!("key: {key}")));
        if !self.labels.is_empty() {
            lines.push(format!("labels: {}", self.labels.join(" ")));
        }
        if self.priority != 0 {
            lines.push(format!("priority: {}", self.priority));
        }
        lines.extend(
            self.starts_from
                .iter()
                .map(|commit| format!("starts from {commit}")),
        );
        lines.extend(self.needs.iter().map(need_line));
        lines.join("\n")
    }
}

#[derive(Debug, Serialize)]
struct AlreadyOpen {
    added: bool,
    task: Task,
}

impl Render for AlreadyOpen {
    fn human(&self) -> String {
        format!(
            "not added: task {} {:?} has key {} and is still open\n{}",
            self.task.id,
            self.task.title,
            self.task.key.as_deref().unwrap_or_default(),
            describe(&self.task)
        )
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Relabelled(Task);

impl Render for Relabelled {
    fn human(&self) -> String {
        format!("task {} labels: {}", self.0.id, labels_cell(&self.0))
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Reprioritized(Task);

impl Render for Reprioritized {
    fn human(&self) -> String {
        format!("task {} priority: {}", self.0.id, self.0.priority)
    }
}

fn labels_cell(task: &Task) -> String {
    if task.labels.is_empty() {
        String::from("-")
    } else {
        task.labels.join(" ")
    }
}

fn need_line(need: &Need) -> String {
    if need.met {
        format!("needed {}, met", need.on)
    } else {
        format!("waits on {}", need.on)
    }
}

fn waits_on(task: &Task, needs: &[Need]) -> Vec<Needed> {
    if task.state != State::Queued {
        return Vec::new();
    }
    needs
        .iter()
        .filter(|need| need.task == task.id && !need.met)
        .map(|need| need.on.clone())
        .collect()
}

#[derive(Debug, Serialize)]
struct NeedsOf {
    task: TaskId,
    needs: Vec<Need>,
}

impl Render for NeedsOf {
    fn human(&self) -> String {
        if self.needs.is_empty() {
            return format!("task {} needs nothing", self.task);
        }
        self.needs
            .iter()
            .map(|need| format!("task {}: {}", self.task, need_line(need)))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Debug, Serialize)]
struct QuestionAdded {
    #[serde(flatten)]
    question: Question,
    blocks: Vec<TaskId>,
}

impl Render for QuestionAdded {
    fn human(&self) -> String {
        let reference = self.question.reference();
        let mut lines = vec![format!(
            "added question {reference}: {}; tasks name it as {reference} in --needs",
            self.question.title
        )];
        lines.extend(option_lines(&self.question));
        lines.extend(
            self.blocks
                .iter()
                .map(|task| format!("task {task} waits on it")),
        );
        lines.join("\n")
    }
}

fn option_lines(question: &Question) -> Vec<String> {
    question
        .options
        .iter()
        .map(|option| {
            let default = if question.default.as_deref() == Some(option.key.as_str()) {
                " (default)"
            } else {
                ""
            };
            format!("  {option}{default}")
        })
        .collect()
}

fn resolution_cell(question: &Question) -> String {
    question.resolution.as_ref().map_or_else(
        || String::from("open"),
        |resolution| match resolution {
            tracker::Resolution::Answered {
                chosen: Some(key), ..
            } => format!("answered {key}"),
            other => other.resolved().to_string(),
        },
    )
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct QuestionTable(Vec<Question>);

impl Render for QuestionTable {
    fn human(&self) -> String {
        let mut rows = vec![[
            String::from("QUESTION"),
            String::from("STATE"),
            String::from("WAITING"),
            String::from("TITLE"),
        ]];
        for question in &self.0 {
            rows.push([
                question.reference().to_string(),
                resolution_cell(question),
                question.waiting.to_string(),
                question.title.clone(),
            ]);
        }
        table(&rows)
    }
}

#[derive(Debug, Serialize)]
struct QuestionShown {
    question: Question,
    tasks: Vec<Task>,
}

impl Render for QuestionShown {
    fn human(&self) -> String {
        let question = &self.question;
        let mut lines = vec![format!(
            "question {}: {}",
            question.reference(),
            question.title
        )];
        if !question.detail.is_empty() {
            lines.push(question.detail.clone());
        }
        if let Some(asked) = question.asked_by {
            lines.push(format!(
                "asked by task {} at attempt {}",
                asked.task, asked.attempt
            ));
        }
        lines.extend(option_lines(question));
        lines.push(
            question
                .resolution_text()
                .unwrap_or_else(|| String::from("open")),
        );
        lines.extend(self.tasks.iter().map(|task| {
            format!(
                "needed by task {} {:?} ({})",
                task.id, task.title, task.state
            )
        }));
        lines.join("\n")
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Resolved(Settled);

impl Render for Resolved {
    fn human(&self) -> String {
        let question = &self.0.question;
        let mut lines = vec![format!(
            "{} {}: {}",
            question.reference(),
            question.title,
            question.resolution_text().unwrap_or_default()
        )];
        if self.0.released.is_empty() {
            lines.push(String::from("released no task"));
        }
        lines.extend(
            self.0
                .released
                .iter()
                .map(|task| format!("released task {} {:?}", task.id, task.title)),
        );
        lines.join("\n")
    }
}

#[derive(Debug, Serialize)]
struct Listed {
    #[serde(flatten)]
    task: Task,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    waits_on: Vec<Needed>,
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct TaskTable(Vec<Listed>);

impl Render for TaskTable {
    fn human(&self) -> String {
        let mut rows = vec![[
            String::from("ID"),
            String::from("STATE"),
            String::from("KIND"),
            String::from("PRIORITY"),
            String::from("LABELS"),
            String::from("ATTEMPT"),
            String::from("REFUSALS"),
            String::from("HOLDER"),
            String::from("CANDIDATE"),
            String::from("TITLE"),
        ]];
        for Listed { task, .. } in &self.0 {
            rows.push([
                task.id.to_string(),
                task.state.to_string(),
                task.kind.clone(),
                task.priority.to_string(),
                labels_cell(task),
                task.attempt.to_string(),
                task.refusals.to_string(),
                task.holder.clone().unwrap_or_else(|| String::from("-")),
                task.candidate
                    .map_or_else(|| String::from("-"), |candidate| candidate.to_string()),
                task.title.clone(),
            ]);
        }
        let rendered = table(&rows);
        let mut lines = rendered.lines();
        let mut shown: Vec<String> = lines.next().map(String::from).into_iter().collect();
        for (listed, line) in self.0.iter().zip(lines) {
            shown.push(line.to_owned());
            shown.extend(
                listed
                    .waits_on
                    .iter()
                    .map(|needed| format!("    waits on {needed}")),
            );
        }
        shown.join("\n")
    }
}

pub fn table<R: AsRef<[String]>>(rows: &[R]) -> String {
    let columns = rows.iter().map(|row| row.as_ref().len()).max().unwrap_or(0);
    let mut widths = vec![0usize; columns];
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row.as_ref()) {
            *width = (*width).max(cell.chars().count());
        }
    }
    rows.iter()
        .map(|row| {
            let cells: Vec<String> = row
                .as_ref()
                .iter()
                .zip(&widths)
                .enumerate()
                .map(|(column, (cell, width))| {
                    let width = *width;
                    if column + 1 == columns {
                        cell.clone()
                    } else {
                        format!("{cell:<width$}")
                    }
                })
                .collect();
            cells.join("  ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn describe(task: &Task) -> String {
    let mut line = format!(
        "task {}: {} (attempt {})",
        task.id, task.state, task.attempt
    );
    if let (Some(holder), Some(until)) = (&task.holder, task.lease_until) {
        line.push_str(&format!(", held by {holder} until {until}"));
    }
    if let Some(candidate) = task.candidate {
        line.push_str(&format!(", candidate {candidate}"));
    }
    if task.refusals > 0 {
        line.push_str(&format!(", refused {} times", task.refusals));
    }
    line
}

#[derive(Debug, Serialize)]
struct Shown {
    task: Task,
    needs: Vec<Need>,
    transitions: Vec<Transition>,
    candidates: Vec<Candidate>,
}

fn candidate_line(candidate: &Candidate) -> String {
    let ending = match (&candidate.landed, &candidate.refusal) {
        (Some(landed), _) => format!("landed {landed}"),
        (None, Some(refusal)) => match serde_json::from_value::<lane::Refusal>(refusal.clone()) {
            Ok(refusal) => format!("refused: {}", refusal.describe()),
            Err(_) => format!("refused: {refusal}"),
        },
        (None, None) => String::from("not landed"),
    };
    let put_backs = match candidate.put_backs {
        0 => String::new(),
        n => format!(", put back {n} times"),
    };
    format!(
        "candidate {} (attempt {}) at {} on {}: {ending}{put_backs}",
        candidate.id, candidate.attempt, candidate.commit, candidate.base
    )
}

impl Render for Shown {
    fn human(&self) -> String {
        let mut lines = vec![
            describe(&self.task),
            format!("title: {}", self.task.title),
            format!("kind: {}", self.task.kind),
            format!("created: {}", self.task.created_at),
            format!("priority: {}", self.task.priority),
            format!("labels: {}", labels_cell(&self.task)),
        ];
        if let Some(key) = &self.task.key {
            lines.push(format!("key: {key}"));
        }
        if !self.task.payload.is_null() {
            lines.push(format!("payload: {}", self.task.payload));
        }
        if let Some(commit) = &self.task.starts_from {
            lines.push(format!("starts from: {commit}"));
        }
        lines.extend(self.needs.iter().map(need_line));
        if !self.task.body.is_empty() {
            lines.push(String::new());
            lines.push(self.task.body.clone());
        }
        if !self.candidates.is_empty() {
            lines.push(String::new());
            lines.extend(self.candidates.iter().map(candidate_line));
        }
        lines.push(String::new());
        let mut rows = vec![[
            String::from("AT"),
            String::from("ATTEMPT"),
            String::from("ACTOR"),
            String::from("TRANSITION"),
            String::from("NOTE"),
        ]];
        for transition in &self.transitions {
            rows.push([
                transition.at.to_string(),
                transition.attempt.to_string(),
                transition.actor.clone(),
                format!(
                    "{} --{}--> {}",
                    transition.from, transition.event, transition.to
                ),
                transition.note.clone(),
            ]);
        }
        lines.push(table(&rows));
        lines.join("\n")
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Claimed(Claim);

impl Render for Claimed {
    fn human(&self) -> String {
        format!(
            "claimed task {} at attempt {}: {}\n{}",
            self.0.task.id,
            self.0.attempt,
            self.0.task.title,
            describe(&self.0.task)
        )
    }
}

#[derive(Debug, Serialize)]
struct Waiting {
    wait: Wait,
}

impl Render for Waiting {
    fn human(&self) -> String {
        self.wait.to_string()
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Moved(Task);

impl Render for Moved {
    fn human(&self) -> String {
        describe(&self.0)
    }
}

#[derive(Debug, Serialize)]
struct LoggedEvent {
    id: i64,
    at: Timestamp,
    level: String,
    name: String,
    target: String,
    span: Option<i64>,
    invocation: String,
    fields: Value,
}

impl From<logdb::EventRow> for LoggedEvent {
    fn from(row: logdb::EventRow) -> LoggedEvent {
        LoggedEvent {
            id: row.id,
            at: Timestamp::from_microsecond(row.at_micros).unwrap_or(Timestamp::UNIX_EPOCH),
            level: row.level,
            name: row.name,
            target: row.target,
            span: row.span,
            invocation: row.invocation,
            fields: row.fields,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct EventTable(Vec<LoggedEvent>);

impl Render for EventTable {
    fn human(&self) -> String {
        let mut rows = vec![[
            String::from("TIME"),
            String::from("LEVEL"),
            String::from("NAME"),
            String::from("FIELDS"),
        ]];
        for event in &self.0 {
            rows.push([
                event.at.to_string(),
                event.level.clone(),
                event.name.clone(),
                event.fields.to_string(),
            ]);
        }
        table(&rows)
    }
}

#[derive(Debug)]
struct QueryRows(logdb::Table);

impl Serialize for QueryRows {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.rows.iter().map(|row| {
            self.0
                .columns
                .iter()
                .cloned()
                .zip(row.iter().cloned())
                .collect::<Map<String, Value>>()
        }))
    }
}

impl Render for QueryRows {
    fn human(&self) -> String {
        let mut rows = vec![self.0.columns.clone()];
        for row in &self.0.rows {
            rows.push(
                row.iter()
                    .map(|value| match value {
                        Value::Null => String::new(),
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    })
                    .collect(),
            );
        }
        table(&rows)
    }
}

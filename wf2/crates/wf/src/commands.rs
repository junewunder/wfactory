use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use serde::{Serialize, Serializer};
use serde_json::{Map, Value};
use store::Store;
use tracker::{Candidate, Claim, Task, TaskId, Tracker, Transition, Wait};

use crate::cli::{Command, ReportCommand, TrackerCommand};
use crate::logging::log_path;
use crate::output::{Output, Render};

pub const DATABASE_FILE: &str = "state.db";

pub fn execute(
    command: &Command,
    state_dir: &Path,
    clock: &dyn Fn() -> Timestamp,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let now = clock();
    let shown = match command {
        Command::Job(job) => return crate::job::execute(job, state_dir, clock, out),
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
        TrackerCommand::Add { title, body, kind } => {
            let id = tracker(state_dir, now, |tracker| {
                tracker.add(title, body, kind, now)
            })?;
            out.show(&Added {
                id,
                title: title.clone(),
                kind: kind.clone(),
            })
        }
        TrackerCommand::List { state } => {
            out.show(&TaskTable(tracker(state_dir, now, |tracker| {
                tracker.list(*state)
            })?))
        }
        TrackerCommand::Show { id } => {
            let (task, transitions, candidates) = tracker(state_dir, now, |tracker| {
                let (task, transitions) = tracker.show(TaskId(*id))?;
                Ok((task, transitions, tracker.candidates(TaskId(*id))?))
            })?;
            out.show(&Shown {
                task,
                transitions,
                candidates,
            })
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
    id: TaskId,
    title: String,
    kind: String,
}

impl Render for Added {
    fn human(&self) -> String {
        format!("added task {}: {}", self.id, self.title)
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct TaskTable(Vec<Task>);

impl Render for TaskTable {
    fn human(&self) -> String {
        let mut rows = vec![[
            String::from("ID"),
            String::from("STATE"),
            String::from("KIND"),
            String::from("ATTEMPT"),
            String::from("REFUSALS"),
            String::from("HOLDER"),
            String::from("CANDIDATE"),
            String::from("TITLE"),
        ]];
        for task in &self.0 {
            rows.push([
                task.id.to_string(),
                task.state.to_string(),
                task.kind.clone(),
                task.attempt.to_string(),
                task.refusals.to_string(),
                task.holder.clone().unwrap_or_else(|| String::from("-")),
                task.candidate
                    .map_or_else(|| String::from("-"), |candidate| candidate.to_string()),
                task.title.clone(),
            ]);
        }
        table(&rows)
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
        ];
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

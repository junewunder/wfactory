use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use serde::Serialize;
use tracker::{Claim, Task, TaskId, Tracker, Transition, Wait};

use crate::cli::Command;
use crate::output::{Output, Render};

pub const DATABASE_FILE: &str = "state.db";

pub fn execute(
    command: &Command,
    state_dir: &Path,
    now: Timestamp,
    out: Output,
) -> anyhow::Result<()> {
    match command {
        Command::Machines => out.show(&Diagrams(
            machines::diagrams()
                .into_iter()
                .map(|(name, mermaid)| Diagram { name, mermaid })
                .collect(),
        )),
        Command::StateDir => out.show(&StateDir {
            state_dir: state_dir.to_path_buf(),
        }),
        Command::Add { title, body } => {
            let id = open(state_dir)?.add(title, body, now)?;
            out.show(&Added {
                id,
                title: title.clone(),
            })
        }
        Command::List { state } => out.show(&TaskTable(open(state_dir)?.list(*state)?)),
        Command::Show { id } => {
            let (task, transitions) = open(state_dir)?.show(TaskId(*id))?;
            out.show(&Shown { task, transitions })
        }
        Command::Claim { holder, ttl } => match open(state_dir)?.claim(holder, *ttl, now)? {
            Ok(claim) => out.show(&Claimed(claim)),
            Err(wait) => out.show(&Waiting { wait }),
        },
        Command::Renew { id, attempt, ttl } => out.show(&Moved(open(state_dir)?.renew(
            TaskId(*id),
            *attempt,
            *ttl,
            now,
        )?)),
        Command::Finish { id, attempt, note } => out.show(&Moved(open(state_dir)?.finish(
            TaskId(*id),
            *attempt,
            note,
            now,
        )?)),
        Command::Release {
            id,
            attempt,
            reason,
        } => out.show(&Moved(open(state_dir)?.release(
            TaskId(*id),
            *attempt,
            reason,
            now,
        )?)),
        Command::Escalate {
            id,
            attempt,
            reason,
        } => out.show(&Moved(open(state_dir)?.escalate(
            TaskId(*id),
            *attempt,
            reason,
            now,
        )?)),
        Command::Requeue { id, note } => {
            out.show(&Moved(open(state_dir)?.requeue(TaskId(*id), note, now)?))
        }
        Command::Park { id, note } => {
            out.show(&Moved(open(state_dir)?.park(TaskId(*id), note, now)?))
        }
        Command::Unpark { id, note } => {
            out.show(&Moved(open(state_dir)?.unpark(TaskId(*id), note, now)?))
        }
        Command::Drop { id, note } => out.show(&Moved(open(state_dir)?.drop_task(
            TaskId(*id),
            note,
            now,
        )?)),
    }
}

fn open(state_dir: &Path) -> anyhow::Result<Tracker> {
    let path = state_dir.join(DATABASE_FILE);
    Tracker::open(&path).with_context(|| format!("cannot open the tracker at {}", path.display()))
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
            String::from("ATTEMPT"),
            String::from("HOLDER"),
            String::from("TITLE"),
        ]];
        for task in &self.0 {
            rows.push([
                task.id.to_string(),
                task.state.to_string(),
                task.attempt.to_string(),
                task.holder.clone().unwrap_or_else(|| String::from("-")),
                task.title.clone(),
            ]);
        }
        table(&rows)
    }
}

fn table<const N: usize>(rows: &[[String; N]]) -> String {
    let mut widths = [0usize; N];
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    rows.iter()
        .map(|row| {
            let cells: Vec<String> = row
                .iter()
                .zip(widths)
                .enumerate()
                .map(|(column, (cell, width))| {
                    if column + 1 == N {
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
    line
}

#[derive(Debug, Serialize)]
struct Shown {
    task: Task,
    transitions: Vec<Transition>,
}

impl Render for Shown {
    fn human(&self) -> String {
        let mut lines = vec![
            describe(&self.task),
            format!("title: {}", self.task.title),
            format!("created: {}", self.task.created_at),
        ];
        if !self.task.body.is_empty() {
            lines.push(String::new());
            lines.push(self.task.body.clone());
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

use std::path::PathBuf;

use jiff::Timestamp;
use machines::planned_command::State;
use serde::Serialize;
use store::Store;
use tracker::{PlannedCommand, PlannedCommands};

use crate::up::{because, local_time, planned_output};

const LAST_LINES: usize = 5;

#[derive(Debug, Serialize)]
pub struct WentWrong {
    #[serde(flatten)]
    pub command: PlannedCommand,
    pub output: Option<PathBuf>,
    pub last_lines: Vec<String>,
}

impl WentWrong {
    pub(super) fn says(&self) -> String {
        let command = &self.command;
        let what = match command.state {
            State::Missed => format!("was to run at {} and was missed", local_time(command.at)),
            _ => match command.ended_at {
                Some(ended_at) => format!("failed at {}", local_time(ended_at)),
                None => String::from("failed"),
            },
        };
        format!(
            "planned command {} ({}) {what}{}",
            command.id,
            lane::shell_join(&command.words),
            because(command)
        )
    }

    pub(super) fn human(&self) -> String {
        let mut text = format!("  {}\n", self.says());
        for line in &self.last_lines {
            text.push_str(&format!("    | {line}\n"));
        }
        if let Some(output) = &self.output {
            text.push_str(&format!("    its whole output: {}\n", output.display()));
        }
        text.push_str(&format!(
            "    plan it again with at, or dismiss it with at dismiss {}\n",
            self.command.id
        ));
        text
    }
}

pub(super) fn went_wrong(store: &mut Store) -> anyhow::Result<Vec<WentWrong>> {
    let state_dir = store.state_dir().to_path_buf();
    Ok(PlannedCommands::new(store)
        .all()?
        .into_iter()
        .filter(|command| command.state.needs_the_operator())
        .map(|command| {
            let output = planned_output(&state_dir, command.id);
            let tail = lane::output_tail(&output)
                .unwrap_or_else(|error| format!("its output cannot be read: {error}"));
            WentWrong {
                command,
                last_lines: last_lines(&tail),
                output: output.exists().then_some(output),
            }
        })
        .collect())
}

fn last_lines(tail: &str) -> Vec<String> {
    let lines: Vec<&str> = tail
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .collect();
    lines[lines.len().saturating_sub(LAST_LINES)..]
        .iter()
        .map(|line| (*line).to_owned())
        .collect()
}

pub(super) fn not_ended(store: &mut Store) -> anyhow::Result<Vec<PlannedCommand>> {
    let mut commands = PlannedCommands::new(store).all()?;
    commands.retain(|command| !command.state.has_ended());
    commands.sort_by_key(|command| (command.at, command.id));
    Ok(commands)
}

pub(super) fn stands(command: &PlannedCommand, now: Timestamp) -> String {
    let at = local_time(command.at);
    let when = match command.state {
        State::Running => format!("runs now, planned for {at}"),
        _ if command.at <= now => format!("was to run at {at} and has not started yet"),
        _ => format!("runs at {at}"),
    };
    format!(
        "{} ({}) {when}",
        command.id,
        lane::shell_join(&command.words)
    )
}

pub(super) fn to_come(text: &mut String, commands: &[PlannedCommand], now: Timestamp) {
    if commands.is_empty() {
        return;
    }
    text.push_str("planned commands:\n");
    for command in commands {
        text.push_str(&format!("  {}\n", stands(command, now)));
    }
}

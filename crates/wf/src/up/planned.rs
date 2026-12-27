use std::path::{Path, PathBuf};

use jiff::Timestamp;
use machines::planned_command::{Event, State};
use os::{Lingering, Observed, Os};
use serde::Serialize;
use store::Store;
use tracker::{PlannedCommand, PlannedCommands, SettledCommand};

use super::sign_ins::local_time;
use crate::output::Render;

pub const PLANNED_OUTPUT_DIR: &str = "planned";

pub fn planned_output(state_dir: &Path, id: i64) -> PathBuf {
    state_dir.join(PLANNED_OUTPUT_DIR).join(format!("{id}.out"))
}

#[derive(Debug, Serialize)]
pub struct PlannedLine {
    #[serde(flatten)]
    pub command: PlannedCommand,
    pub assumed: Vec<String>,
    pub in_place_of: Vec<i64>,
    pub output: PathBuf,
    pub lingering: Lingering,
}

impl Render for PlannedLine {
    fn human(&self) -> String {
        let command = &self.command;
        let mut text = format!(
            "planned command {}: {} runs at {}\nits output goes to {}",
            command.id,
            lane::shell_join(&command.words),
            local_time(command.at),
            self.output.display()
        );
        for assumed in &self.assumed {
            text.push_str(&format!("\nassumed: {assumed}"));
        }
        for settled in &self.in_place_of {
            text.push_str(&format!(
                "\nplanned command {settled} no longer waits on you, as this plans it again"
            ));
        }
        match &self.lingering {
            Lingering::On => {}
            Lingering::Off => text.push_str("\nwarning: lingering is off for this user, so it does not run while you are logged out: loginctl enable-linger turns it on"),
            Lingering::Unknown { why } => text.push_str(&format!("\nwarning: whether it runs while you are logged out is unknown, since wf cannot read whether lingering is on ({why}): if it is off, loginctl enable-linger turns it on")),
        }
        text
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct PlannedMoved(pub PlannedCommand);

impl Render for PlannedMoved {
    fn human(&self) -> String {
        let command = &self.0;
        format!(
            "planned command {} ({}) is {}{}",
            command.id,
            lane::shell_join(&command.words),
            command.state,
            match &command.settled {
                Some(settled) => settled_as(settled),
                None => because(command),
            }
        )
    }
}

fn settled_as(settled: &SettledCommand) -> String {
    let why = match settled.why.trim() {
        "" => String::new(),
        why => format!(": {}", one_line(why)),
    };
    format!(" by {}{why}", tracker::actor_in_words(&settled.by))
}

pub fn because(command: &PlannedCommand) -> String {
    command
        .ended_because
        .as_deref()
        .filter(|why| !why.is_empty())
        .map(|why| format!(": {}", one_line(why)))
        .unwrap_or_default()
}

fn one_line(text: &str) -> String {
    text.replace('\n', " ⏎ ")
}

#[derive(Debug, Serialize)]
pub struct ListedCommand {
    #[serde(flatten)]
    pub command: PlannedCommand,
    pub output: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct PlannedTable(pub Vec<ListedCommand>);

impl Render for PlannedTable {
    fn human(&self) -> String {
        if self.0.is_empty() {
            return String::from("no command is planned");
        }
        let mut rows = vec![["ID", "AT", "STATE", "BY", "COMMAND", "WHY"].map(String::from)];
        rows.extend(self.0.iter().map(|ListedCommand { command, .. }| {
            [
                command.id.to_string(),
                local_time(command.at),
                command.state.to_string(),
                command.planned_by.clone(),
                lane::shell_join(&command.words),
                one_line(&command.why),
            ]
        }));
        let ends = self
            .0
            .iter()
            .filter_map(|ListedCommand { command, output }| {
                let ended_at = command.ended_at?;
                let ended_by = match (command.state, &command.ended_by) {
                    (State::Cancelled, Some(by)) => format!(" by {}", tracker::actor_in_words(by)),
                    _ => String::new(),
                };
                let output = output
                    .as_ref()
                    .map(|output| format!("; output: {}", output.display()))
                    .unwrap_or_default();
                let settled = command
                    .settled
                    .as_ref()
                    .map(|settled| {
                        format!(
                            "; {} at {}{}",
                            command.state,
                            local_time(settled.at),
                            settled_as(settled)
                        )
                    })
                    .unwrap_or_default();
                let ended = match &command.settled {
                    Some(_) => String::from("ended"),
                    None => command.state.to_string(),
                };
                Some(format!(
                    "\n{} {ended} at {}{ended_by}{}{output}{settled}",
                    command.id,
                    local_time(ended_at),
                    because(command)
                ))
            });
        let table = crate::commands::table(&rows);
        format!("{}{}", table.trim_end(), ends.collect::<String>())
    }
}

pub fn forget_planned(os: &dyn Os, store: &Store, id: i64) {
    let removed = super::planned_command_name(store, id)
        .map_err(anyhow::Error::from)
        .and_then(|name| Ok(os.remove_timer(&name)?));
    if let Err(error) = removed {
        tracing::warn!(name: "at.timer_left", id, why = format!("{error:#}"), "at.timer_left: it finds its command ended and runs nothing");
    }
}

pub fn settle_planned(os: &dyn Os, store: &mut Store, now: Timestamp) -> anyhow::Result<()> {
    for command in PlannedCommands::new(store).all()? {
        if let Some((event, why)) = what_became_of(os, store, &command, now)? {
            let ended = PlannedCommands::new(store).end(command.id, event, &why, now)?;
            if ended.is_some() {
                forget_planned(os, store, command.id);
            }
        }
    }
    Ok(())
}

pub fn settle_planned_or_warn(os: &dyn Os, store: &mut Store, now: Timestamp) {
    if let Err(error) = settle_planned(os, store, now) {
        tracing::warn!(name: "at.not_settled", why = format!("{error:#}"), "at.not_settled: a planned command whose process is gone may still be shown as planned or running");
    }
}

fn what_became_of(
    os: &dyn Os,
    store: &Store,
    command: &PlannedCommand,
    now: Timestamp,
) -> anyhow::Result<Option<(Event, String)>> {
    let due = command.state == State::Planned && now >= command.at;
    if !due && command.state != State::Running {
        return Ok(None);
    }
    let name = super::planned_command_name(store, command.id)?;
    Ok(match (command.state, os.observe(&name)) {
        (_, Observed::Unknown { .. } | Observed::Starting | Observed::Running { .. }) => None,
        (State::Running, _) => Some((
            Event::CutOff,
            String::from("its process ended without saying how it went, as when the machine stops"),
        )),
        (_, Observed::Ended(_)) => Some((
            Event::CannotStart,
            String::from("the factory's command did not get as far as starting it"),
        )),
        (_, Observed::Absent | Observed::NotStarted) if command.is_too_late(now) => Some((
            Event::TooLate,
            tracker::too_late(command, tracker::NotRun::NothingStartedIt, now),
        )),
        _ => None,
    })
}

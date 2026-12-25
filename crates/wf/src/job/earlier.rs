use std::cmp::Reverse;
use std::collections::HashMap;

use jiff::{SignedDuration, Timestamp};
use jobs::{CountedAt, Ended, Job, JobId, Jobs, bytes_in_words};
use serde::Serialize;

use super::listed::start_of;
use super::running_for::RunningFor;
use crate::commands::table;
use crate::output::Render;
use crate::room::since_in_words;
use crate::up::local_time;

pub const RUNS_SHOWN: usize = 10;
pub const COMMANDS_SHOWN: usize = 20;
const ENDING_CHARS: usize = 40;
const COMMAND_CHARS: usize = 160;
const KILLED: &str = "at least: the run was killed because memory ran out, at its cap if it had one, so its real need is higher";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
struct Peak {
    bytes: u64,
    real_need_is_higher: bool,
}

impl Peak {
    fn in_words(self) -> String {
        let bytes = bytes_in_words(self.bytes);
        if self.real_need_is_higher {
            format!("at least {bytes}")
        } else {
            bytes
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
struct Peaks {
    peak: Option<Peak>,
    peak_with_files: Option<Peak>,
}

impl Peaks {
    fn of(job: &Job) -> Peaks {
        let Some(ending) = &job.ending else {
            return Peaks::default();
        };
        let marked = |bytes: u64| Peak {
            bytes,
            real_need_is_higher: ran_out_of_memory(job),
        };
        Peaks {
            peak: ending.memory_held_peak.map(marked),
            peak_with_files: ending.memory_peak.map(marked),
        }
    }

    fn highest(self, other: Peaks) -> Peaks {
        Peaks {
            peak: self.peak.max(other.peak),
            peak_with_files: self.peak_with_files.max(other.peak_with_files),
        }
    }

    fn cells(self) -> [String; 2] {
        [self.peak, self.peak_with_files]
            .map(|peak| peak.map_or_else(|| String::from("-"), Peak::in_words))
    }

    fn are_marked(self) -> bool {
        [self.peak, self.peak_with_files]
            .into_iter()
            .flatten()
            .any(|peak| peak.real_need_is_higher)
    }
}

fn ran_out_of_memory(job: &Job) -> bool {
    job.ending
        .as_ref()
        .is_some_and(|ending| ending.ended == Ended::OutOfMemory)
}

fn ran_for(
    jobs: &Jobs<'_>,
    job: &Job,
    now: Timestamp,
) -> Result<Option<SignedDuration>, jobs::Error> {
    let Some(ended_at) = job.ended_at else {
        return Ok(None);
    };
    let waited = jobs.waited_for_folders(job.id, now)?;
    let since_launch = ended_at.duration_since(job.launched_at);
    Ok(Some((since_launch - waited).max(SignedDuration::ZERO)))
}

#[derive(Debug, Serialize)]
struct Run {
    #[serde(flatten)]
    job: Job,
    #[serde(skip_serializing_if = "Option::is_none")]
    ran_for: Option<SignedDuration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    running: Option<RunningFor>,
    #[serde(flatten)]
    peaks: Peaks,
}

impl Run {
    fn read(jobs: &Jobs<'_>, job: Job, now: Timestamp) -> anyhow::Result<Run> {
        Ok(Run {
            ran_for: ran_for(jobs, &job, now)?,
            running: RunningFor::of(jobs, &job, now)?,
            peaks: Peaks::of(&job),
            job,
        })
    }

    fn declared(&self) -> String {
        let need = self.job.spec.memory_needed.map(bytes_in_words);
        let cap = self
            .job
            .spec
            .memory_max
            .map(|cap| format!("cap {}", bytes_in_words(cap)));
        let declared: Vec<String> = need.into_iter().chain(cap).collect();
        if declared.is_empty() {
            String::from("-")
        } else {
            declared.join(", ")
        }
    }

    fn row(&self) -> [String; 7] {
        let ran_for = match (&self.running, self.ran_for) {
            (Some(running), _) => running.time_cell(),
            (None, Some(ran_for)) => since_in_words(ran_for),
            (None, None) => String::from("-"),
        };
        let [peak, with_files] = self.peaks.cells();
        [
            self.job.id.to_string(),
            local_time(self.job.launched_at),
            ran_for,
            self.job.ending.as_ref().map_or_else(
                || self.job.state.to_string(),
                |ending| start_of(&ending.ended.to_string(), ENDING_CHARS),
            ),
            peak,
            with_files,
            self.declared(),
        ]
    }
}

#[derive(Debug, Serialize)]
struct CommandRuns {
    command: Vec<String>,
    last_job: JobId,
    last_started: Timestamp,
    runs: usize,
    #[serde(flatten)]
    highest: Peaks,
    longest_good_run: Option<SignedDuration>,
}

impl CommandRuns {
    fn begun_by(latest: &Job) -> CommandRuns {
        CommandRuns {
            command: latest.spec.command.clone(),
            last_job: latest.id,
            last_started: latest.launched_at,
            runs: 0,
            highest: Peaks::default(),
            longest_good_run: None,
        }
    }

    fn add(&mut self, jobs: &Jobs<'_>, job: &Job, now: Timestamp) -> Result<(), jobs::Error> {
        self.runs += 1;
        self.highest = self.highest.highest(Peaks::of(job));
        if job.ending.as_ref().is_some_and(jobs::Ending::succeeded) {
            self.longest_good_run = self.longest_good_run.max(ran_for(jobs, job, now)?);
        }
        Ok(())
    }

    fn row(&self) -> [String; 7] {
        let [peak, with_files] = self.highest.cells();
        [
            self.last_job.to_string(),
            local_time(self.last_started),
            self.runs.to_string(),
            peak,
            with_files,
            self.longest_good_run
                .map_or_else(|| String::from("none"), since_in_words),
            start_of(&as_typed(&self.command), COMMAND_CHARS),
        ]
    }
}

fn as_typed(command: &[String]) -> String {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "-_./=:,+@%".contains(c);
    command
        .iter()
        .map(|word| {
            if !word.is_empty() && word.chars().all(is_plain) {
                word.clone()
            } else {
                format!("'{}'", word.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, Serialize)]
pub struct Earlier {
    command: Vec<String>,
    runs_in_all: usize,
    latest_runs: Vec<Run>,
    counted_at: Option<CountedAt>,
    commands_beginning_with_it: Vec<CommandRuns>,
}

impl Earlier {
    pub fn read(jobs: &Jobs<'_>, words: &[String], now: Timestamp) -> anyhow::Result<Earlier> {
        let (exact, longer): (Vec<Job>, Vec<Job>) = jobs
            .latest_first_beginning_with(words)?
            .into_iter()
            .partition(|job| job.spec.command == words);
        let counted_at = jobs.counted_at(words)?;
        let is_counted = |id: JobId| {
            counted_at
                .as_ref()
                .is_some_and(|counted| counted.looked_at.contains(&id))
        };
        let runs_in_all = exact.len();
        let latest_runs = exact
            .into_iter()
            .enumerate()
            .filter(|(place, job)| *place < RUNS_SHOWN || is_counted(job.id))
            .map(|(_, job)| Run::read(jobs, job, now))
            .collect::<anyhow::Result<_>>()?;
        let mut by_command: HashMap<&[String], CommandRuns> = HashMap::new();
        for job in &longer {
            by_command
                .entry(&job.spec.command)
                .or_insert_with(|| CommandRuns::begun_by(job))
                .add(jobs, job, now)?;
        }
        let mut commands: Vec<CommandRuns> = by_command.into_values().collect();
        commands.sort_by_key(|command| Reverse((command.last_started, command.last_job)));
        Ok(Earlier {
            command: words.to_vec(),
            runs_in_all,
            latest_runs,
            counted_at,
            commands_beginning_with_it: commands,
        })
    }

    fn counted_in_words(&self) -> String {
        let Some(CountedAt {
            expected,
            looked_at,
        }) = &self.counted_at
        else {
            return String::from(
                "job start --memory-needed would count it at the need it names, as no run of it that ended has a recorded peak",
            );
        };
        let mut text = format!(
            "job start --memory-needed would count it at {}, whatever need it names: {}",
            bytes_in_words(expected.size),
            expected.why()
        );
        text.push_str(&format!("\ntaken from {}", jobs_in_words(looked_at)));
        let killed: Vec<JobId> = self
            .latest_runs
            .iter()
            .filter(|run| looked_at.contains(&run.job.id) && ran_out_of_memory(&run.job))
            .map(|run| run.job.id)
            .collect();
        if !killed.is_empty() {
            text.push_str(&format!(
                "; {} ran out of memory, so the command may need more than that",
                jobs_in_words(&killed)
            ));
        }
        text
    }

    fn runs_in_words(&self) -> String {
        let mut rows = vec![
            [
                "JOB",
                "STARTED",
                "RAN FOR",
                "ENDING",
                "PEAK",
                "WITH FILES",
                "DECLARED",
            ]
            .map(String::from),
        ];
        rows.extend(self.latest_runs.iter().map(Run::row));
        let mut text = table(&rows);
        let left_out = self.runs_in_all - self.latest_runs.len();
        if left_out > 0 {
            let runs = if left_out == 1 { "run" } else { "runs" };
            text.push_str(&format!("\n{left_out} older {runs} left out"));
        }
        if self.latest_runs.iter().any(|run| run.peaks.are_marked()) {
            text.push_str(&format!("\n{KILLED}"));
        }
        text
    }

    fn commands_in_words(&self) -> String {
        let mut rows = vec![
            [
                "LAST JOB",
                "LAST STARTED",
                "RUNS",
                "HIGHEST PEAK",
                "WITH FILES",
                "LONGEST GOOD RUN",
                "COMMAND",
            ]
            .map(String::from),
        ];
        let commands = &self.commands_beginning_with_it;
        let shown = &commands[..commands.len().min(COMMANDS_SHOWN)];
        rows.extend(shown.iter().map(CommandRuns::row));
        let mut text = table(&rows);
        let left_out = commands.len() - shown.len();
        if left_out > 0 {
            let commands = if left_out == 1 { "command" } else { "commands" };
            text.push_str(&format!(
                "\n{left_out} more {commands} left out: give more of the first words, or --json for every one"
            ));
        }
        if shown.iter().any(|command| command.highest.are_marked()) {
            text.push_str(&format!("\n{KILLED}"));
        }
        text
    }
}

fn jobs_in_words(ids: &[JobId]) -> String {
    let word = if ids.len() == 1 { "job" } else { "jobs" };
    let ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
    format!("{word} {}", ids.join(", "))
}

impl Render for Earlier {
    fn human(&self) -> String {
        let command = start_of(&as_typed(&self.command), COMMAND_CHARS);
        let has_longer = !self.commands_beginning_with_it.is_empty();
        if self.latest_runs.is_empty() && !has_longer {
            return format!(
                "never ran: no job here ran {command}, or a command that begins with it"
            );
        }
        let mut parts = Vec::new();
        if self.latest_runs.is_empty() {
            parts.push(format!("no job here ran exactly {command}"));
        } else {
            parts.push(self.runs_in_words());
            parts.push(self.counted_in_words());
        }
        if has_longer {
            parts.push(format!(
                "commands that begin with {command}:\n{}",
                self.commands_in_words()
            ));
        }
        parts.join("\n\n")
    }
}

#[cfg(test)]
mod tests;

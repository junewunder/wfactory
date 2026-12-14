use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use jobs::{Job, JobId, Jobs, Policy, Request};
use machines::Machine;
use os::{JobName, Os, Systemd};
use serde::Serialize;
use store::Transition;

use crate::cli::JobCommand;
use crate::commands::{open_store, table};
use crate::output::{Output, Render};
use crate::room::{RoomShown, waiting_in_log};

pub const JOBS_DIR: &str = "jobs";
pub const OWNER_ACTOR: &str = "owner";
pub const PASSED_THROUGH: [&str; 3] = ["PATH", "HOME", lane::USAGE_FILE_ENV];

const WAIT_SUCCEEDED: u8 = 0;
const WAIT_ENDED_OTHERWISE: u8 = 1;
const WAIT_TIMED_OUT: u8 = 2;

pub fn execute(
    command: &JobCommand,
    state_dir: &Path,
    clock: &dyn Fn() -> Timestamp,
    memory_reserve: u64,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let now = clock();
    let os = Systemd::new();
    let mut store = open_store(state_dir, now)?;
    let policy = Policy {
        memory_reserve,
        machine_file: Some(jobs::machine_file()),
        ..Policy::default()
    };
    let mut jobs = Jobs::new(&mut store, &os).with_policy(policy);
    match command {
        JobCommand::Start {
            dir,
            env,
            memory_max,
            memory_needed,
            slots,
            stop_timeout,
            command,
        } => {
            let output_dir = state_dir.join(JOBS_DIR);
            std::fs::create_dir_all(&output_dir)
                .with_context(|| format!("cannot create {}", output_dir.display()))?;
            let dir = match dir {
                Some(dir) => std::path::absolute(dir)
                    .with_context(|| format!("cannot resolve {}", dir.display()))?,
                None => std::env::current_dir().context("cannot read the current directory")?,
            };
            let request = Request {
                sandbox: None,
                command: command.clone(),
                dir,
                env: job_env(env),
                output_dir,
                memory_max: *memory_max,
                memory_needed: *memory_needed,
                slots: slots.clone(),
                stop_timeout: stop_timeout.unsigned_abs(),
                time_limit: None,
                tag: None,
            };
            let job = jobs.launch(&request, OWNER_ACTOR, now)?;
            out.show(&Launched {
                id: job.id,
                name: job.name.clone(),
                state: job.state.to_string(),
                output: job.spec.output.clone(),
            })?;
            Ok(ExitCode::SUCCESS)
        }
        JobCommand::List { state } => {
            out.show(&JobTable(jobs.list(*state)?))?;
            Ok(ExitCode::SUCCESS)
        }
        JobCommand::Show { id } => {
            let (job, transitions) = jobs.show(JobId(*id))?;
            out.show(&Shown { job, transitions })?;
            Ok(ExitCode::SUCCESS)
        }
        JobCommand::Stop { id, note } => {
            out.show(&Moved(jobs.stop(JobId(*id), OWNER_ACTOR, note, now)?))?;
            Ok(ExitCode::SUCCESS)
        }
        JobCommand::Observe { id: Some(id) } => {
            out.show(&Moved(jobs.observe(JobId(*id), now)?))?;
            Ok(ExitCode::SUCCESS)
        }
        JobCommand::Observe { id: None } => {
            out.show(&JobTable(jobs.observe_all(now)?))?;
            Ok(ExitCode::SUCCESS)
        }
        JobCommand::Wait { id, timeout, poll } => {
            wait(&mut jobs, JobId(*id), *timeout, *poll, clock, out)
        }
        JobCommand::Sweep => {
            out.show(&Swept(jobs.sweep()?))?;
            Ok(ExitCode::SUCCESS)
        }
        JobCommand::Room => {
            let room = jobs.room(now)?;
            out.show(&RoomShown::new(
                room,
                os.cores(),
                waiting_in_log(state_dir, now),
                now,
            ))?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

pub fn job_env(given: &[(String, String)]) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = PASSED_THROUGH
        .iter()
        .filter_map(|key| {
            std::env::var(key)
                .ok()
                .map(|value| ((*key).to_owned(), value))
        })
        .collect();
    env.extend(given.iter().cloned());
    env
}

fn wait(
    jobs: &mut Jobs<'_>,
    id: JobId,
    timeout: Option<SignedDuration>,
    poll: SignedDuration,
    clock: &dyn Fn() -> Timestamp,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let started = clock();
    loop {
        let job = jobs.observe(id, clock())?;
        if job.state.is_final() {
            let code = match &job.ending {
                Some(ending) if ending.succeeded() => WAIT_SUCCEEDED,
                _ => WAIT_ENDED_OTHERWISE,
            };
            out.show(&Waited {
                job,
                still_running_after: None,
            })?;
            return Ok(ExitCode::from(code));
        }
        if let Some(timeout) = timeout
            && clock().duration_since(started) >= timeout
        {
            out.show(&Waited {
                job,
                still_running_after: Some(timeout),
            })?;
            return Ok(ExitCode::from(WAIT_TIMED_OUT));
        }
        std::thread::sleep(poll.unsigned_abs());
    }
}

#[derive(Debug, Serialize)]
struct Launched {
    id: JobId,
    name: JobName,
    state: String,
    output: PathBuf,
}

impl Render for Launched {
    fn human(&self) -> String {
        format!(
            "started job {} as {}\noutput: {}",
            self.id,
            self.name,
            self.output.display()
        )
    }
}

fn describe(job: &Job) -> String {
    let mut line = format!("job {} ({}): {}", job.id, job.name, job.state);
    if let Some(ending) = &job.ending {
        line.push_str(&format!(", {}", ending.ended));
    }
    line
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Moved(Job);

impl Render for Moved {
    fn human(&self) -> String {
        describe(&self.0)
    }
}

#[derive(Debug, Serialize)]
struct Waited {
    job: Job,
    #[serde(skip_serializing_if = "Option::is_none")]
    still_running_after: Option<SignedDuration>,
}

impl Render for Waited {
    fn human(&self) -> String {
        match self.still_running_after {
            None => describe(&self.job),
            Some(after) => format!(
                "job {} ({}) is still {} after {after:#}",
                self.job.id, self.job.name, self.job.state
            ),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct JobTable(Vec<Job>);

impl Render for JobTable {
    fn human(&self) -> String {
        let mut rows = vec![[
            String::from("ID"),
            String::from("STATE"),
            String::from("NAME"),
            String::from("ENDING"),
            String::from("COMMAND"),
        ]];
        for job in &self.0 {
            rows.push([
                job.id.to_string(),
                job.state.to_string(),
                job.name.to_string(),
                job.ending
                    .as_ref()
                    .map_or_else(|| String::from("-"), |ending| ending.ended.to_string()),
                job.spec.command.join(" "),
            ]);
        }
        table(&rows)
    }
}

#[derive(Debug, Serialize)]
struct Shown {
    job: Job,
    transitions: Vec<Transition>,
}

impl Render for Shown {
    fn human(&self) -> String {
        let job = &self.job;
        let mut lines = vec![
            describe(job),
            format!("command: {}", job.spec.command.join(" ")),
            format!("dir: {}", job.spec.dir.display()),
            format!("output: {}", job.spec.output.display()),
            format!("launched: {}", job.launched_at),
        ];
        if let Some(ended_at) = job.ended_at {
            lines.push(format!("ended: {ended_at}"));
        }
        if let Some(ending) = &job.ending {
            let mut usage = Vec::new();
            if let Some(peak) = ending.memory_peak {
                usage.push(format!("memory peak {peak} bytes"));
            }
            if let Some(cpu) = ending.cpu_ns {
                usage.push(format!(
                    "cpu {:#}",
                    SignedDuration::from_nanos(cpu_nanos(cpu))
                ));
            }
            if !usage.is_empty() {
                lines.push(format!("used: {}", usage.join(", ")));
            }
        }
        lines.push(String::new());
        let mut rows = vec![[
            String::from("AT"),
            String::from("ACTOR"),
            String::from("TRANSITION"),
            String::from("NOTE"),
        ]];
        for transition in &self.transitions {
            rows.push([
                transition.at.to_string(),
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

fn cpu_nanos(cpu: u64) -> i64 {
    i64::try_from(cpu).unwrap_or(i64::MAX)
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Swept(Vec<JobName>);

impl Render for Swept {
    fn human(&self) -> String {
        if self.0.is_empty() {
            String::from("nothing to sweep")
        } else {
            self.0
                .iter()
                .map(|name| format!("swept {name}"))
                .collect::<Vec<_>>()
                .join("\n")
        }
    }
}

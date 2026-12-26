use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use jobs::{Job, JobId, Jobs, Request, TakesSlots};
use machines::Machine;
use os::{HeldFor, JobName, Process, Processes, Ps};
use serde::Serialize;

use super::{
    OWNER_ACTOR, WhenNoRoom, describe, ended_by_signal, job_env, jobs_dir_in, started,
    wait_for_the_first,
};
use crate::cli::SlotHoldArgs;
use crate::hook::App;
use crate::output::{Output, Render};

pub const HOLD_FOR_PROCESS: &str = "hold-for-process";
pub const DEFAULT_HOLD: &str = "1h";
const LOOKS_AGAIN_AFTER: std::time::Duration = std::time::Duration::from_secs(1);
const STOP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const RELEASED_WITHIN: SignedDuration = SignedDuration::from_secs(20);
const RELEASED: &str = "released";

pub fn hold_while_it_runs(process: u32, since: Timestamp) {
    let ps = Ps::default();
    loop {
        match ps.process(process) {
            Ok(Some(listed)) if listed.has_run_since(since) => {
                if let Some(holder) = Process::running(process) {
                    while holder.still_runs() {
                        std::thread::sleep(LOOKS_AGAIN_AFTER);
                    }
                    return;
                }
            }
            Ok(_) => return,
            Err(_) => {}
        }
        std::thread::sleep(LOOKS_AGAIN_AFTER);
    }
}

fn holder(named: Option<u32>) -> anyhow::Result<(u32, String)> {
    let process = match named {
        Some(process) => process,
        None => {
            App::process_running_this_command()
                .context(
                    "no agent app that runs this shell was found, so nothing would end the hold with it: name the process that holds the slot with --process PID",
                )?
                .pid
        }
    };
    let listed = Ps::default()
        .process(process)?
        .filter(|listed| !listed.ended)
        .with_context(|| {
            format!("no process {process} runs, so it can hold nothing: name one that does")
        })?;
    let program = listed.command.split_whitespace().next().unwrap_or_default();
    let name = Path::new(program).file_name().map(Path::new);
    let name = name.map_or_else(|| program.to_owned(), |name| name.display().to_string());
    Ok((process, name))
}

pub(super) fn hold(
    asked: &SlotHoldArgs,
    jobs: Jobs<'_>,
    state_dir: &Path,
    clock: &dyn Fn() -> Timestamp,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let now = clock();
    let (process, program) = holder(asked.process)?;
    let since = now.as_millisecond().to_string();
    let state_dir = std::path::absolute(state_dir)
        .with_context(|| format!("cannot resolve {}", state_dir.display()))?;
    let command = vec![
        os::executable()?.display().to_string(),
        String::from("--quiet"),
        String::from("--state-dir"),
        state_dir.display().to_string(),
        HOLD_FOR_PROCESS.to_owned(),
        process.to_string(),
        since,
    ];
    let request = Request {
        merge_check: false,
        sandbox: None,
        command,
        output_dir: jobs_dir_in(&state_dir)?,
        dir: state_dir,
        env: job_env(&[]),
        memory_max: None,
        memory_needed: None,
        slots: vec![asked.slot.clone()],
        stop_timeout: STOP_TIMEOUT,
        time_limit: Some(asked.at_most),
        tag: None,
    };
    let held_for = HeldFor {
        pid: process,
        program,
        why: asked.why.clone(),
    };
    let mut jobs = jobs.taking_slots(TakesSlots::Holding(held_for.clone()));
    let when_no_room = WhenNoRoom {
        wait: asked.wait,
        poll: asked.poll,
    };
    let job = match started(&mut jobs, &request, when_no_room, clock)? {
        Ok(job) => job,
        Err(signal) => return Ok(ended_by_signal(signal)),
    };
    if job.state.is_final() {
        anyhow::bail!("nothing is held: {}", describe(&job));
    }
    out.show(&Held {
        id: job.id,
        name: job.name,
        slot: asked.slot.clone(),
        held_for,
        until: job.launched_at.checked_add(asked.at_most)?,
        output: job.spec.output,
    })?;
    Ok(ExitCode::SUCCESS)
}

fn holds_of_this_session(jobs: &mut Jobs<'_>, now: Timestamp) -> anyhow::Result<Vec<Job>> {
    let app = App::process_running_this_command().context(
        "no agent app that runs this shell was found, so its hold cannot be told: name the hold with the id that job hold printed",
    )?;
    let mut standing = Vec::new();
    for job in jobs.list(None)? {
        let is_ours = job.hold().is_ok_and(|held_for| held_for.pid == app.pid);
        if is_ours && !job.state.is_final() {
            let job = jobs.observe(job.id, now)?;
            if !job.state.is_final() {
                standing.push(job);
            }
        }
    }
    Ok(standing)
}

pub(super) fn release(
    named: Option<i64>,
    jobs: &mut Jobs<'_>,
    clock: &dyn Fn() -> Timestamp,
    poll: SignedDuration,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let now = clock();
    let hold = match named {
        Some(id) => {
            let (job, _) = jobs.show(JobId(id))?;
            job.hold()?;
            jobs.observe(job.id, now)?
        }
        None => {
            let mut standing = holds_of_this_session(jobs, now)?;
            match (standing.pop(), standing.as_slice()) {
                (Some(only), []) => only,
                (None, _) => {
                    anyhow::bail!("this session holds no slot, so there is none to release")
                }
                (Some(last), others) => {
                    let ids: Vec<String> = others
                        .iter()
                        .chain([&last])
                        .map(|job| format!("{} ({})", job.id, job.spec.slots.join(", ")))
                        .collect();
                    anyhow::bail!(
                        "this session has several holds: name the one to release, of {}",
                        ids.join(", ")
                    );
                }
            }
        }
    };
    if !hold.state.is_final() {
        jobs.stop_within_reach(hold.id, OWNER_ACTOR, RELEASED, now)?;
    }
    let ids = [hold.id].into();
    let waited = wait_for_the_first(jobs, &ids, Some(RELEASED_WITHIN), poll, clock)?;
    let Some(ended) = waited.ended.into_iter().next() else {
        anyhow::bail!(
            "the hold {} was asked to end and still stands after {RELEASED_WITHIN:#}: follow it with job wait {}",
            hold.id,
            hold.id
        );
    };
    out.show(&Released {
        id: ended.id,
        slots: ended.spec.slots.clone(),
        over_before: hold.state.is_final(),
        how: describe(&ended),
    })?;
    Ok(ExitCode::SUCCESS)
}

#[derive(Debug, Serialize)]
struct Held {
    id: JobId,
    name: JobName,
    slot: String,
    held_for: HeldFor,
    until: Timestamp,
    output: PathBuf,
}

impl Render for Held {
    fn human(&self) -> String {
        let id = self.id;
        format!(
            "job {id} ({}) holds {} until it is released, process {} ({}) ends, or {} at the latest\nstart a job inside it: job start --inside {id} -- COMMAND\nend it: job release {id}",
            self.name,
            self.slot,
            self.held_for.pid,
            self.held_for.program,
            self.until.strftime("%Y-%m-%d %H:%M:%S UTC")
        )
    }
}

#[derive(Debug, Serialize)]
struct Released {
    id: JobId,
    slots: Vec<String>,
    over_before: bool,
    how: String,
}

impl Render for Released {
    fn human(&self) -> String {
        let slots = self.slots.join(", ");
        if self.over_before {
            format!("the hold on {slots} was over already: {}", self.how)
        } else {
            format!("released {slots}: {}", self.how)
        }
    }
}

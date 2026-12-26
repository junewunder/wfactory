use std::collections::BTreeMap;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, RecvTimeoutError};

use jiff::{SignedDuration, Timestamp};
use jobs::{Ended, Job, JobId, Jobs, Request, bytes_in_words};
use machines::Machine;
use machines::job::State;
use os::{FoundProgram, JobName, Memory};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::job::{Asking, EndedJob, ended_by_signal, start_when_room};
use crate::output::{Output, Render};

pub const FIRST_RUN_NEED: u64 = 4 << 30;
const FIRST_RUN_SHARE_OF_THE_MACHINE: u64 = 4;
pub const PATIENCE: SignedDuration = SignedDuration::from_hours(8);
pub const POLL: SignedDuration = SignedDuration::from_millis(500);

pub const NOT_RUN_EXIT: u8 = 126;
const PROGRAM_NOT_FOUND_EXIT: u8 = 127;
const SIGNALED_EXIT: u8 = 128;
pub const OUT_OF_MEMORY_EXIT: u8 = SIGNALED_EXIT + 9;
pub const STOPPED_EXIT: u8 = SIGNALED_EXIT + 15;

const TAG_DIGEST_BYTES: usize = 8;

#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("job run has no exit code of the command to give")]
pub struct NotRun;

pub fn first_run_need(machine: &Memory) -> u64 {
    machine.known().map_or(FIRST_RUN_NEED, |total| {
        FIRST_RUN_NEED.min(total / FIRST_RUN_SHARE_OF_THE_MACHINE)
    })
}

pub(crate) fn tag_of_every_run(command: &[String], dir: &Path) -> String {
    let mut hasher = Sha256::new();
    let words = command.iter().map(String::as_bytes);
    for part in std::iter::once(dir.as_os_str().as_bytes()).chain(words) {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part);
    }
    let digest: String = hasher
        .finalize()
        .iter()
        .take(TAG_DIGEST_BYTES)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{}{digest}.", lane::JOB_RUN_TAG)
}

pub struct Asked<'a> {
    pub command: &'a [String],
    pub dir: PathBuf,
    pub env: BTreeMap<String, String>,
    pub output_dir: PathBuf,
    pub first_run_need: u64,
    pub room_poll: SignedDuration,
    pub poll: SignedDuration,
    pub ended_by: &'a Receiver<i32>,
    pub clock: &'a dyn Fn() -> Timestamp,
}

struct UnderWay {
    job: Job,
    joined: bool,
}

impl Asked<'_> {
    pub fn run(&self, jobs: &mut Jobs<'_>, out: Output) -> anyhow::Result<ExitCode> {
        let UnderWay { mut job, joined } = match self.start_or_join(jobs)? {
            Ok(under_way) => under_way,
            Err(signal) => return Ok(ended_by_signal(signal)),
        };
        out.show(&Began {
            id: job.id,
            name: job.name.clone(),
            output: job.spec.output.clone(),
            joined,
        })?;
        while !job.state.is_final() {
            jobs.refuse_one_under_another_runner(&job)?;
            match self.ended_by.recv_timeout(self.poll.unsigned_abs()) {
                Err(RecvTimeoutError::Timeout) => {}
                Ok(signal) => {
                    jobs.stop_following(job.id);
                    out.show(&RunsOn {
                        still_running: job.id,
                        signal,
                    })?;
                    return Ok(ended_by_signal(signal));
                }
                Err(RecvTimeoutError::Disconnected) => anyhow::bail!(
                    "the watch for signals that end a wait stopped, and job {} runs on",
                    job.id
                ),
            }
            job = jobs.observe(job.id, (self.clock)())?;
        }
        let gave = Gave::read(jobs, &job)?;
        out.show(&RanToItsEnd {
            ended: EndedJob::read(jobs.store(), job)?,
            exit_code: gave.exit_code,
            why: gave.why,
        })?;
        Ok(ExitCode::from(gave.exit_code))
    }

    fn start_or_join(&self, jobs: &mut Jobs<'_>) -> anyhow::Result<Result<UnderWay, i32>> {
        let every_run = tag_of_every_run(self.command, &self.dir);
        loop {
            let mut last_run = 0;
            for job in jobs.tagged_from(&every_run)? {
                let run = job
                    .tag
                    .as_deref()
                    .and_then(|tag| tag.strip_prefix(&every_run)?.parse::<u64>().ok());
                last_run = last_run.max(run.unwrap_or(0));
                if job.state.is_final() {
                    continue;
                }
                let job = jobs.observe(job.id, (self.clock)())?;
                if !job.state.is_final() && job.state != State::Stopping {
                    return Ok(Ok(UnderWay { job, joined: true }));
                }
            }
            let request = Request {
                command: self.command.to_vec(),
                dir: self.dir.clone(),
                env: self.env.clone(),
                output_dir: self.output_dir.clone(),
                memory_max: None,
                memory_needed: Some(self.first_run_need),
                slots: Vec::new(),
                merge_check: false,
                stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
                time_limit: None,
                tag: Some(format!("{every_run}{}", last_run + 1)),
                sandbox: None,
            };
            let asking = Asking {
                patience: PATIENCE,
                poll: self.room_poll,
                ended_by: self.ended_by,
                before_each_try: &|| {},
            };
            match start_when_room(jobs, &request, &asking, (self.clock)(), self.clock) {
                Ok(started) => return Ok(started.map(|job| UnderWay { job, joined: false })),
                Err(error)
                    if matches!(error.downcast_ref(), Some(jobs::Error::TagTaken { .. })) => {}
                Err(error) => return Err(error),
            }
        }
    }
}

struct Gave {
    exit_code: u8,
    why: Option<String>,
}

impl Gave {
    fn read(jobs: &Jobs<'_>, job: &Job) -> Result<Gave, jobs::Error> {
        let id = job.id;
        let gave = |exit_code: u8, why: String| Gave {
            exit_code,
            why: Some(format!("exit {exit_code}: {why}")),
        };
        let Some(ending) = &job.ending else {
            return Ok(gave(
                NOT_RUN_EXIT,
                format!("job {id} ended with no ending recorded"),
            ));
        };
        if let Some(program) = jobs::program_missing(jobs.store().sql()?, job)? {
            let path = os::JobPath {
                path: std::env::var(os::PATH).ok(),
                added: Vec::new(),
            }
            .ending_in(job.spec.added_to_path.iter().cloned())
            .path;
            let found = os::find_program_from(&job.spec.dir, &program, path.as_deref());
            return Ok(match (found, &ending.ended) {
                (FoundProgram::NotExecutable(file), _) => gave(
                    NOT_RUN_EXIT,
                    format!(
                        "job {id} never ran {program}: {} is not marked executable",
                        file.display()
                    ),
                ),
                (FoundProgram::Runnable, Ended::Exited { code }) => gave(
                    NOT_RUN_EXIT,
                    format!(
                        "job {id} never ran {program}: the file is there, but the system could not execute it (systemd's exit {code}, with no output). If it is a script, check that the interpreter on its first line exists"
                    ),
                ),
                (FoundProgram::Runnable | FoundProgram::Nowhere, _) => gave(
                    PROGRAM_NOT_FOUND_EXIT,
                    format!("job {id} found no program {program}"),
                ),
            });
        }
        Ok(match &ending.ended {
            Ended::Exited { code } => Gave {
                exit_code: u8::try_from(*code).unwrap_or(u8::MAX),
                why: None,
            },
            Ended::Signaled { signal } => gave(
                u8::try_from(*signal)
                    .map_or(u8::MAX, |signal| SIGNALED_EXIT.saturating_add(signal)),
                format!("signal {signal} ended job {id}"),
            ),
            Ended::OutOfMemory => {
                let peak = ending.memory_peak.map_or_else(String::new, |peak| {
                    format!(", after it had used up to {}", bytes_in_words(peak))
                });
                gave(
                    OUT_OF_MEMORY_EXIT,
                    format!("job {id} was killed because memory ran out{peak}"),
                )
            }
            Ended::Stopped => gave(STOPPED_EXIT, format!("job {id} was stopped")),
            Ended::Lost { why } => gave(NOT_RUN_EXIT, format!("job {id} was lost: {why}")),
        })
    }
}

#[derive(Debug, Serialize)]
struct Began {
    id: JobId,
    name: JobName,
    output: PathBuf,
    joined: bool,
}

impl Render for Began {
    fn human(&self) -> String {
        let began = if self.joined {
            "joined the same command, already running here as"
        } else {
            "started"
        };
        format!(
            "{began} job {} ({})\noutput: {}",
            self.id,
            self.name,
            self.output.display()
        )
    }
}

#[derive(Debug, Serialize)]
struct RunsOn {
    still_running: JobId,
    signal: i32,
}

impl Render for RunsOn {
    fn human(&self) -> String {
        let id = self.still_running;
        format!(
            "signal {} ended this wait, and job {id} runs on: run the same command here to join it, or job stop {id} to end it",
            self.signal
        )
    }
}

#[derive(Debug, Serialize)]
struct RanToItsEnd {
    #[serde(flatten)]
    ended: EndedJob,
    exit_code: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    why: Option<String>,
}

impl Render for RanToItsEnd {
    fn human(&self) -> String {
        let ended = &self.ended.in_words;
        match &self.why {
            None => ended.clone(),
            Some(why) => format!("{}\n\n{why}", ended.trim_end()),
        }
    }
}

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{Error, Result, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use machines::supervised_job::Event;
use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, setsid, waitid};
use serde::{Deserialize, Serialize};

use crate::machine_folder::System;
use crate::run::{call_began, call_ended};
use crate::supervised_record::{JobFolder, Record, SeenRunning};
use crate::{End, How, RUNNING_IMAGE, program_in_dir};

pub const SUPERVISE_JOB: &str = "supervise-job";
pub const DETACHED: &str = "--detached";

const LOOKS_FOR_A_STOP_EVERY: Duration = Duration::from_millis(100);

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Order {
    pub(crate) command: Vec<String>,
    pub(crate) dir: PathBuf,
    pub(crate) env: BTreeMap<String, String>,
    pub(crate) output: PathBuf,
    pub(crate) time_limit: Option<Duration>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Answer {
    Runs,
    CannotRun { why: String },
}

pub(crate) fn own_program() -> Result<PathBuf> {
    match System::HERE {
        System::Linux => Ok(PathBuf::from(RUNNING_IMAGE)),
        System::MacOs => crate::executable().map_err(Error::other),
    }
}

pub fn supervise_job(folder: &Path, detached: bool) -> Result<()> {
    if detached {
        return supervise(&JobFolder::at(folder.to_owned()));
    }
    setsid()?;
    Command::new(own_program()?)
        .args([SUPERVISE_JOB, DETACHED])
        .arg(folder)
        .current_dir("/")
        .spawn()
        .map(drop)
}

fn supervise(folder: &JobFolder) -> Result<()> {
    let mut record = folder.read()?.ok_or_else(|| {
        Error::other(format!(
            "{} holds no record of a job",
            folder.path().display()
        ))
    })?;
    let running = Order::given().and_then(|order| {
        let began = call_began();
        let command = order.runs()?;
        let limit = order.time_limit.and_then(|limit| began.checked_add(limit));
        Ok((Running::recorded(command, folder, &mut record)?, limit))
    });
    match running {
        Ok((running, limit)) => {
            answer(&Answer::Runs);
            running.until_it_ends(folder, &mut record, limit)
        }
        Err(why) => {
            let gone = folder.step(&mut record, Event::CannotRun, |_| {});
            answer(&Answer::CannotRun { why });
            gone
        }
    }
}

fn answer(answer: &Answer) {
    let mut to = std::io::stdout().lock();
    let _ = serde_json::to_writer(&mut to, answer);
    let _ = to.write_all(b"\n").and_then(|()| to.flush());
}

impl Order {
    fn given() -> std::result::Result<Order, String> {
        serde_json::from_reader(std::io::stdin().lock())
            .map_err(|error| format!("its supervisor was not told what to run: {error}"))
    }

    fn runs(&self) -> std::result::Result<Child, String> {
        let (program, arguments) = self
            .command
            .split_first()
            .ok_or_else(|| String::from("it was given no command"))?;
        if !self.dir.is_dir() {
            return Err(format!("there is no folder {}", self.dir.display()));
        }
        let output = OpenOptions::new()
            .append(true)
            .create(true)
            .open(&self.output)
            .and_then(|output| Ok((output.try_clone()?, output)));
        let (errors, output) = output.map_err(|error| {
            format!(
                "cannot write its output to {}: {error}",
                self.output.display()
            )
        })?;
        Command::new(program_in_dir(&program.into(), &self.dir))
            .args(arguments)
            .current_dir(&self.dir)
            .envs(&self.env)
            .stdin(Stdio::null())
            .stdout(output)
            .stderr(errors)
            .process_group(0)
            .spawn()
            .map_err(|error| format!("cannot run {program}: {error}"))
    }
}

struct Running {
    command: Child,
    group: Pid,
    ended: Receiver<()>,
}

impl Running {
    fn recorded(
        mut command: Child,
        folder: &JobFolder,
        record: &mut Record,
    ) -> std::result::Result<Running, String> {
        let group = Pid::from_child(&command);
        let kept = folder.step(record, Event::Run, |record| {
            record.kept_by = SeenRunning::this_process();
            record.command = Some(SeenRunning::now(command.id()));
        });
        if let Err(error) = kept {
            let _ = kill_process_group(group, Signal::KILL);
            let _ = command.wait();
            return Err(format!("cannot record that it runs: {error}"));
        }
        let (tells, ended) = mpsc::channel();
        std::thread::spawn(move || {
            let to_its_end = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
            while matches!(waitid(WaitId::Pid(group), to_its_end), Err(Errno::INTR)) {}
            let _ = tells.send(());
        });
        Ok(Running {
            command,
            group,
            ended,
        })
    }

    fn until_it_ends(
        mut self,
        folder: &JobFolder,
        record: &mut Record,
        limit: Option<Instant>,
    ) -> Result<()> {
        let mut ending = None;
        let mut killed_at = None;
        loop {
            let next = [limit.filter(|_| ending.is_none()), killed_at]
                .into_iter()
                .flatten()
                .map(|at| at.saturating_duration_since(call_began()))
                .fold(LOOKS_FOR_A_STOP_EVERY, Duration::min);
            if self.ended.recv_timeout(next) != Err(RecvTimeoutError::Timeout) {
                break;
            }
            if ending.is_none() {
                ending = why_end_it(folder, limit);
                if let Some(event) = ending {
                    let _ = folder.step(record, event, |_| {});
                    self.signal(Signal::TERM);
                    killed_at = call_began().checked_add(record.stop_timeout);
                }
            } else if has_come(killed_at) {
                self.signal(Signal::KILL);
                killed_at = None;
            }
        }
        self.signal(Signal::KILL);
        let how = how_it_ended(self.command.wait()?);
        let timed_out = ending == Some(Event::PassLimit);
        folder.step(record, Event::End, |record| {
            record.end = Some(End {
                how,
                ended_at: Some(call_ended()),
                memory_peak: None,
                cpu_ns: None,
                timed_out,
            });
        })
    }

    fn signal(&self, signal: Signal) {
        let _ = kill_process_group(self.group, signal);
    }
}

fn has_come(at: Option<Instant>) -> bool {
    at.is_some_and(|at| at <= call_began())
}

fn why_end_it(folder: &JobFolder, limit: Option<Instant>) -> Option<Event> {
    if folder.is_asked_to_stop() {
        Some(Event::Stop)
    } else {
        has_come(limit).then_some(Event::PassLimit)
    }
}

fn how_it_ended(status: ExitStatus) -> How {
    match (status.code(), status.signal()) {
        (Some(code), _) => How::Exited { code },
        (None, signal) => How::Signaled {
            signal: signal.unwrap_or_default(),
        },
    }
}

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Error, Result, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use machines::supervised_job::{Event, State};
use rustix::io::{Errno, FdFlags, fcntl_dupfd_cloexec, fcntl_setfd};
use rustix::process::{Pid, WaitId, WaitIdOptions, setsid, waitid};
use serde::{Deserialize, Serialize};

use crate::job_processes::{JobProcesses, Left, Orphan, ThisMachine};
use crate::machine_folder::System;
use crate::run::{call_began, call_ended};
use crate::supervised_record::{
    FileOfAJobAround, JobFolder, Record, SeenRunning, alone_with_the_records, is_folder_of_a_job,
};
use crate::{End, How, Ps, RUNNING_IMAGE, program_in_dir};

pub const SUPERVISE_JOB: &str = "supervise-job";
pub const DETACHED: &str = "--detached";

const LOOKS_FOR_A_STOP_EVERY: Duration = Duration::from_millis(100);
const LOOKS_AT_THE_PROCESSES_EVERY: Duration = Duration::from_secs(1);
const LOOKS_WHILE_ENDING_EVERY: Duration = Duration::from_millis(250);
const KILLED_PROCESSES_END_WITHIN: Duration = Duration::from_secs(3);
const ABOVE_THE_DESCRIPTORS_SCRIPTS_USE: i32 = 90;

const _: () = assert!(
    KILLED_PROCESSES_END_WITHIN.as_millis() < crate::DEFAULT_LIMIT.as_millis(),
    "forget waits a job's stop timeout and DEFAULT_LIMIT for its end: keep KILLED_PROCESSES_END_WITHIN below DEFAULT_LIMIT"
);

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

pub(crate) fn supervises_a_job(command: &str) -> bool {
    folder_supervised_by(command).is_some()
}

pub(crate) fn folder_supervised_by(command: &str) -> Option<&Path> {
    command
        .split_once(&format!(" {SUPERVISE_JOB} "))
        .map(|(_, words)| words.strip_prefix(DETACHED).unwrap_or(words))
        .map(|folder| Path::new(folder.trim()))
        .filter(|folder| is_folder_of_a_job(folder))
}

fn record_in(folder: &JobFolder) -> Result<Record> {
    folder.read()?.ok_or_else(|| {
        Error::other(format!(
            "{} holds no record of a job",
            folder.path().display()
        ))
    })
}

fn supervise(folder: &JobFolder) -> Result<()> {
    let mut record = record_in(folder)?;
    if record.state != State::Starting {
        return end_what_its_supervisor_left(folder);
    }
    let running = Order::given().and_then(|order| {
        let began = call_began();
        let around = folder
            .path_for_the_job()
            .and_then(|file| ThisMachine::with_the_job_of(&file).jobs_around_this_process())
            .map_err(|error| format!("cannot read which jobs it is started inside of: {error}"))?;
        let (file, held) = folder
            .file_for_the_job()
            .map_err(|error| format!("cannot make the file its processes hold: {error}"))?;
        let command = order.runs(held)?;
        let limit = order.time_limit.and_then(|limit| began.checked_add(limit));
        Ok((
            Running::recorded(command, file, around, folder, &mut record)?,
            limit,
        ))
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

fn taken_over(folder: &JobFolder) -> Result<Option<Record>> {
    let _alone = alone_with_the_records(folder.all()?)?;
    let mut record = record_in(folder)?;
    let is_kept = || record.kept_by.still_runs(&Ps::default());
    if record.is_over() || is_kept().map_err(Error::other)? {
        return Ok(None);
    }
    folder.step(&mut record, Event::TakeOver, |record| {
        record.kept_by = SeenRunning::this_process();
    })?;
    Ok(Some(record))
}

fn end_what_its_supervisor_left(folder: &JobFolder) -> Result<()> {
    let taken = taken_over(folder)?;
    answer(&Answer::Runs);
    let Some(mut record) = taken else {
        return Ok(());
    };
    if record.state == State::Running {
        folder.step(&mut record, Event::Stop, |_| {})?;
    }
    let command = record
        .command
        .ok_or_else(|| Error::other("its record names no process of the job"))?;
    let file = folder.path_for_the_job()?;
    let table = ThisMachine::with_the_job_of(&file);
    let around = record.around.clone();
    let orphan = Orphan { command, around };
    let mut processes = JobProcesses::of_an_orphan(table, std::process::id(), orphan, file);
    end_all(&mut processes, folder, record.stop_timeout);
    if command.still_runs(&Ps::default()).map_err(Error::other)? {
        return Err(Error::other(format!(
            "process {} of the job still runs, so the job is not over",
            command.pid
        )));
    }
    folder.step(&mut record, Event::Lose, |record| {
        record.lost_at = Some(call_ended());
    })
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

    fn runs(&self, held: File) -> std::result::Result<Child, String> {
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
        let _inherited = fcntl_dupfd_cloexec(&held, ABOVE_THE_DESCRIPTORS_SCRIPTS_USE)
            .and_then(|held| fcntl_setfd(&held, FdFlags::empty()).map(|()| held))
            .map_err(|error| format!("cannot give it the file its processes hold: {error}"))?;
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
    processes: JobProcesses<ThisMachine>,
    ended: Receiver<()>,
}

impl Running {
    fn recorded(
        mut command: Child,
        file: PathBuf,
        around: Vec<FileOfAJobAround>,
        folder: &JobFolder,
        record: &mut Record,
    ) -> std::result::Result<Running, String> {
        let leader = Pid::from_child(&command);
        let table = ThisMachine::with_the_job_of(&file);
        let processes = JobProcesses::of(table, std::process::id(), leader, file);
        let kept = folder.step(record, Event::Run, |record| {
            record.kept_by = SeenRunning::this_process();
            record.command = Some(SeenRunning::now(command.id()));
            record.around = around;
        });
        if let Err(error) = kept {
            processes.kill_group();
            let _ = command.wait();
            return Err(format!("cannot record that it runs: {error}"));
        }
        let (tells, ended) = mpsc::channel();
        std::thread::spawn(move || {
            let to_its_end = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
            while matches!(waitid(WaitId::Pid(leader), to_its_end), Err(Errno::INTR)) {}
            let _ = tells.send(());
        });
        Ok(Running {
            command,
            processes,
            ended,
        })
    }

    fn until_it_ends(
        mut self,
        folder: &JobFolder,
        record: &mut Record,
        limit: Option<Instant>,
    ) -> Result<()> {
        let ending = self.until_its_command_ends(folder, record, limit);
        let ended_at = call_ended();
        end_all(&mut self.processes, folder, record.stop_timeout);
        self.processes.kill_group();
        let how = how_it_ended(self.command.wait()?);
        let timed_out = ending == Some(Event::PassLimit);
        folder.step(record, Event::End, |record| {
            record.end = Some(End {
                how,
                ended_at: Some(ended_at),
                memory_peak: None,
                cpu_ns: None,
                timed_out,
            });
        })
    }

    fn until_its_command_ends(
        &mut self,
        folder: &JobFolder,
        record: &mut Record,
        limit: Option<Instant>,
    ) -> Option<Event> {
        let mut ending = None;
        let mut looks_at = call_began();
        loop {
            if ending.is_none() {
                ending = why_end_it(folder, limit);
                if let Some(event) = ending {
                    let _ = folder.step(record, event, |_| {});
                    let now = call_began();
                    self.processes
                        .end_and_kill_at(now.checked_add(record.stop_timeout));
                    looks_at = now;
                }
            }
            if has_come(Some(looks_at)) {
                self.processes.look(call_began());
                let (every, kill_at) = match ending {
                    None => (LOOKS_AT_THE_PROCESSES_EVERY, None),
                    Some(_) => (LOOKS_WHILE_ENDING_EVERY, self.processes.kill_at()),
                };
                let now = call_began();
                looks_at = kill_at
                    .filter(|at| *at > now)
                    .map_or(now + every, |at| at.min(now + every));
            }
            let next = [limit.filter(|_| ending.is_none()), Some(looks_at)]
                .into_iter()
                .flatten()
                .map(|at| at.saturating_duration_since(call_began()))
                .fold(LOOKS_FOR_A_STOP_EVERY, Duration::min);
            if self.ended.recv_timeout(next) != Err(RecvTimeoutError::Timeout) {
                return ending;
            }
        }
    }
}

fn end_all(processes: &mut JobProcesses<ThisMachine>, folder: &JobFolder, stop_timeout: Duration) {
    processes.end_and_kill_at(call_began().checked_add(stop_timeout));
    let given_up_at = processes.kill_at().and_then(|at| {
        at.max(call_began())
            .checked_add(KILLED_PROCESSES_END_WITHIN)
    });
    loop {
        let left = processes.look(call_began());
        if left == Left::Nothing {
            break;
        }
        if has_come(given_up_at) {
            folder.note(&match left {
                Left::Processes(pids) => format!("these processes outlived SIGKILL: {pids:?}"),
                _ => String::from("it is not known whether every process of the job ended"),
            });
            break;
        }
        std::thread::sleep(LOOKS_WHILE_ENDING_EVERY);
    }
    if let Some(why) = processes.why_unread() {
        folder.note(&format!("a look at the processes of the job failed: {why}"));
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

#[cfg(test)]
mod tests {
    use super::supervises_a_job;

    #[test]
    fn a_supervisor_is_known_by_its_command_line_and_what_only_names_one_is_not() {
        for supervisor in [
            "/proc/self/exe supervise-job --detached /run/user/7/wf/supervised-jobs/wf-1",
            "/a b/factory supervise-job /Users/m/Library/Application Support/wf/supervised-jobs/wf-1",
        ] {
            assert!(supervises_a_job(supervisor), "{supervisor}");
        }
        for other in [
            "grep supervise-job src",
            "sh -c sleep 5",
            "wf supervise-job",
            "wf supervise-job --detached /elsewhere/wf-1",
        ] {
            assert!(!supervises_a_job(other), "{other}");
        }
    }
}

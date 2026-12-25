use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Error, Result, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use machines::supervised_job::Event;
use rustix::io::{Errno, FdFlags, fcntl_dupfd_cloexec, fcntl_setfd};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process, setsid, waitid};
use serde::{Deserialize, Serialize};

use crate::job_memory::JobMemory;
use crate::job_processes::{JobProcesses, Left, ThisMachine};
use crate::machine_folder::System;
use crate::run::{call_began, call_ended};
use crate::supervised_record::{JobFolder, Record, SeenRunning, is_folder_of_a_job};
use crate::{End, How, Ps, RUNNING_IMAGE, program_in_dir};

pub const SUPERVISE_JOB: &str = "supervise-job";
pub const DETACHED: &str = "--detached";

const LOOKS_FOR_A_STOP_EVERY: Duration = Duration::from_millis(100);
const READS_ITS_MEMORY_EVERY: Duration = Duration::from_secs(1);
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
    pub(crate) memory_max: Option<u64>,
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
    command
        .split_once(&format!(" {SUPERVISE_JOB} "))
        .map(|(_, words)| words.strip_prefix(DETACHED).unwrap_or(words))
        .is_some_and(|folder| is_folder_of_a_job(Path::new(folder.trim())))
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
        let (file, held) = folder
            .file_for_the_job()
            .map_err(|error| format!("cannot make the file its processes hold: {error}"))?;
        let command = order.runs(held)?;
        let limit = order.time_limit.and_then(|limit| began.checked_add(limit));
        let limits = Limits {
            time: limit,
            memory: order.memory_max,
        };
        Ok((
            Running::recorded(command, file, folder, &mut record)?,
            limits,
        ))
    });
    match running {
        Ok((running, limits)) => {
            answer(&Answer::Runs);
            running.until_it_ends(folder, &mut record, &limits)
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

struct Limits {
    time: Option<Instant>,
    memory: Option<u64>,
}

enum Told {
    Ended,
    Holds(std::result::Result<JobMemory, String>),
}

struct Running {
    command: Child,
    processes: JobProcesses<ThisMachine>,
    told: Receiver<Told>,
}

impl Running {
    fn recorded(
        mut command: Child,
        file: PathBuf,
        folder: &JobFolder,
        record: &mut Record,
    ) -> std::result::Result<Running, String> {
        let leader = Pid::from_child(&command);
        let all_jobs = file.ancestors().nth(2).unwrap_or(&file);
        let table = ThisMachine::with_jobs_in(all_jobs);
        let processes = JobProcesses::of(table, std::process::id(), leader, file);
        let kept = folder.step(record, Event::Run, |record| {
            record.kept_by = SeenRunning::this_process();
            record.command = Some(SeenRunning::now(command.id()));
        });
        if let Err(error) = kept {
            processes.kill_group();
            let _ = command.wait();
            return Err(format!("cannot record that it runs: {error}"));
        }
        let (tells, told) = mpsc::channel();
        let command_pid = command.id();
        let tells_of_memory = tells.clone();
        std::thread::spawn(move || {
            let listing = Ps::default();
            while tells_of_memory
                .send(Told::Holds(JobMemory::read(&listing, command_pid)))
                .is_ok()
            {
                std::thread::sleep(READS_ITS_MEMORY_EVERY);
            }
        });
        std::thread::spawn(move || {
            let to_its_end = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
            while matches!(waitid(WaitId::Pid(leader), to_its_end), Err(Errno::INTR)) {}
            let _ = tells.send(Told::Ended);
        });
        Ok(Running {
            command,
            processes,
            told,
        })
    }

    fn until_it_ends(
        mut self,
        folder: &JobFolder,
        record: &mut Record,
        limits: &Limits,
    ) -> Result<()> {
        let ending = self.until_its_command_ends(folder, record, limits);
        let ended_at = call_ended();
        self.end_what_it_left(folder, record);
        self.processes.kill_group();
        let status = self.command.wait()?;
        let how = if ending == Some(Event::PassMemoryCap) {
            How::OutOfMemory
        } else {
            how_it_ended(status)
        };
        let timed_out = ending == Some(Event::PassLimit);
        folder.step(record, Event::End, |record| {
            record.end = Some(End {
                how,
                ended_at: Some(ended_at),
                memory_peak: record.memory.and_then(|memory| memory.peak()),
                cpu_ns: None,
                timed_out,
            });
        })
    }

    fn until_its_command_ends(
        &mut self,
        folder: &JobFolder,
        record: &mut Record,
        limits: &Limits,
    ) -> Option<Event> {
        let mut ending = None;
        let mut memory: Option<JobMemory> = None;
        let mut looks_at = call_began();
        loop {
            if ending.is_none() {
                let past_its_cap = memory.filter(|memory| limits.are_passed_by(memory));
                ending =
                    why_end_it(folder, limits.time).or(past_its_cap.map(|_| Event::PassMemoryCap));
                if let Some(event) = ending {
                    let _ = folder.step(record, event, |_| {});
                    if event == Event::PassMemoryCap {
                        kill_the_largest(past_its_cap);
                    }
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
            let next = [limits.time.filter(|_| ending.is_none()), Some(looks_at)]
                .into_iter()
                .flatten()
                .map(|at| at.saturating_duration_since(call_began()))
                .fold(LOOKS_FOR_A_STOP_EVERY, Duration::min);
            memory = match self.told.recv_timeout(next) {
                Ok(Told::Holds(read)) => {
                    let memory = read.as_ref().ok().copied();
                    folder.keep_memory(record, read);
                    memory
                }
                Err(RecvTimeoutError::Timeout) => None,
                Ok(Told::Ended) | Err(RecvTimeoutError::Disconnected) => return ending,
            };
        }
    }

    fn end_what_it_left(&mut self, folder: &JobFolder, record: &mut Record) {
        self.processes
            .end_and_kill_at(call_began().checked_add(record.stop_timeout));
        let given_up_at = self.processes.kill_at().and_then(|at| {
            at.max(call_began())
                .checked_add(KILLED_PROCESSES_END_WITHIN)
        });
        loop {
            let left = self.processes.look(call_began());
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
            for told in self.told.try_iter() {
                if let Told::Holds(read) = told {
                    folder.keep_memory(record, read);
                }
            }
            std::thread::sleep(LOOKS_WHILE_ENDING_EVERY);
        }
        if let Some(why) = self.processes.why_unread() {
            folder.note(&format!("a look at the processes of the job failed: {why}"));
        }
    }
}

impl Limits {
    fn are_passed_by(&self, memory: &JobMemory) -> bool {
        self.memory.is_some_and(|cap| memory.bytes > cap)
    }
}

fn kill_the_largest(memory: Option<JobMemory>) {
    let largest = memory.and_then(|memory| Pid::from_raw(memory.largest?.cast_signed()));
    if let Some(largest) = largest {
        let _ = kill_process(largest, Signal::KILL);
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

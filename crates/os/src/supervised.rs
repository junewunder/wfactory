use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use machines::supervised_job::{Event, State};

use crate::cores::{LOADAVG, ONLINE, read_cores};
use crate::held::WithFiles;
use crate::launch::{ANSWERED, log_launch};
use crate::line::{line_beside, read_line};
use crate::mac::MacPrograms;
use crate::machine_folder::System;
use crate::memory::{read_meminfo, read_total};
use crate::promised::{ADMISSION_WAIT, PROMISE_ENV};
use crate::reservation::{read_reservations, reservations_beside};
use crate::run::call_began;
use crate::supervised_record::{JobFolder, Record, folder_beside, names_in};
use crate::supervisor::{Answer, Order, SUPERVISE_JOB, own_program};
use crate::{
    ADMISSION_DIR_ENV, Admission, Admits, Cores, DEFAULT_LIMIT, ForgetError, HeldFolder, HeldPeak,
    InLine, JobName, JobSpec, LAUNCH_LIMITS, ListedProcess, Memory, NotAdmitted,
    OTHER_FACTORIES_ENV, Observed, Os, Processes, Promised, Ps, Reserved, StartError, Unreachable,
};

pub const JOB_SUPERVISOR: &str = "the job supervisor";

const LOOKS_AGAIN_AFTER: Duration = Duration::from_millis(50);
const UNREAD_NOW: &str = "the last look at its processes did not say what they hold";
const UNREAD_SINCE: &str = "its supervisor is gone, so nothing reads what it holds";

#[derive(Debug, Clone)]
pub struct Supervised {
    program: Option<PathBuf>,
    admits: Admits,
    names_other_factories: bool,
    processes: Ps,
    mac: Option<MacPrograms>,
}

impl Default for Supervised {
    fn default() -> Supervised {
        Supervised {
            program: None,
            admits: Admits::asked(std::env::var_os(ADMISSION_DIR_ENV)),
            names_other_factories: std::env::var_os(OTHER_FACTORIES_ENV).is_none(),
            processes: Ps::default(),
            mac: (System::HERE == System::MacOs).then(MacPrograms::default),
        }
    }
}

enum Launch {
    Runs,
    CannotRun(String),
    NotAsked(String),
    NoAnswer(String),
}

impl Supervised {
    pub fn new() -> Supervised {
        Supervised::default()
    }

    pub fn by_the_program(mut self, program: impl Into<PathBuf>) -> Supervised {
        self.program = Some(program.into());
        self
    }

    pub fn admitting_apart_in(mut self, dir: impl Into<PathBuf>) -> Supervised {
        self.admits = Admits::asked(Some(dir.into().into_os_string()));
        self
    }

    pub fn on_a_mac_with(mut self, programs: MacPrograms) -> Supervised {
        self.mac = Some(programs);
        self
    }

    fn all_jobs(&self) -> Result<PathBuf, Unreachable> {
        Ok(folder_beside(&self.admits.lock()?))
    }

    fn folder_of(&self, name: &JobName) -> Result<JobFolder, Unreachable> {
        Ok(JobFolder::of(&self.all_jobs()?, name))
    }

    fn look(&self, folder: &JobFolder) -> Result<Option<Record>, Unreachable> {
        let mut before = None;
        loop {
            let Some(record) = folder.read().map_err(|error| cannot(&error))? else {
                return Ok(None);
            };
            if record.state == State::Ended {
                return Ok(Some(record));
            }
            let kept = record.kept_by.still_runs(&self.processes);
            if kept.map_err(|error| cannot(&error))? {
                return Ok(Some(record));
            }
            if before.as_ref() == Some(&record) {
                return Err(cannot(&format!(
                    "process {}, which kept the record of this {} job, is gone and did not write how the job ended: see {}",
                    record.kept_by.pid,
                    record.state,
                    folder.log_path().display()
                )));
            }
            before = Some(record);
        }
    }

    fn supervisor(&self, folder: &JobFolder) -> std::io::Result<Child> {
        let program = match &self.program {
            Some(program) => program.clone(),
            None => own_program()?,
        };
        let mut command = Command::new(program);
        command.arg(SUPERVISE_JOB).arg(folder.path());
        for name in PROMISE_ENV {
            command.env_remove(name);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(folder.log()?)
            .spawn()
    }

    fn launch(&self, folder: &JobFolder, order: Vec<u8>) -> Option<Launch> {
        let supervisor = match self.supervisor(folder) {
            Ok(supervisor) => supervisor,
            Err(error) => {
                folder.note(&format!("its supervisor could not be started: {error}"));
                return None;
            }
        };
        let (tells, told) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tells.send(answer_of(supervisor, &order));
        });
        match told.recv_timeout(LAUNCH_LIMITS.first_try) {
            Ok(answer) => answer.map(|answer| match answer {
                Answer::Runs => Launch::Runs,
                Answer::CannotRun { why } => Launch::CannotRun(why),
            }),
            Err(_) => Some(Launch::NoAnswer(format!(
                "its supervisor gave no answer within {:?}",
                LAUNCH_LIMITS.first_try
            ))),
        }
    }

    fn started(&self, spec: &JobSpec, folder: &JobFolder, order: Vec<u8>) -> Launch {
        let promise = spec.promise_env().into_iter().collect();
        let mut record = Record::of_a_starting_job(spec.stop_timeout, promise);
        if let Err(error) = folder.make(&record) {
            return Launch::CannotRun(match error.kind() {
                ErrorKind::AlreadyExists => String::from(
                    "a job of this name is there already, and its name is free again once it is forgotten",
                ),
                _ => format!("cannot keep a record of it: {error}"),
            });
        }
        if let Some(answered) = self.launch(folder, order) {
            return answered;
        }
        match folder.read() {
            Ok(Some(now)) if now.state != State::Starting => return Launch::Runs,
            Ok(_) => {}
            Err(error) => return Launch::NoAnswer(format!("its supervisor is silent: {error}")),
        }
        let said = std::fs::read_to_string(folder.log_path()).unwrap_or_default();
        let _ = folder.step(&mut record, Event::CannotRun, |_| {});
        Launch::NotAsked(format!(
            "its supervisor ended before it ran the command: {}",
            said.trim()
        ))
    }
}

fn answer_of(mut supervisor: Child, order: &[u8]) -> Option<Answer> {
    let given = supervisor
        .stdin
        .take()
        .map(|mut stdin| stdin.write_all(order));
    let mut line = String::new();
    if matches!(given, Some(Ok(())))
        && let Some(said) = supervisor.stdout.take()
    {
        let _ = BufReader::new(said).read_line(&mut line);
    }
    let _ = supervisor.wait();
    serde_json::from_str(&line).ok()
}

fn cannot(why: &dyn std::fmt::Display) -> Unreachable {
    Unreachable {
        runner: JOB_SUPERVISOR,
        why: why.to_string(),
    }
}

fn record_to_count(all: &Path, name: &JobName) -> Result<Option<Record>, Unreachable> {
    let folder = JobFolder::of(all, name);
    let record = folder.read().map_err(|error| {
        cannot(&format!(
            "{error}, so what {name} holds is not known: remove {} once nothing of that job runs",
            folder.path().display()
        ))
    })?;
    Ok(record.filter(|record| !record.promise.is_empty()))
}

fn held_by_a_job(record: &Record, listed: &[ListedProcess]) -> Memory {
    if !record.is_kept_by_one_of(listed) {
        return Memory::Unknown {
            why: String::from(UNREAD_SINCE),
        };
    }
    match record.memory.and_then(|memory| memory.now()) {
        Some(bytes) => Memory::Known { bytes },
        None => Memory::Unknown {
            why: String::from(UNREAD_NOW),
        },
    }
}

fn promise_of(name: JobName, record: &Record, listed: &[ListedProcess]) -> Option<Promised> {
    let entries: Vec<String> = record
        .promise
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    if record.state == State::Starting {
        return Promised::not_started(name, &entries);
    }
    let in_use = held_by_a_job(record, listed);
    let held = in_use
        .known()
        .ok_or_else(|| String::from("what it holds is not known"));
    let with_files = WithFiles {
        in_use,
        peak: record.memory.and_then(|memory| memory.peak()),
    };
    Promised::started(name, &entries, with_files, held)
}

impl Order {
    fn of(spec: &JobSpec) -> std::io::Result<Vec<u8>> {
        let env = spec
            .env
            .iter()
            .filter(|(name, _)| !PROMISE_ENV.contains(&name.as_str()))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        let order = Order {
            command: spec.command.clone(),
            dir: std::path::absolute(&spec.dir)?,
            env,
            output: std::path::absolute(&spec.output)?,
            time_limit: spec.time_limit,
            memory_max: spec.memory_max,
        };
        Ok(serde_json::to_vec(&order)?)
    }
}

impl Os for Supervised {
    fn runner_name(&self) -> &'static str {
        JOB_SUPERVISOR
    }

    fn start(&self, spec: &JobSpec) -> Result<(), StartError> {
        let name = &spec.name;
        if spec.command.is_empty() {
            return Err(StartError::EmptyCommand(name.clone()));
        }
        if spec.sandbox.is_some() {
            return Err(StartError::SandboxRefused {
                runner: JOB_SUPERVISOR,
                name: name.clone(),
                message: String::from("it cannot run a job behind a fence"),
            });
        }
        let refused = |message: String| StartError::Refused {
            runner: JOB_SUPERVISOR,
            name: name.clone(),
            message,
        };
        let folder = self.folder_of(name)?;
        let not_asked = |message: String| StartError::NotAsked {
            runner: JOB_SUPERVISOR,
            name: name.clone(),
            message,
        };
        let order = Order::of(spec)
            .map_err(|error| not_asked(format!("its command cannot be handed on: {error}")))?;
        let began = call_began();
        let launched = self.started(spec, &folder, order);
        let (ended, answer) = match launched {
            Launch::Runs => (ANSWERED, Ok(())),
            Launch::CannotRun(why) => ("refused", Err(refused(why))),
            Launch::NotAsked(why) => ("not_asked", Err(not_asked(why))),
            Launch::NoAnswer(why) => ("unreachable", Err(cannot(&why).into())),
        };
        log_launch(name, 1, began.elapsed(), ended);
        answer
    }

    fn observe(&self, name: &JobName) -> Observed {
        let looked = self.folder_of(name).and_then(|folder| self.look(&folder));
        let record = match looked {
            Ok(Some(record)) => record,
            Ok(None) => return Observed::Absent,
            Err(error) => return Observed::Unknown { why: error.why },
        };
        match (record.state, record.command, record.end) {
            (State::Starting, _, _) => Observed::Starting,
            (
                State::Running | State::Stopping | State::PastItsLimit | State::PastItsMemoryCap,
                Some(command),
                _,
            ) => Observed::Running {
                pid: command.pid,
                memory_in_use: record.memory.and_then(|memory| memory.in_use()),
            },
            (State::Ended, _, Some(end)) => Observed::Ended(end),
            (State::Gone, _, _) => Observed::Absent,
            (state, _, _) => Observed::Unknown {
                why: format!("the record of {name} says {state} and leaves out the rest"),
            },
        }
    }

    fn stop(&self, name: &JobName) -> Result<(), Unreachable> {
        let folder = self.folder_of(name)?;
        match self.look(&folder)? {
            Some(record) if record.state != State::Ended => {
                folder.ask_to_stop().map_err(|error| cannot(&error))
            }
            _ => Ok(()),
        }
    }

    fn forget(&self, name: &JobName, stop_timeout: Option<Duration>) -> Result<(), ForgetError> {
        let failed = |error: Unreachable| ForgetError::Failed {
            runner: error.runner,
            why: error.why,
        };
        let folder = self.folder_of(name).map_err(failed)?;
        let began = call_began();
        while let Some(mut record) = self.look(&folder).map_err(failed)? {
            if record.state == State::Ended {
                folder
                    .step(&mut record, Event::Forget, |_| {})
                    .map_err(|error| failed(cannot(&error)))?;
                break;
            }
            folder
                .ask_to_stop()
                .map_err(|error| failed(cannot(&error)))?;
            let within = stop_timeout
                .unwrap_or(record.stop_timeout)
                .saturating_add(DEFAULT_LIMIT);
            if began.elapsed() > within {
                return Err(ForgetError::NoAnswer {
                    runner: JOB_SUPERVISOR,
                    why: format!("{name} was asked to stop and still runs after {within:?}"),
                });
            }
            std::thread::sleep(LOOKS_AGAIN_AFTER);
        }
        Ok(())
    }

    fn names(&self, prefix: &str) -> Result<Vec<JobName>, Unreachable> {
        let mut names = names_in(&self.all_jobs()?).map_err(|error| cannot(&error))?;
        names.retain(|name| name.as_str().starts_with(prefix));
        Ok(names)
    }

    fn job_of_process(&self, pid: u32) -> Option<JobName> {
        let all = self.all_jobs().ok()?;
        let names = names_in(&all).ok().filter(|names| !names.is_empty())?;
        let group = self.processes.process(pid).ok()??.group?;
        names.into_iter().find(|name| {
            let record = JobFolder::of(&all, name).read().ok().flatten();
            record
                .filter(|record| record.end.is_none())
                .and_then(|record| record.command)
                .filter(|command| command.pid == group)
                .is_some_and(|command| command.still_runs(&self.processes).unwrap_or(false))
        })
    }

    fn environment(&self) -> Result<BTreeMap<String, String>, Unreachable> {
        Ok(std::env::vars_os()
            .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
            .filter(|(name, _)| !PROMISE_ENV.contains(&name.as_str()))
            .collect())
    }

    fn admits(&self) -> &Admits {
        &self.admits
    }

    fn names_other_factories(&self) -> bool {
        self.names_other_factories
    }

    fn memory_available(&self) -> Memory {
        match (&self.mac, self.admits.given_meminfo()) {
            (Some(mac), None) => mac.memory_available(DEFAULT_LIMIT),
            _ => read_meminfo(&self.admits.meminfo(), DEFAULT_LIMIT),
        }
    }

    fn memory_total(&self) -> Memory {
        read_total(&self.admits.meminfo(), DEFAULT_LIMIT)
    }

    fn cores(&self) -> Cores {
        match &self.mac {
            Some(mac) => mac.cores(DEFAULT_LIMIT),
            None => read_cores(Path::new(ONLINE), Path::new(LOADAVG), DEFAULT_LIMIT),
        }
    }

    fn memory_held(&self, name: &JobName) -> Memory {
        let why = match self.observe(name) {
            Observed::Running {
                memory_in_use: Some(in_use),
                ..
            } => {
                return Memory::Known {
                    bytes: in_use.with_files,
                };
            }
            Observed::Running { .. } => String::from(UNREAD_NOW),
            Observed::Unknown { why } => why,
            _ => format!("{name} does not run"),
        };
        Memory::Unknown { why }
    }

    fn cpu_used(&self, _name: &JobName) -> Result<Option<Duration>, Unreachable> {
        Ok(None)
    }

    fn waits_for_folder(&self, _name: &JobName) -> Result<Option<HeldFolder>, String> {
        Ok(None)
    }

    fn held_peak(&self, name: &JobName) -> Option<HeldPeak> {
        let record = self.folder_of(name).ok()?.read().ok()??;
        record.memory.map(|memory| memory.held_peak())
    }

    fn keep_held_peak(&self, _name: &JobName, _peak: Option<HeldPeak>) -> Result<(), Unreachable> {
        Ok(())
    }

    fn promised(&self) -> Result<Vec<Promised>, Unreachable> {
        let all = self.all_jobs()?;
        let names = names_in(&all).map_err(|error| cannot(&error))?;
        let mut unsettled: Vec<(JobName, Option<Record>)> =
            names.into_iter().map(|name| (name, None)).collect();
        let mut promised = Vec::new();
        while !unsettled.is_empty() {
            let mut read = Vec::new();
            for (name, before) in unsettled.drain(..) {
                if let Some(record) = record_to_count(&all, &name)?
                    && before.as_ref() != Some(&record)
                {
                    read.push((name, record));
                }
            }
            if read.is_empty() {
                break;
            }
            let listed = self.processes.list().map_err(|error| cannot(&error))?;
            for (name, record) in read {
                if record.has_processes_in(&listed) {
                    promised.extend(promise_of(name, &record, &listed));
                } else if record.state != State::Ended {
                    unsettled.push((name, Some(record)));
                }
            }
        }
        for job in promised.iter_mut().filter(|job| job.started) {
            job.peak = self.held_peak(&job.name);
        }
        promised.sort_by(|one, other| one.name.cmp(&other.name));
        Ok(promised)
    }

    fn reserved(&self) -> Result<Vec<Reserved>, Unreachable> {
        read_reservations(&reservations_beside(&self.admits.lock()?))
    }

    fn line(&self) -> Result<Vec<InLine>, Unreachable> {
        read_line(&line_beside(&self.admits.lock()?))
    }

    fn admission(&self) -> Result<Admission, NotAdmitted> {
        Admission::take(&self.admits.lock()?, ADMISSION_WAIT)
    }
}

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use machines::supervised_job::{Event, State};

use crate::awake::log_flag_that_only_a_mac_heeds;
use crate::boot::this_boot;
use crate::cores::{LOADAVG, ONLINE, read_cores};
use crate::fence::{given_only, hidden_by_every_fence, refused_by_env};
use crate::held::WithFiles;
use crate::launch::{ANSWERED, log_launch};
use crate::line::{line_beside, read_line};
use crate::mac::{ENV, MacPrograms};
use crate::machine_folder::{System, create_for_owner_alone};
use crate::memory::{read_meminfo, read_total};
use crate::memory_limit::{AllowedOrNot, no_more_than};
use crate::promised::{ADMISSION_WAIT, PROMISE_ENV};
use crate::reservation::{read_reservations, reservations_beside};
use crate::run::{call_began, call_ended};
use crate::seatbelt::{OwnPlaces, RealSandbox, real_path};
use crate::supervised_record::{
    JobFolder, Record, TEMPORARY, alone_with_the_records, clear_what_is_over, folder_beside,
    names_in,
};
use crate::supervisor::{Answer, Order, SUPERVISE_JOB, folder_supervised_by, own_program};
use crate::surroundings::{TMPDIR, from_the_caller, home_in};
use crate::{
    ADMISSION_DIR_ENV, Admission, Admits, Cores, DEFAULT_LIMIT, ForgetError, HeldFolder, HeldPeak,
    InLine, JobName, JobPath, JobSpec, LAUNCH_LIMITS, ListedProcess, Memory, MemoryPressure,
    NotAdmitted, OTHER_FACTORIES_ENV, Observed, Os, PATH, Processes, ProcessesUnread, Promised, Ps,
    Reserved, Sandbox, StartError, Unreachable,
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
    boot: Option<String>,
    mac: Option<MacPrograms>,
}

impl Default for Supervised {
    fn default() -> Supervised {
        Supervised {
            program: None,
            admits: Admits::asked(std::env::var_os(ADMISSION_DIR_ENV)),
            names_other_factories: std::env::var_os(OTHER_FACTORIES_ENV).is_none(),
            processes: Ps::default(),
            boot: None,
            mac: (System::HERE == System::MacOs).then(MacPrograms::default),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Look {
    Absent,
    FromAnEarlierBoot,
    Kept(Record),
    Orphaned { record: Record, pid: u32 },
    Lost(Record),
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

    fn mac_for_memory(&self) -> Option<&MacPrograms> {
        self.mac
            .as_ref()
            .filter(|_| self.admits.given_meminfo().is_none())
    }

    fn memory_allowed(&self) -> AllowedOrNot {
        match self.mac_for_memory() {
            Some(_) => Ok(None),
            None => self.admits.memory_allowed_to_this_process(),
        }
    }

    fn boot(&self) -> Result<String, Unreachable> {
        match &self.boot {
            Some(boot) => Ok(boot.clone()),
            None => this_boot().map_err(|why| cannot(&why)),
        }
    }

    fn is_kept(&self, folder: &JobFolder, record: &Record) -> Result<bool, ProcessesUnread> {
        if record.kept_by.still_runs(&self.processes)? {
            return Ok(true);
        }
        if record.state != State::Starting {
            return Ok(false);
        }
        let listed = self.processes.list()?;
        Ok(listed.iter().any(|listed| {
            !listed.ended && folder_supervised_by(&listed.command) == Some(folder.path())
        }))
    }

    fn look(&self, folder: &JobFolder) -> Result<Look, Unreachable> {
        let mut before = None;
        loop {
            let Some(record) = folder.read().map_err(|error| cannot(&error))? else {
                return Ok(Look::Absent);
            };
            if record.boot != self.boot()? {
                return Ok(Look::FromAnEarlierBoot);
            }
            if record.is_over()
                || self
                    .is_kept(folder, &record)
                    .map_err(|error| cannot(&error))?
            {
                return Ok(Look::Kept(record));
            }
            if before.as_ref() != Some(&record) {
                before = Some(record);
                continue;
            }
            let Some(command) = record.command else {
                return Ok(Look::Lost(record));
            };
            let runs = command.still_runs(&self.processes);
            return Ok(if runs.map_err(|error| cannot(&error))? {
                let pid = command.pid;
                Look::Orphaned { record, pid }
            } else {
                Look::Lost(record)
            });
        }
    }

    fn end_without_its_supervisor(&self, folder: &JobFolder) -> Result<(), Unreachable> {
        let why = match self.launch(folder, Vec::new()) {
            Some(Launch::Runs) => return Ok(()),
            Some(Launch::CannotRun(why) | Launch::NotAsked(why) | Launch::NoAnswer(why)) => why,
            None => format!(
                "its supervisor is gone and no other could end it: see {}",
                folder.log_path().display()
            ),
        };
        match folder.read() {
            Ok(None) => Ok(()),
            _ => Err(cannot(&why)),
        }
    }

    fn cleared_of_what_is_over(&self, all: &Path, boot: &str) -> std::io::Result<File> {
        let alone = alone_with_the_records(all)?;
        clear_what_is_over(all, &alone, boot, call_ended())?;
        Ok(alone)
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

    fn stays_awake_by(&self, spec: &JobSpec) -> Option<PathBuf> {
        let mac = self.mac.as_ref()?;
        (spec.keeps_awake || spec.time_limit.is_some()).then(|| mac.caffeinate.clone())
    }

    fn order_behind_a_fence(
        &self,
        spec: &JobSpec,
        sandbox: &Sandbox,
        folder: &JobFolder,
    ) -> Result<Order, String> {
        let mac = self
            .mac
            .as_ref()
            .ok_or("it cannot run a job behind a fence")?;
        if let Some(why) = refused_by_env(spec) {
            return Err(why);
        }
        let mut sandbox = sandbox.clone();
        sandbox.hidden.extend(hidden_by_every_fence());
        let all = folder.all().map_err(|error| error.to_string())?;
        create_for_owner_alone(all)
            .map_err(|error| format!("cannot make {}: {error}", all.display()))?;
        let output = std::path::absolute(&spec.output).map_err(|error| error.to_string())?;
        let own = OwnPlaces {
            temporary: real_path(all)?.join(spec.name.as_str()).join(TEMPORARY),
            output: real_path(output.parent().unwrap_or(&output))?
                .join(output.file_name().unwrap_or_default()),
        };
        let temporary = own.temporary.to_string_lossy().into_owned();
        let profile = RealSandbox::of(&sandbox)?.of_a_job(own).profile()?;
        let mut env = spec.env.clone();
        env.extend(
            self.path_for_a_job(&spec.env)
                .path
                .map(|path| (PATH.to_owned(), path)),
        );
        env.entry(String::from(TMPDIR)).or_insert(temporary);
        let fenced = [
            mac.sandbox_exec.clone().into_os_string(),
            "-p".into(),
            profile.into(),
        ];
        let command = fenced
            .into_iter()
            .chain(given_only(ENV, &env, spec))
            .map(|word| {
                word.into_string()
                    .map_err(|word| format!("{} is not UTF-8", word.display()))
            })
            .collect::<Result<Vec<String>, String>>()?;
        Order::of(spec, command, BTreeMap::new()).map_err(|error| error.to_string())
    }

    fn started(&self, spec: &JobSpec, folder: &JobFolder, order: Vec<u8>) -> Launch {
        let boot = match self.boot() {
            Ok(boot) => boot,
            Err(error) => return Launch::NotAsked(error.why),
        };
        let promise = spec.promise_env().into_iter().collect();
        let mut record = Record::of_a_starting_job(spec.stop_timeout, boot, promise);
        let made = folder.all().and_then(|all| {
            let _alone = self.cleared_of_what_is_over(all, &record.boot)?;
            folder.make(&record)?;
            match spec.sandbox {
                Some(_) => folder.make_a_temporary_folder(),
                None => Ok(()),
            }
        });
        if let Err(error) = made {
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

fn lost(record: &Record) -> Observed {
    Observed::Lost {
        why: format!(
            "nobody saw how it ended: its supervisor, process {}, was gone before the job was over",
            record.kept_by.pid
        ),
    }
}

fn record_to_count(all: &Path, name: &JobName, boot: &str) -> Result<Option<Record>, Unreachable> {
    let folder = JobFolder::of(all, name);
    let record = folder.read().map_err(|error| {
        cannot(&format!(
            "{error}, so what {name} holds is not known: remove {} once nothing of that job runs",
            folder.path().display()
        ))
    })?;
    Ok(record.filter(|record| record.boot == boot && !record.promise.is_empty()))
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

fn environment_of_every_job() -> BTreeMap<String, String> {
    from_the_caller(|name| std::env::var(name).ok())
}

impl Order {
    fn unfenced(spec: &JobSpec, path: JobPath) -> std::io::Result<Order> {
        let mut env = environment_of_every_job();
        env.extend(spec.env.clone());
        env.extend(path.path.map(|path| (PATH.to_owned(), path)));
        env.retain(|name, _| !PROMISE_ENV.contains(&name.as_str()));
        Order::of(spec, spec.command.clone(), env)
    }

    fn of(
        spec: &JobSpec,
        command: Vec<String>,
        env: BTreeMap<String, String>,
    ) -> std::io::Result<Order> {
        Ok(Order {
            command,
            dir: std::path::absolute(&spec.dir)?,
            env,
            output: std::path::absolute(&spec.output)?,
            time_limit: spec.time_limit,
            memory_max: spec.memory_max,
            stays_awake_by: None,
        })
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
        let refused = |message: String| match spec.sandbox {
            Some(_) => StartError::SandboxRefused {
                runner: JOB_SUPERVISOR,
                name: name.clone(),
                message,
            },
            None => StartError::Refused {
                runner: JOB_SUPERVISOR,
                name: name.clone(),
                message,
            },
        };
        let folder = self.folder_of(name)?;
        let not_asked = |message: String| StartError::NotAsked {
            runner: JOB_SUPERVISOR,
            name: name.clone(),
            message,
        };
        let order = match &spec.sandbox {
            Some(sandbox) => self
                .order_behind_a_fence(spec, sandbox, &folder)
                .map_err(refused)?,
            None => Order::unfenced(spec, self.path_for_a_job(&spec.env))
                .map_err(|error| not_asked(format!("its command cannot be handed on: {error}")))?,
        };
        let order = Order {
            stays_awake_by: self.stays_awake_by(spec),
            ..order
        };
        let order = serde_json::to_vec(&order)
            .map_err(|error| not_asked(format!("its command cannot be handed on: {error}")))?;
        let began = call_began();
        let launched = self.started(spec, &folder, order);
        let (ended, answer) = match launched {
            Launch::Runs => {
                if self.mac.is_none() {
                    log_flag_that_only_a_mac_heeds(spec);
                }
                folder.log_once_why_the_machine_may_sleep();
                (ANSWERED, Ok(()))
            }
            Launch::CannotRun(why) => ("refused", Err(refused(why))),
            Launch::NotAsked(why) => ("not_asked", Err(not_asked(why))),
            Launch::NoAnswer(why) => ("unreachable", Err(cannot(&why).into())),
        };
        log_launch(name, 1, began.elapsed(), ended);
        answer
    }

    fn observe(&self, name: &JobName) -> Observed {
        let looked = self.folder_of(name).and_then(|folder| {
            folder.log_once_why_the_machine_may_sleep();
            self.look(&folder)
        });
        let record = match looked {
            Ok(Look::Kept(record)) => record,
            Ok(Look::Absent | Look::FromAnEarlierBoot) => return Observed::Absent,
            Ok(Look::Orphaned { pid, .. }) => {
                return Observed::Running {
                    pid,
                    memory_in_use: None,
                };
            }
            Ok(Look::Lost(record)) => return lost(&record),
            Err(error) => return Observed::Unknown { why: error.why },
        };
        match (record.state, record.command, &record.end) {
            (State::Starting, _, _) => Observed::Starting,
            (
                State::Running | State::Stopping | State::PastItsLimit | State::PastItsMemoryCap,
                Some(command),
                _,
            ) => Observed::Running {
                pid: command.pid,
                memory_in_use: record.memory.and_then(|memory| memory.in_use()),
            },
            (State::Ended, _, Some(end)) => Observed::Ended(end.clone()),
            (State::Lost, _, _) => lost(&record),
            (State::Gone, _, _) => Observed::Absent,
            (state, _, _) => Observed::Unknown {
                why: format!("the record of {name} says {state} and leaves out the rest"),
            },
        }
    }

    fn stop(&self, name: &JobName) -> Result<(), Unreachable> {
        let folder = self.folder_of(name)?;
        match self.look(&folder)? {
            Look::Kept(record) if !record.is_over() => {
                folder.ask_to_stop().map_err(|error| cannot(&error))
            }
            Look::Orphaned { .. } => self.end_without_its_supervisor(&folder),
            Look::Absent | Look::FromAnEarlierBoot | Look::Kept(_) | Look::Lost(_) => Ok(()),
        }
    }

    fn forget(&self, name: &JobName, stop_timeout: Option<Duration>) -> Result<(), ForgetError> {
        let failed = |error: Unreachable| ForgetError::Failed {
            runner: error.runner,
            why: error.why,
        };
        let folder = self.folder_of(name).map_err(failed)?;
        let began = call_began();
        loop {
            let over = |mut record: Record, event| {
                folder
                    .step(&mut record, event, |_| {})
                    .map_err(|error| failed(cannot(&error)))
            };
            let record = match self.look(&folder).map_err(failed)? {
                Look::Absent => break,
                Look::FromAnEarlierBoot => {
                    let all = self.all_jobs().map_err(failed)?;
                    let boot = self.boot().map_err(failed)?;
                    self.cleared_of_what_is_over(&all, &boot)
                        .map_err(|error| failed(cannot(&error)))?;
                    break;
                }
                Look::Kept(record) if record.is_over() => {
                    over(record, Event::Forget)?;
                    break;
                }
                Look::Lost(record) if record.state == State::Starting => {
                    over(record, Event::CannotRun)?;
                    break;
                }
                Look::Kept(record) => {
                    folder
                        .ask_to_stop()
                        .map_err(|error| failed(cannot(&error)))?;
                    record
                }
                Look::Orphaned { record, .. } | Look::Lost(record) => {
                    self.end_without_its_supervisor(&folder).map_err(failed)?;
                    record
                }
            };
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
        let all = self.all_jobs()?;
        let boot = self.boot()?;
        let mut names = names_in(&all).map_err(|error| cannot(&error))?;
        names.retain(|name| {
            name.as_str().starts_with(prefix)
                && !matches!(JobFolder::of(&all, name).read(), Ok(Some(record)) if record.boot != boot)
        });
        Ok(names)
    }

    fn job_of_process(&self, pid: u32) -> Option<JobName> {
        let all = self.all_jobs().ok()?;
        let names = names_in(&all).ok().filter(|names| !names.is_empty())?;
        let boot = self.boot().ok()?;
        let group = self.processes.process(pid).ok()??.group?;
        names.into_iter().find(|name| {
            let record = JobFolder::of(&all, name).read().ok().flatten();
            record
                .filter(|record| record.boot == boot && !record.is_over())
                .and_then(|record| record.command)
                .filter(|command| command.pid == group)
                .is_some_and(|command| command.still_runs(&self.processes).unwrap_or(false))
        })
    }

    fn environment(&self) -> Result<BTreeMap<String, String>, Unreachable> {
        Ok(environment_of_every_job())
    }

    fn path_for_a_job(&self, env: &BTreeMap<String, String>) -> JobPath {
        let path = JobPath::or_the_usual(env);
        match &self.mac {
            Some(_) => path.with_the_tools_of_a_mac(home_in(env).as_deref()),
            None => path,
        }
    }

    fn admits(&self) -> &Admits {
        &self.admits
    }

    fn names_other_factories(&self) -> bool {
        self.names_other_factories
    }

    fn memory_available(&self) -> Memory {
        match self.mac_for_memory() {
            Some(mac) => mac.memory_available(DEFAULT_LIMIT),
            None => no_more_than(
                read_meminfo(&self.admits.meminfo(), DEFAULT_LIMIT),
                self.memory_allowed(),
                |allowed| allowed.left,
            ),
        }
    }

    fn memory_pressure(&self) -> Option<MemoryPressure> {
        self.mac_for_memory()
            .map(|mac| mac.memory_pressure(DEFAULT_LIMIT))
    }

    fn memory_total(&self) -> Memory {
        no_more_than(
            read_total(&self.admits.meminfo(), DEFAULT_LIMIT),
            self.memory_allowed(),
            |allowed| allowed.limit,
        )
    }

    fn memory_limit(&self) -> Option<u64> {
        Some(self.memory_allowed().ok()??.limit)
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

    fn asleep(&self, name: &JobName) -> Option<Duration> {
        match self.look(&self.folder_of(name).ok()?).ok()? {
            Look::Absent | Look::FromAnEarlierBoot => None,
            Look::Kept(Record { end: Some(end), .. }) => end.asleep,
            Look::Kept(record) => record
                .asleep
                .map(|asleep| asleep.with_a_sleep_its_supervisor_has_not_seen_yet(call_ended())),
            Look::Orphaned { record, .. } | Look::Lost(record) => {
                record.asleep.map(|asleep| asleep.so_far)
            }
        }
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
        let boot = self.boot()?;
        let names = names_in(&all).map_err(|error| cannot(&error))?;
        let mut unsettled: Vec<(JobName, Option<Record>)> =
            names.into_iter().map(|name| (name, None)).collect();
        let mut promised = Vec::new();
        while !unsettled.is_empty() {
            let mut read = Vec::new();
            for (name, before) in unsettled.drain(..) {
                if let Some(record) = record_to_count(&all, &name, &boot)?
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
                } else if !record.is_over() {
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use jiff::Timestamp;
    use machines::supervised_job::State;

    use super::Supervised;
    use crate::asleep::Asleep;
    use crate::supervised_record::{JobFolder, Record, SeenRunning, Started, folder_beside};
    use crate::{End, How, JobName, Observed, Os, Process, Ps};

    const THIS_BOOT: &str = "made-up-boot-2";
    const EARLIER_BOOT: &str = "made-up-boot-1";
    const SEEN_AT: &str = "2026-12-25T10:00:00Z";
    const BEFORE_IT_WAS_SEEN: &str = "Fri Dec 25 09:59:59 2026";
    const LONG_AFTER: &str = "Fri Dec 25 11:00:00 2026";
    const SUPERVISOR: u32 = 4_000_050;
    const COMMAND: u32 = 4_000_060;

    struct World {
        dir: tempfile::TempDir,
        os: Supervised,
        name: JobName,
    }

    impl World {
        fn with(record: &Record, processes: &[(u32, &str, &str)]) -> World {
            let dir = tempfile::tempdir().unwrap();
            let ps = dir.path().join("ps");
            let mut os = Supervised::new().admitting_apart_in(dir.path());
            os.boot = Some(String::from(THIS_BOOT));
            os.processes = Ps::at(&ps);
            let name = JobName::new("wf-1").unwrap();
            let world = World { dir, os, name };
            world.lists(processes);
            world.folder().make(record).unwrap();
            world
        }

        fn lists(&self, processes: &[(u32, &str, &str)]) {
            let rows: Vec<String> = [(1, BEFORE_IT_WAS_SEEN, "init")]
                .iter()
                .chain(processes)
                .map(|(pid, started, command)| format!("{pid} 1 {pid} 10 S {started} {command}\n"))
                .collect();
            let script = format!("#!/bin/sh\ncat <<'END'\n{}END\n", rows.concat());
            crate::write_program(self.dir.path().join("ps"), script).unwrap();
        }

        fn folder(&self) -> JobFolder {
            self.os.folder_of(&self.name).unwrap()
        }

        fn observe(&self) -> Observed {
            self.os.observe(&self.name)
        }

        fn is_named(&self) -> bool {
            self.os.names("wf-").unwrap().contains(&self.name)
        }
    }

    fn seen(pid: u32) -> SeenRunning {
        SeenRunning {
            pid,
            at: SEEN_AT.parse::<Timestamp>().unwrap(),
            started: None,
        }
    }

    fn running_in(boot: &str) -> Record {
        Record {
            state: State::Running,
            boot: boot.to_owned(),
            kept_by: seen(SUPERVISOR),
            command: Some(seen(COMMAND)),
            around: Vec::new(),
            stop_timeout: Duration::from_secs(1),
            promise: BTreeMap::new(),
            memory: None,
            asleep: None,
            end: None,
            lost_at: None,
        }
    }

    const SUPERVISES: (u32, &str, &str) = (SUPERVISOR, BEFORE_IT_WAS_SEEN, "made-up supervisor");
    const RUNS: (u32, &str, &str) = (COMMAND, BEFORE_IT_WAS_SEEN, "made-up job");
    const ANOTHER_PROGRAM: (u32, &str, &str) = (COMMAND, LONG_AFTER, "made-up stranger");

    fn nobody_saw_it_end(seen: &Observed) -> bool {
        matches!(seen, Observed::Lost { why } if why.contains("nobody saw how it ended"))
    }

    #[test]
    fn a_job_runs_as_long_as_its_command_does_whether_its_supervisor_is_there_or_gone() {
        for processes in [&[SUPERVISES, RUNS][..], &[RUNS]] {
            let world = World::with(&running_in(THIS_BOOT), processes);
            let runs = Observed::Running {
                pid: COMMAND,
                memory_in_use: None,
            };
            assert_eq!(world.observe(), runs, "{processes:?}");
            assert!(world.is_named());
        }
    }

    #[test]
    fn a_job_that_ended_with_its_supervisor_is_lost_even_if_another_program_has_its_pid() {
        for processes in [&[][..], &[ANOTHER_PROGRAM]] {
            let world = World::with(&running_in(THIS_BOOT), processes);
            let seen = world.observe();
            assert!(nobody_saw_it_end(&seen), "{seen:?}");
            assert!(world.is_named());
            assert_eq!(world.os.job_of_process(COMMAND), None);
        }
    }

    #[test]
    fn the_time_asleep_is_read_from_the_record_and_one_written_before_it_was_kept_still_reads() {
        const SLEPT: Duration = Duration::from_secs(8 * 60 * 60);
        let looked_at = crate::run::call_ended();
        let slept = Record {
            asleep: Some(Asleep {
                so_far: SLEPT,
                looked_at,
            }),
            ..running_in(THIS_BOOT)
        };
        let ended = Record {
            state: State::Ended,
            end: Some(End {
                how: How::Exited { code: 0 },
                ended_at: Some(looked_at),
                memory_peak: None,
                cpu_ns: None,
                timed_out: false,
                asleep: Some(SLEPT),
            }),
            ..slept.clone()
        };
        for (record, processes) in [
            (&slept, &[SUPERVISES, RUNS][..]),
            (&slept, &[RUNS]),
            (&slept, &[]),
            (&ended, &[]),
        ] {
            let world = World::with(record, processes);
            assert_eq!(world.os.asleep(&world.name), Some(SLEPT), "{processes:?}");
        }

        let world = World::with(&ended, &[]);
        let path = world.folder().path().join("record.json");
        let mut old: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        old.as_object_mut().unwrap().remove("asleep").unwrap();
        let end = old["end"].as_object_mut().unwrap();
        end.remove("asleep").unwrap();
        std::fs::write(&path, old.to_string()).unwrap();
        assert!(matches!(
            world.observe(),
            Observed::Ended(End { asleep: None, .. })
        ));
        assert_eq!(world.os.asleep(&world.name), None);
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "reads from /proc when a process started"
    )]
    fn a_pid_taken_by_another_program_after_the_clock_was_set_back_is_neither_job_nor_supervisor() {
        let now = Process::running(std::process::id()).unwrap();
        let taken = SeenRunning {
            started: Some(Started::AtTick(now.started - 1)),
            ..seen(now.pid)
        };
        let still_there = SeenRunning {
            started: Some(Started::AtTick(now.started)),
            ..taken
        };
        let listed = [(now.pid, BEFORE_IT_WAS_SEEN, "made-up program")];
        let of_command = |command| Record {
            command: Some(command),
            ..running_in(THIS_BOOT)
        };
        let world = World::with(&of_command(taken), &listed);
        assert!(nobody_saw_it_end(&world.observe()));
        assert_eq!(world.os.job_of_process(now.pid), None);

        let world = World::with(&of_command(still_there), &listed);
        assert!(matches!(world.observe(), Observed::Running { pid, .. } if pid == now.pid));
        assert_eq!(world.os.job_of_process(now.pid), Some(world.name.clone()));

        let kept_by_a_stranger = Record {
            kept_by: taken,
            ..running_in(THIS_BOOT)
        };
        let world = World::with(&kept_by_a_stranger, &listed);
        assert!(nobody_saw_it_end(&world.observe()));
    }

    #[test]
    fn a_job_of_an_earlier_boot_is_absent_whatever_runs_with_its_pids_now() {
        for processes in [&[][..], &[ANOTHER_PROGRAM], &[SUPERVISES, RUNS]] {
            let world = World::with(&running_in(EARLIER_BOOT), processes);
            assert_eq!(world.observe(), Observed::Absent, "{processes:?}");
            assert!(!world.is_named());
            assert_eq!(world.os.job_of_process(COMMAND), None);
            world.os.stop(&world.name).unwrap();
            world.os.forget(&world.name, None).unwrap();
            assert_eq!(world.folder().read().unwrap(), None);
        }
    }

    #[test]
    fn a_job_whose_starter_was_killed_still_starts_while_its_supervisor_is_there() {
        let starting = Record {
            state: State::Starting,
            command: None,
            ..running_in(THIS_BOOT)
        };
        let world = World::with(&starting, &[]);
        assert!(nobody_saw_it_end(&world.observe()));
        let supervisor = format!(
            "/a b/wf supervise-job --detached {}",
            world.folder().path().display()
        );
        world.lists(&[(COMMAND, LONG_AFTER, &supervisor)]);
        assert_eq!(world.observe(), Observed::Starting);
        world.lists(&[]);
        world.os.forget(&world.name, None).unwrap();
        assert_eq!(world.observe(), Observed::Absent);
    }

    #[test]
    fn processes_that_cannot_be_listed_leave_a_job_unknown_and_never_lost() {
        let world = World::with(&running_in(THIS_BOOT), &[]);
        let ps = world.dir.path().join("ps");
        crate::write_program(ps, "#!/bin/sh\nexit 3\n").unwrap();
        let seen = world.observe();
        assert!(matches!(seen, Observed::Unknown { .. }), "{seen:?}");
    }

    #[test]
    fn a_record_cut_short_anywhere_is_unknown_with_its_path() {
        let world = World::with(&running_in(THIS_BOOT), &[RUNS]);
        let path = folder_beside(&world.dir.path().join("admission.lock"))
            .join("wf-1")
            .join("record.json");
        let whole = std::fs::read(&path).unwrap();
        for kept in [0, 1, whole.len() / 2, whole.len() - 1] {
            std::fs::write(&path, &whole[..kept]).unwrap();
            let seen = world.observe();
            let names_it = |why: &str| why.contains(path.to_str().unwrap());
            assert!(
                matches!(&seen, Observed::Unknown { why } if names_it(why)),
                "{kept} bytes: {seen:?}"
            );
            assert!(world.is_named());
        }
    }
}

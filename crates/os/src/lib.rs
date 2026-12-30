#![deny(clippy::print_stdout, clippy::print_stderr)]

mod admits;
mod apart;
mod asleep;
mod awake;
mod boot;
mod build;
mod busy;
mod cores;
mod descendants;
mod disk;
mod disk_use;
mod executable;
mod fence;
mod folder_lock;
mod followed;
mod held;
mod job_memory;
mod job_processes;
mod jobs_slice;
mod kept_digests;
mod kept_file;
mod launch;
mod line;
mod listeners;
mod listening;
mod locks;
mod logged;
mod mac;
mod machine_files;
mod machine_folder;
mod machine_name;
mod manager_calls;
mod memory;
mod memory_limit;
mod name;
mod process;
mod processes;
mod program;
mod promised;
mod read;
mod removal;
mod reservation;
mod run;
mod runner;
mod seatbelt;
mod service;
mod services;
mod shared_blocks;
mod show;
mod slot_use;
mod spelled_path;
mod supervised;
mod supervised_record;
mod supervisor;
mod surroundings;
mod systemd;
mod timer;
mod user_manager;
mod with_input;
mod working_folders;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub use crate::admits::{
    ADMISSION_DIR_ENV, Admits, CGROUPS_IN_ITS_FOLDER, MEMINFO_IN_ITS_FOLDER, OTHER_FACTORIES_ENV,
    OTHER_FACTORIES_UNNAMED, RUNTIME_IN_ITS_FOLDER,
};
pub use crate::apart::Apart;
pub use crate::awake::{
    AWAKE_NOT_HELD_EVENT, AWAKE_WHAT, AWAKE_WHO, Awake, SLEEP_TARGET, log_awake_not_held,
    sleep_is_masked, stay_awake,
};
pub use crate::build::{
    BUILD_HEX_DIGITS, BUILD_SHOWN_DIGITS, Build, BuildUnread, RUNNING_IMAGE, ThisBuild,
};
pub use crate::busy::{
    SQLITE_BUSY_FOR, SQLITE_BUSY_RETRY, busy_for_at_most, busy_until, has_waited_long_enough,
    retry_while_busy, wait_while_busy,
};
pub use crate::cores::{
    Cores, LOADAVG, ONLINE, parse_cpu_stat, parse_loadavg, parse_online, read_cores,
};
pub use crate::descendants::{
    Descendants, adopt_orphans, end_descendants, start_nothing_more_and_end_descendants,
    start_nothing_more_and_kill_descendants_for_those_who_wait_on_them,
};
pub use crate::disk::Disk;
pub use crate::disk_use::{DiskUse, DiskWalk, STAT_BLOCK_BYTES};
pub use crate::executable::{ExecutableUnknown, executable, read_executable_at_start};
pub use crate::fence::{
    Host, NO_OWN_NETWORK_EXIT, OWN_NETWORK_GUARD, SHARED_MEMORY, fence_refusal, fenced_command,
    hidden_by_every_fence,
};
pub use crate::folder_lock::{CARGO_LOCKS, FolderHolder, HeldFolder};
pub use crate::held::{
    CGROUPS, EarlierPeak, HeldPeak, InUse, MEMORY_STAT, READINGS_APART, ReadStat, WithFiles,
    parse_memory_stat,
};
pub use crate::jobs_slice::JOBS_SLICE;
pub use crate::kept_digests::DOCTOR_STATE_DIR;
pub use crate::launch::{LAUNCH_LIMITS, LaunchLimits, Placed, STALL_A_CALL_OUTLASTS};
pub use crate::line::{InLine, MemoryHeld, Place, SaidInLine, Ticket};
pub use crate::listeners::{Listeners, listeners_at};
pub use crate::listening::PortHolder;
pub use crate::locks::{
    FlockHolders, PROC_LOCKS, parse_flock_holders, parse_flock_openers, read_flock_holders,
    read_service_of_process,
};
pub use crate::logged::{LOGGED_START_BYTES, LOGGED_WHOLE_BYTES, logged_argv};
pub use crate::mac::{MacPrograms, parse_sysctl, parse_vm_loadavg, parse_vm_stat};
pub use crate::machine_files::MachineFiles;
pub use crate::machine_folder::{System, machine_folder, runtime_dir};
pub use crate::machine_name::machine_name;
pub use crate::manager_calls::{
    MANAGER_JUDGED_OVER, SlowManager, UNANSWERED_CALLS_THAT_SHOW_A_SLOW_MANAGER, UnitsHeld,
};
pub use crate::memory::{AVAILABLE_FIELD, MEMINFO, Memory, MemoryPressure, parse_meminfo};
pub use crate::name::{BadName, JobName};
pub use crate::process::Process;
pub use crate::processes::{
    ListedProcess, Processes, ProcessesUnread, Ps, START_READ_LATE_BY_AT_MOST, StartedProcess,
    parse_ps,
};
pub use crate::program::{
    FoundProgram, NO_EXECUTABLE_FOUND, NOT_EXECUTED_EXIT, find_program, find_program_from,
    missing_program, write_program, write_program_with_mode,
};
pub use crate::promised::{
    ADMISSION_LOCK, ADMISSION_WAIT, ADMITTED_IN_ENV, Admission, Curve, Gate, JOB_PREFIX,
    LAUNCHED_AT_ENV, MEMORY_EARLIER_CURVE_ENV, MEMORY_EARLIER_HELD_ENV, MEMORY_EARLIER_PEAK_ENV,
    MEMORY_NEEDED_ENV, NotAdmitted, PROMISE_ENV, PROMISED_PROPERTIES, Promised, SLOTS_ENV,
    parse_promised,
};
pub use crate::read::{READ_LIMITS, ReadLimits};
pub use crate::removal::remove_tree;
pub use crate::reservation::{Reservation, Reserved};
pub use crate::run::{
    Ran, RanInAGroup, RunError, call_began, run, run_given_only, run_in_a_group, version_of,
    version_on_path,
};
pub use crate::runner::{
    A_JOB_RUNNER, JobRunner, RunnerKind, SANDBOX_EXEC_EXIT_CODES, SERVICE_MANAGER,
    runner_in_a_word, runner_of_kind, stand_in_for_the_job_runner,
    what_stands_in_for_the_job_runner,
};
pub use crate::seatbelt::sandbox_profile;
pub use crate::service::{
    InstallError, Installed, LOOK_AGAIN_EXIT, Lingering, RESTART_AFTER_SECS,
    RESTART_AT_MOST_AFTER_SECS, RESTART_STEPS, Service, WAIT_FOR_OWNER_EXIT, systemd_unit_env,
    systemd_unit_text,
};
pub use crate::services::{ServiceSeen, ServiceState};
pub use crate::shared_blocks::copy_sharing_blocks;
pub use crate::show::{
    CPU_PROPERTY, IN_USE_PROPERTIES, SHOWN_PROPERTIES, STOP_TIMEOUT_PROPERTY, parse_cpu_used,
    parse_held, parse_show, parse_stop_timeout,
};
pub use crate::slot_use::{HOLDS_ENV, HeldFor, INSIDE_HOLD_ENV, SlotUse};
pub use crate::spelled_path::{
    LetterCase, has_checkout, is_same_folder, place_in, try_has_checkout,
    where_it_is_even_if_a_link, where_it_is_or_would_be,
};
pub use crate::supervised::{JOB_SUPERVISOR, Supervised};
pub use crate::supervisor::{DETACHED, SUPERVISE_JOB, supervise_job};
pub use crate::surroundings::{
    FROM_THE_CALLER, JobPath, OPEN_FILES, PATH, job_tmpdir_path, new_job_tmpdir,
};
pub use crate::systemd::{
    DEFAULT_LIMIT, OOM_SCORE_ADJUST, SANDBOX_PROPERTIES, SETUP_EXIT_CODES, STOP_TIMED_OUT_KILLS,
    Systemd, start_args,
};
pub use crate::timer::{TimedCommand, timed_service_text, timer_unit, timer_unit_text};
pub use crate::user_manager::why_there_is_no_user_manager;
pub use crate::with_input::{EndWithInput, EndedWithInput, KeptOutput, RunsWithInput, WithInput};
pub use crate::working_folders::working_folders;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobSpec {
    pub name: JobName,
    pub command: Vec<String>,
    pub dir: PathBuf,
    pub env: BTreeMap<String, String>,
    pub output: PathBuf,
    pub memory_max: Option<u64>,
    pub memory_needed: Option<u64>,
    pub memory_earlier_peak: Option<EarlierPeak>,
    pub memory_earlier_curve: Option<Curve>,
    pub cpu_weight: Option<u32>,
    pub launched_at: jiff::Timestamp,
    pub slots: Vec<String>,
    pub slot_use: SlotUse,
    pub stop_timeout: Duration,
    pub time_limit: Option<Duration>,
    pub until_stopped: bool,
    pub keeps_awake: bool,
    pub sandbox: Option<Sandbox>,
}

impl JobSpec {
    pub fn command_in_dir(&self) -> Vec<OsString> {
        let mut words = self.command.iter().map(OsString::from);
        let program = words
            .next()
            .map(|program| program_in_dir(&program, &self.dir));
        program.into_iter().chain(words).collect()
    }
}

fn program_in_dir(program: &OsString, dir: &Path) -> OsString {
    let path = Path::new(program);
    let has_slash = program.as_encoded_bytes().contains(&b'/');
    if has_slash && path.is_relative() {
        dir.join(path).into_os_string()
    } else {
        program.clone()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sandbox {
    pub hidden: Vec<PathBuf>,
    pub writable: Vec<PathBuf>,
    pub read_only: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Observed {
    Unknown {
        why: String,
    },
    Absent,
    NotStarted,
    Starting,
    Running {
        pid: u32,
        memory_in_use: Option<InUse>,
    },
    Ended(End),
    Lost {
        why: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct End {
    pub how: How,
    pub ended_at: Option<jiff::Timestamp>,
    pub memory_peak: Option<u64>,
    pub cpu_ns: Option<u64>,
    pub timed_out: bool,
    pub asleep: Option<Duration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "how", rename_all = "snake_case")]
pub enum How {
    Exited { code: i32 },
    Signaled { signal: i32 },
    OutOfMemory,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{runner} could not be asked: {why}")]
pub struct Unreachable {
    pub runner: &'static str,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NoManager {
    #[error("this machine has no program that asks the service manager: {why}")]
    Missing { why: String },
    #[error(transparent)]
    Refused(Unreachable),
    #[error(transparent)]
    NoAnswer(#[from] Unreachable),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ForgetError {
    #[error("{runner} gave no answer: {why}")]
    NoAnswer { runner: &'static str, why: String },
    #[error("{runner} did not forget it: {why}")]
    Failed { runner: &'static str, why: String },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StartError {
    #[error("a job needs a command to run, and {0} has none")]
    EmptyCommand(JobName),
    #[error("{runner} refused to start {name}: {message}")]
    Refused {
        runner: &'static str,
        name: JobName,
        message: String,
    },
    #[error("{runner} could not start {name} inside the fence outside its tree: {message}")]
    SandboxRefused {
        runner: &'static str,
        name: JobName,
        message: String,
    },
    #[error("{runner} was not asked to start {name}: {message}")]
    NotAsked {
        runner: &'static str,
        name: JobName,
        message: String,
    },
    #[error(transparent)]
    Unreachable(#[from] Unreachable),
}

pub trait Os {
    fn runner_name(&self) -> &'static str;
    fn picked_now(&self) -> Option<&dyn Os> {
        None
    }
    fn running_image(&self) -> &Path {
        Path::new(crate::RUNNING_IMAGE)
    }
    fn start(&self, spec: &JobSpec) -> Result<(), StartError>;
    fn observe(&self, name: &JobName) -> Observed;
    fn find_program(&self, dir: &Path, program: &str, path: Option<&str>) -> FoundProgram {
        find_program_from(dir, program, path)
    }
    fn path_for_a_job(&self, env: &BTreeMap<String, String>) -> JobPath {
        JobPath::as_given(env)
    }
    fn stop(&self, name: &JobName) -> Result<(), Unreachable>;
    fn forget(&self, name: &JobName, stop_timeout: Option<Duration>) -> Result<(), ForgetError>;
    fn names(&self, prefix: &str) -> Result<Vec<JobName>, Unreachable>;
    fn job_of_process(&self, pid: u32) -> Option<JobName>;
    fn environment(&self) -> Result<BTreeMap<String, String>, Unreachable>;
    fn admits(&self) -> &Admits;
    fn memory_available(&self) -> Memory;
    fn memory_pressure(&self) -> Option<MemoryPressure> {
        None
    }
    fn memory_total(&self) -> Memory;
    fn memory_limit(&self) -> Option<u64> {
        None
    }
    fn disk(&self, dir: &Path) -> Result<Disk, String> {
        Disk::read(dir)
    }
    fn who_listens(&self, ports: &BTreeSet<u16>) -> Result<BTreeMap<u16, PortHolder>, String> {
        crate::listening::who_listens(ports)
    }
    fn cores(&self) -> Cores;
    fn cpu_used_by_all(&self) -> Result<Duration, String> {
        Err(String::from(CPU_OF_ALL_UNSUPPORTED))
    }
    fn memory_held(&self, name: &JobName) -> Memory;
    fn cpu_used(&self, name: &JobName) -> Result<Option<Duration>, Unreachable>;
    fn asleep(&self, name: &JobName) -> Option<Duration>;
    fn waits_for_folder(&self, name: &JobName) -> Result<Option<HeldFolder>, String>;
    fn held_peak(&self, name: &JobName) -> Option<HeldPeak>;
    fn keep_held_peak(&self, name: &JobName, peak: Option<HeldPeak>) -> Result<(), Unreachable>;
    fn promised(&self) -> Result<Vec<Promised>, Unreachable>;
    fn reserved(&self) -> Result<Vec<Reserved>, Unreachable>;
    fn line(&self) -> Result<Vec<InLine>, Unreachable>;
    fn admission(&self) -> Result<Admission, NotAdmitted>;
    fn names_other_factories(&self) -> bool {
        true
    }
    fn manager_answers(&self) -> Result<(), NoManager> {
        Err(NoManager::NoAnswer(Unreachable {
            runner: self.runner_name(),
            why: String::from(SERVICES_UNSUPPORTED),
        }))
    }
    fn slow_manager(&self) -> Option<SlowManager> {
        None
    }
    fn units_held(&self) -> Result<UnitsHeld, Unreachable> {
        Err(Unreachable {
            runner: self.runner_name(),
            why: String::from(SERVICES_UNSUPPORTED),
        })
    }
    fn install_service(&self, service: &Service) -> Result<Installed, InstallError> {
        Err(InstallError::Unreachable(Unreachable {
            runner: self.runner_name(),
            why: format!("{SERVICES_UNSUPPORTED}: cannot install {}", service.name),
        }))
    }
    fn service_env(
        &self,
        name: &JobName,
    ) -> Result<Option<BTreeMap<String, String>>, InstallError> {
        Err(InstallError::Unreachable(Unreachable {
            runner: self.runner_name(),
            why: format!("{SERVICES_UNSUPPORTED}: cannot read {name}"),
        }))
    }
    fn services(&self, _prefix: &str) -> Result<Vec<ServiceSeen>, Unreachable> {
        Err(Unreachable {
            runner: self.runner_name(),
            why: String::from(SERVICES_UNSUPPORTED),
        })
    }
    fn start_service(&self, name: &JobName, restart: bool) -> Result<(), Unreachable> {
        let verb = if restart { "restart" } else { "start" };
        Err(Unreachable {
            runner: self.runner_name(),
            why: format!("{SERVICES_UNSUPPORTED}: cannot {verb} {name}"),
        })
    }
    fn disable_service(&self, name: &JobName) -> Result<(), Unreachable> {
        Err(Unreachable {
            runner: self.runner_name(),
            why: format!("{SERVICES_UNSUPPORTED}: cannot disable {name}"),
        })
    }
    fn remove_service(&self, name: &JobName) -> Result<(), InstallError> {
        Err(InstallError::Unreachable(Unreachable {
            runner: self.runner_name(),
            why: format!("{SERVICES_UNSUPPORTED}: cannot remove {name}"),
        }))
    }
    fn set_timer(&self, timed: &TimedCommand) -> Result<(), InstallError> {
        Err(InstallError::Unreachable(Unreachable {
            runner: self.runner_name(),
            why: format!(
                "{SERVICES_UNSUPPORTED}: cannot set the timer {}",
                timed.name
            ),
        }))
    }
    fn remove_timer(&self, name: &JobName) -> Result<(), InstallError> {
        Err(InstallError::Unreachable(Unreachable {
            runner: self.runner_name(),
            why: format!("{SERVICES_UNSUPPORTED}: cannot remove the timer {name}"),
        }))
    }
    fn lingering(&self) -> Lingering {
        Lingering::Unknown {
            why: String::from(SERVICES_UNSUPPORTED),
        }
    }
}

pub const CPU_OF_ALL_UNSUPPORTED: &str =
    "this OS does not say how much processor time everything on it used";

pub const SERVICES_UNSUPPORTED: &str = "this OS has no persistent services";

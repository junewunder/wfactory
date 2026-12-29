use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::awake::log_flag_that_only_a_mac_heeds;
use crate::cores::{Cores, LOADAVG, ONLINE, parse_cpu_stat, read_cores};
use crate::fence::{Host, fence_refusal, fenced_command};
use crate::folder_lock::read_held_folder;
use crate::followed::Followed;
use crate::held::{
    CGROUPS, HeldPeak, MEMORY_STAT, held_peaks_beside, read_held_peak, write_held_peak,
};
use crate::jobs_slice::{JOBS_SLICE, JobsSlice};
use crate::launch::{LAUNCH_LIMITS, Launch, LaunchLimits, Placed};
use crate::line::{line_beside, read_line};
use crate::locks::{JobLikeService, read_job_like_services_of_process};
use crate::manager_calls::ManagerCalls;
use crate::memory::{read_meminfo, read_total, read_within};
use crate::memory_limit::{AllowedOrNot, OF_THE_MOUNT_ALONE, allowed_in, no_more_than};
use crate::program::{FoundProgram, find_program};
use crate::promised::{
    ADMISSION_WAIT, ADMITTED_IN_ENV, JOB_PREFIX, PROMISE_ENV, PROMISED_PROPERTIES, parse_promised,
};
use crate::read::{READ_LIMITS, ReadLimits, read};
use crate::reservation::{read_reservations, reservations_beside};
use crate::run::{BEFORE_THE_JOBS_COMMAND, Ran, RunError, call_began, call_ended, run};
use crate::services::{SERVICE_PROPERTIES, parse_services};
use crate::show::{
    CONTROL_GROUP_PROPERTY, CPU_PROPERTY, IN_USE_PROPERTIES, SHOWN_PROPERTIES,
    STOP_TIMEOUT_PROPERTY, parse_cpu_used, parse_held, parse_show, parse_stop_timeout,
};
use crate::{
    ADMISSION_DIR_ENV, Admission, Admits, ForgetError, HeldFolder, InLine, InstallError, Installed,
    JobName, JobSpec, Lingering, Memory, NoManager, NotAdmitted, OTHER_FACTORIES_ENV, Observed, Os,
    Promised, Reserved, SERVICE_MANAGER, Service, ServiceSeen, SlowManager, StartError,
    TimedCommand, UnitsHeld, Unreachable, systemd_unit_env, systemd_unit_text, timed_service_text,
    timer_unit, timer_unit_text,
};

pub const DEFAULT_LIMIT: Duration = Duration::from_secs(5);

const OBSERVE: [&str; 4] = ["show", "--timestamp=us+utc", "-p", SHOWN_PROPERTIES];

const NOT_LOADED: &str = "not loaded";

const LEFT_LOADED_PROPERTIES: &str = "LoadState,ActiveState";

const LOADED_AN_EARLIER_FILE: &str = "NeedDaemonReload";

const UNLOAD_POLL: Duration = Duration::from_millis(50);

const UNLOAD_LOOKS: u32 = 10;

pub const STOP_TIMED_OUT_KILLS: &str = "WatchdogSignal=SIGKILL";

const STAYS_ONCE_ENDED: &str = "RemainAfterExit=yes";

const TELLS_WHO_STARTED_IT: &str =
    "Transient,RemainAfterExit,OOMScoreAdjust,WatchdogSignal,ControlGroup";

const SHOWN_OF_EVERY_JOB: [&str; 4] = [
    "Transient=yes",
    STAYS_ONCE_ENDED,
    OOM_SCORE_ADJUST,
    "WatchdogSignal=9",
];

pub const SANDBOX_PROPERTIES: [&str; 4] = [
    "PrivateUsers=yes",
    "PrivateTmp=yes",
    "PrivateNetwork=yes",
    "PrivateIPC=yes",
];

pub const SETUP_EXIT_CODES: std::ops::RangeInclusive<i32> = 200..=245;

#[derive(Debug, Clone)]
pub struct Systemd {
    pub(crate) systemctl: PathBuf,
    pub(crate) systemd_run: PathBuf,
    meminfo: Option<PathBuf>,
    cgroups: PathBuf,
    loadavg: PathBuf,
    cores_online: PathBuf,
    admits: Admits,
    names_other_factories: bool,
    limit: Duration,
    in_time: Duration,
    read_limits: ReadLimits,
    pub(crate) launch_limits: LaunchLimits,
    unit_dir: Option<PathBuf>,
    linger_dir: PathBuf,
    followed: Followed,
    pub(crate) jobs_slice: JobsSlice,
}

pub const OOM_SCORE_ADJUST: &str = "OOMScoreAdjust=500";

pub const LINGER_DIR: &str = "/var/lib/systemd/linger";

const MANAGER_VERSION: &str = "Version";

const UNITS_HELD: &str = "NNames";
const UNITS_FAILED: &str = "NFailedUnits";

impl Default for Systemd {
    fn default() -> Systemd {
        Systemd {
            systemctl: PathBuf::from("systemctl"),
            systemd_run: PathBuf::from("systemd-run"),
            meminfo: None,
            cgroups: PathBuf::from(CGROUPS),
            loadavg: PathBuf::from(LOADAVG),
            cores_online: PathBuf::from(ONLINE),
            admits: Admits::asked(std::env::var_os(ADMISSION_DIR_ENV)),
            names_other_factories: std::env::var_os(OTHER_FACTORIES_ENV).is_none(),
            limit: DEFAULT_LIMIT,
            in_time: DEFAULT_LIMIT,
            read_limits: READ_LIMITS,
            launch_limits: LAUNCH_LIMITS,
            unit_dir: None,
            linger_dir: PathBuf::from(LINGER_DIR),
            followed: Followed::default(),
            jobs_slice: JobsSlice::default(),
        }
    }
}

impl Systemd {
    pub fn new() -> Systemd {
        Systemd::default()
    }

    pub fn with_systemctl(mut self, program: impl Into<PathBuf>) -> Systemd {
        self.systemctl = program.into();
        self
    }

    pub fn with_systemd_run(mut self, program: impl Into<PathBuf>) -> Systemd {
        self.systemd_run = program.into();
        self
    }

    fn meminfo(&self) -> PathBuf {
        self.meminfo
            .clone()
            .unwrap_or_else(|| self.admits.meminfo())
    }

    fn memory_allowed_to_every_service(&self) -> AllowedOrNot {
        self.admits
            .memory_allowed_to_a_given_world()
            .unwrap_or_else(|| allowed_in(&self.cgroups, OF_THE_MOUNT_ALONE))
    }

    pub fn with_meminfo(mut self, path: impl Into<PathBuf>) -> Systemd {
        self.meminfo = Some(path.into());
        self
    }

    pub fn with_cgroups(mut self, dir: impl Into<PathBuf>) -> Systemd {
        self.cgroups = dir.into();
        self
    }

    pub fn with_loadavg(mut self, path: impl Into<PathBuf>) -> Systemd {
        self.loadavg = path.into();
        self
    }

    pub fn with_cores_online(mut self, path: impl Into<PathBuf>) -> Systemd {
        self.cores_online = path.into();
        self
    }

    pub fn with_runtime_systemd_unit_dir(mut self, dir: impl Into<PathBuf>) -> Systemd {
        self.unit_dir = Some(dir.into());
        self
    }

    pub fn with_linger_dir(mut self, dir: impl Into<PathBuf>) -> Systemd {
        self.linger_dir = dir.into();
        self
    }

    pub fn service_starts(&self, name: &JobName, program: &str) -> Result<bool, InstallError> {
        let path = self.unit_dir()?.join(name.systemd_unit());
        let text = std::fs::read_to_string(&path).map_err(|error| InstallError::File {
            what: "read",
            path,
            why: error.to_string(),
        })?;
        Ok(crate::service::starts_with_program(&text, program))
    }

    pub fn forget_failed_starts(&self, name: &JobName) -> Result<(), Unreachable> {
        self.unit_call(&["reset-failed"], name)
    }

    fn unit_dir(&self) -> Result<PathBuf, InstallError> {
        if let Some(dir) = &self.unit_dir {
            return Ok(dir.clone());
        }
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
            .ok_or_else(|| InstallError::File {
                what: "find the user unit folder for",
                path: PathBuf::from("~/.config/systemd/user"),
                why: String::from("neither XDG_CONFIG_HOME nor HOME is set"),
            })?;
        Ok(config.join("systemd").join("user"))
    }

    pub fn admitting_apart_in(mut self, dir: impl Into<PathBuf>) -> Systemd {
        self.admits = Admits::asked(Some(dir.into().into_os_string()));
        self
    }

    pub fn with_limit(mut self, limit: Duration) -> Systemd {
        self.limit = limit;
        self.with_read_limits(ReadLimits::each(limit))
            .with_launch_limits(LaunchLimits::each(limit))
    }

    pub fn counting_calls_unanswered_within(mut self, in_time: Duration) -> Systemd {
        self.in_time = in_time;
        self
    }

    pub fn with_read_limits(mut self, limits: ReadLimits) -> Systemd {
        self.read_limits = limits;
        self
    }

    pub fn with_launch_limits(mut self, limits: LaunchLimits) -> Systemd {
        self.launch_limits = limits;
        self
    }

    pub(crate) fn observe_in_one_try(&self, name: &JobName, limit: Duration) -> Observed {
        let unit = name.systemd_unit();
        self.observed(&unit, self.systemctl_within(&OBSERVE, &unit, limit))
    }

    fn observed(&self, unit: &str, ran: Result<Ran, RunError>) -> Observed {
        match ran {
            Err(error) => Observed::Unknown { why: error.why() },
            Ok(ran) if !ran.succeeded() => Observed::Unknown {
                why: refusal(&format!("systemctl show {unit}"), &ran),
            },
            Ok(ran) => parse_show(&ran.stdout, &|group| self.memory_stat_of(group)),
        }
    }

    fn memory_stat_of(&self, control_group: &str) -> Result<String, String> {
        let dir = self.cgroups.join(control_group.trim_start_matches('/'));
        read_within(&dir.join(MEMORY_STAT), self.limit)
    }

    fn held_peaks(&self) -> Result<PathBuf, Unreachable> {
        Ok(held_peaks_beside(&self.admits.lock()?))
    }

    fn systemctl(&self, args: &[&str], unit: &str) -> Result<Ran, Unreachable> {
        self.asked(&self.systemctl, &user_args(args, unit), self.limit)
            .map_err(unanswered)
    }

    pub(crate) fn systemctl_within(
        &self,
        args: &[&str],
        unit: &str,
        limit: Duration,
    ) -> Result<Ran, RunError> {
        run(&self.systemctl, &user_args(args, unit), limit)
    }

    fn has_no_systemctl(&self) -> bool {
        let path = std::env::var("PATH").ok();
        find_program(&self.systemctl, path.as_deref()) == FoundProgram::Nowhere
    }

    fn systemctl_reads(&self, args: &[&str], unit: &str) -> Result<Ran, RunError> {
        let args = user_args(args, unit);
        read(
            |limit| self.asked(&self.systemctl, &args, limit),
            self.read_limits,
        )
    }

    pub(crate) fn asked(
        &self,
        program: &Path,
        args: &[OsString],
        limit: Duration,
    ) -> Result<Ran, RunError> {
        let began = call_began();
        let ran = run(program, args, limit);
        let took = began.elapsed();
        if let Ok(calls) = self.manager_calls() {
            calls.heard(&ran, (took, limit), self.in_time, call_ended());
        }
        ran
    }

    fn manager_calls(&self) -> Result<ManagerCalls, Unreachable> {
        Ok(ManagerCalls::beside(&self.admits.lock()?))
    }

    fn forget_call(
        &self,
        args: &[&str],
        name: &JobName,
        limit: Duration,
    ) -> Result<(), ForgetError> {
        let unit = name.systemd_unit();
        let ran = self
            .systemctl_within(args, &unit, limit)
            .map_err(not_forgotten)?;
        if ran.succeeded() || ran.stderr.contains(NOT_LOADED) {
            Ok(())
        } else {
            Err(ForgetError::Failed {
                runner: SERVICE_MANAGER,
                why: refusal(&format!("systemctl {} {unit}", args.join(" ")), &ran),
            })
        }
    }

    fn stop_timeout_of(&self, name: &JobName) -> Result<Duration, ForgetError> {
        let unit = name.systemd_unit();
        let ran = self
            .systemctl_reads(&["show", "-p", STOP_TIMEOUT_PROPERTY], &unit)
            .map_err(not_forgotten)?;
        if !ran.succeeded() {
            return Err(ForgetError::Failed {
                runner: SERVICE_MANAGER,
                why: refusal(&format!("systemctl show {unit}"), &ran),
            });
        }
        Ok(parse_stop_timeout(&ran.stdout).unwrap_or(self.limit))
    }

    fn unit_call(&self, args: &[&str], name: &JobName) -> Result<(), Unreachable> {
        let unit = name.systemd_unit();
        let ran = self.systemctl(args, &unit)?;
        if ran.succeeded() || ran.stderr.contains(NOT_LOADED) {
            Ok(())
        } else {
            Err(Unreachable {
                runner: SERVICE_MANAGER,
                why: refusal(&format!("systemctl {} {unit}", args.join(" ")), &ran),
            })
        }
    }

    fn write_unit_file(
        &self,
        unit: &str,
        text: &str,
    ) -> Result<(Installed, Option<String>), InstallError> {
        let dir = self.unit_dir()?;
        let path = dir.join(unit);
        let (installed, before) = match std::fs::read_to_string(&path) {
            Ok(found) if found == text => return Ok((Installed::Unchanged, None)),
            Ok(found) => (Installed::Changed, Some(found)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Installed::New, None),
            Err(error) => return Err(unit_file_error("read", &path)(error)),
        };
        std::fs::create_dir_all(&dir).map_err(unit_file_error("create", &dir))?;
        let partial = dir.join(format!(".{unit}.partial"));
        std::fs::write(&partial, text).map_err(unit_file_error("write", &partial))?;
        std::fs::rename(&partial, &path).map_err(unit_file_error("write", &path))?;
        Ok((installed, before))
    }

    fn ask_of_unit(&self, args: &[&str], unit: &str) -> Result<(), Unreachable> {
        let ran = self.systemctl(args, unit)?;
        if ran.succeeded() || ran.stderr.contains(NOT_LOADED) {
            return Ok(());
        }
        Err(Unreachable {
            runner: SERVICE_MANAGER,
            why: refusal(&format!("systemctl {} {unit}", args.join(" ")), &ran),
        })
    }

    fn enabling<'a>(&self, verb: &'a str) -> Vec<&'a str> {
        let mut args = vec![verb, "--no-reload", "--quiet"];
        if self.unit_dir.is_some() {
            args.push("--runtime");
        }
        args
    }

    fn reload(&self) -> Result<(), Unreachable> {
        let ran = self.systemctl(&[], "daemon-reload")?;
        if ran.succeeded() {
            Ok(())
        } else {
            Err(Unreachable {
                runner: SERVICE_MANAGER,
                why: refusal("systemctl daemon-reload", &ran),
            })
        }
    }

    fn loaded_an_earlier_file(&self, name: &JobName) -> Result<bool, Unreachable> {
        let unit = name.systemd_unit();
        let ran = self
            .systemctl_reads(&["show", "-p", LOADED_AN_EARLIER_FILE], &unit)
            .map_err(unanswered)?;
        if !ran.succeeded() {
            return Err(Unreachable {
                runner: SERVICE_MANAGER,
                why: refusal(&format!("systemctl show {unit}"), &ran),
            });
        }
        Ok(ran
            .stdout
            .trim()
            .strip_prefix(LOADED_AN_EARLIER_FILE)
            .is_some_and(|answer| answer == "=yes"))
    }

    fn started(&self, service: &JobLikeService) -> bool {
        let unit = service.name.systemd_unit();
        self.systemctl_reads(&["show", "-p", TELLS_WHO_STARTED_IT], &unit)
            .is_ok_and(|ran| {
                ran.succeeded()
                    && is_shown_as_a_job(&ran.stdout)
                    && is_shown_in(&service.control_group, &ran.stdout)
            })
    }

    fn until_unloaded(&self, name: &JobName) -> Result<(), ForgetError> {
        let unit = name.systemd_unit();
        let mut looks_left = UNLOAD_LOOKS;
        let mut failure_kept = true;
        loop {
            let ran = self
                .systemctl_reads(&["show", "-p", LEFT_LOADED_PROPERTIES], &unit)
                .map_err(not_forgotten)?;
            if !ran.succeeded() {
                return Err(ForgetError::Failed {
                    runner: SERVICE_MANAGER,
                    why: refusal(&format!("systemctl show {unit}"), &ran),
                });
            }
            let shows = |property: &str| ran.stdout.lines().any(|line| line == property);
            if shows("LoadState=not-found") {
                return Ok(());
            }
            if failure_kept && shows("ActiveState=failed") {
                self.forget_call(&["reset-failed"], name, self.limit)?;
                failure_kept = false;
                continue;
            }
            if looks_left == 0 {
                return Err(ForgetError::Failed {
                    runner: SERVICE_MANAGER,
                    why: format!(
                        "{unit} stopped but was still loaded after {UNLOAD_LOOKS} more looks {UNLOAD_POLL:?} apart: {}",
                        ran.stdout.trim().replace('\n', " ")
                    ),
                });
            }
            looks_left -= 1;
            std::thread::sleep(UNLOAD_POLL);
        }
    }
}

fn is_shown_as_a_job(shown: &str) -> bool {
    SHOWN_OF_EVERY_JOB
        .iter()
        .all(|wanted| shown.lines().any(|line| line == *wanted))
}

fn is_shown_in(control_group: &Path, shown: &str) -> bool {
    shown
        .lines()
        .filter_map(|line| line.strip_prefix(CONTROL_GROUP_PROPERTY)?.strip_prefix('='))
        .any(|group| Path::new(group) == control_group)
}

fn user_args(args: &[&str], unit: &str) -> Vec<OsString> {
    ["--user"]
        .iter()
        .chain(args)
        .chain([&unit])
        .map(OsString::from)
        .collect()
}

pub(crate) fn refusal(what: &str, ran: &Ran) -> String {
    let code = ran.code.map_or_else(
        || String::from("a signal"),
        |code| format!("exit code {code}"),
    );
    format!("{what} failed with {code}: {}", ran.stderr.trim())
}

fn is_same_folder(one: &Path, other: &Path) -> bool {
    let resolved = |dir: &Path| std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    resolved(one) == resolved(other)
}

fn remove_unit_file(file: &Path) -> Result<(), InstallError> {
    match std::fs::remove_file(file) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(unit_file_error("remove", file)(error))
        }
        _ => Ok(()),
    }
}

fn unit_file_error(what: &'static str, path: &Path) -> impl FnOnce(std::io::Error) -> InstallError {
    let path = path.to_path_buf();
    move |error| InstallError::File {
        what,
        path,
        why: error.to_string(),
    }
}

fn quoted(path: &Path) -> String {
    format!("\"{}\"", path.to_string_lossy())
}

pub fn start_args(
    spec: &JobSpec,
    host: &Host,
    admitted_in: Option<&str>,
    placed: Placed,
    starters_env: impl Fn(&str) -> Option<OsString>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["--user", "--unit", spec.name.as_str(), "--quiet"]
        .into_iter()
        .map(OsString::from)
        .collect();
    if placed == Placed::InJobsSlice {
        args.push(OsString::from(format!("--slice={JOBS_SLICE}")));
    }
    args.push(prefixed("--working-directory=", &spec.dir));
    let apart = admitted_in
        .filter(|_| spec.promises())
        .map(|dir| (ADMITTED_IN_ENV.to_owned(), dir.to_owned()));
    let promise_env: Vec<(String, String)> = apart.into_iter().chain(spec.promise_env()).collect();
    let own = spec
        .env
        .iter()
        .filter(|(key, _)| spec.sandbox.is_none() && !PROMISE_ENV.contains(&key.as_str()));
    let own = own.map(|(key, value)| match starters_env(key) {
        Some(held) if held == value.as_str() => key.clone(),
        _ => format!("{key}={value}"),
    });
    let promised = promise_env
        .iter()
        .map(|(key, value)| format!("{key}={value}"));
    for entry in own.chain(promised) {
        args.push(OsString::from("-E"));
        args.push(OsString::from(entry));
    }
    let mut property = |value: OsString| {
        args.push(OsString::from("-p"));
        args.push(value);
    };
    property(prefixed("StandardOutput=append:", &spec.output));
    property(prefixed("StandardError=append:", &spec.output));
    property(OsString::from(STAYS_ONCE_ENDED));
    property(OsString::from(OOM_SCORE_ADJUST));
    if let Some(weight) = spec.cpu_weight {
        property(OsString::from(format!("CPUWeight={weight}")));
    }
    if let Some(bytes) = spec.memory_max {
        property(OsString::from(format!("MemoryMax={bytes}")));
        property(OsString::from("MemorySwapMax=0"));
    }
    property(OsString::from(format!(
        "TimeoutStopSec={}ms",
        spec.stop_timeout.as_millis()
    )));
    property(OsString::from(STOP_TIMED_OUT_KILLS));
    if let Some(limit) = spec.time_limit {
        property(OsString::from(format!(
            "RuntimeMaxSec={}ms",
            limit.as_millis()
        )));
    }
    if let Some(sandbox) = &spec.sandbox {
        for fixed in SANDBOX_PROPERTIES {
            property(OsString::from(fixed));
        }
        for path in sandbox.hidden.iter().chain(&host.hidden) {
            property(OsString::from(format!(
                "TemporaryFileSystem={}",
                quoted(path)
            )));
        }
        for path in &sandbox.writable {
            property(OsString::from(format!("BindPaths={}", quoted(path))));
        }
        for path in &sandbox.read_only {
            property(OsString::from(format!(
                "BindReadOnlyPaths={}",
                quoted(path)
            )));
        }
    }
    args.push(OsString::from("--expand-environment=no"));
    args.push(OsString::from(BEFORE_THE_JOBS_COMMAND));
    match spec.sandbox {
        Some(_) => args.extend(fenced_command(spec, host)),
        None => args.extend(spec.command_in_dir()),
    }
    args
}

fn prefixed(prefix: &str, path: &Path) -> OsString {
    let mut joined = OsString::from(prefix);
    joined.push(path.as_os_str());
    joined
}

fn unanswered(error: RunError) -> Unreachable {
    error.unreachable(SERVICE_MANAGER)
}

fn not_forgotten(error: RunError) -> ForgetError {
    error.not_forgotten_by(SERVICE_MANAGER)
}

impl Os for Systemd {
    fn runner_name(&self) -> &'static str {
        SERVICE_MANAGER
    }

    fn job_of_process(&self, pid: u32) -> Option<JobName> {
        read_job_like_services_of_process(pid)
            .into_iter()
            .find(|service| self.started(service))
            .map(|service| service.name)
    }

    fn admits(&self) -> &Admits {
        &self.admits
    }

    fn memory_total(&self) -> Memory {
        no_more_than(
            read_total(&self.meminfo(), self.limit),
            self.memory_allowed_to_every_service(),
            |allowed| allowed.limit,
        )
    }

    fn memory_limit(&self) -> Option<u64> {
        Some(self.memory_allowed_to_every_service().ok()??.limit)
    }

    fn names_other_factories(&self) -> bool {
        self.names_other_factories
    }

    fn start(&self, spec: &JobSpec) -> Result<(), StartError> {
        if spec.command.is_empty() {
            return Err(StartError::EmptyCommand(spec.name.clone()));
        }
        if let Some(why) = fence_refusal(spec) {
            return Err(StartError::SandboxRefused {
                runner: SERVICE_MANAGER,
                name: spec.name.clone(),
                message: why,
            });
        }
        let host = match spec.sandbox {
            Some(_) => Host::here().map_err(|why| StartError::SandboxRefused {
                runner: SERVICE_MANAGER,
                name: spec.name.clone(),
                message: why,
            })?,
            None => Host::unfenced(),
        };
        let args = |placed| {
            start_args(spec, &host, self.admits.apart_in(), placed, |name| {
                std::env::var_os(name)
            })
        };
        let refused = match self.launch(&spec.name, &args)? {
            Launch::Answered | Launch::FoundByName => {
                log_flag_that_only_a_mac_heeds(spec);
                return Ok(());
            }
            Launch::Refused(ran) => refusal("systemd-run", &ran),
            Launch::NotAsked(message) => {
                return Err(StartError::NotAsked {
                    runner: SERVICE_MANAGER,
                    name: spec.name.clone(),
                    message,
                });
            }
        };
        if spec.sandbox.is_some() {
            Err(StartError::SandboxRefused {
                runner: SERVICE_MANAGER,
                name: spec.name.clone(),
                message: refused,
            })
        } else {
            Err(StartError::Refused {
                runner: SERVICE_MANAGER,
                name: spec.name.clone(),
                message: refused,
            })
        }
    }

    fn observe(&self, name: &JobName) -> Observed {
        if let Some(running) = self
            .followed
            .still_running(name, &self.cgroups, &|group| self.memory_stat_of(group))
        {
            return running;
        }
        let unit = name.systemd_unit();
        let observed = self.observed(&unit, self.systemctl_reads(&OBSERVE, &unit));
        self.followed.seen(name, &observed);
        observed
    }

    fn stop(&self, name: &JobName) -> Result<(), Unreachable> {
        self.followed.leave(name);
        self.unit_call(&["stop", "--no-block"], name)
    }

    fn forget(&self, name: &JobName, stop_timeout: Option<Duration>) -> Result<(), ForgetError> {
        self.followed.leave(name);
        let stop_timeout = match stop_timeout {
            Some(stop_timeout) => stop_timeout,
            None => self.stop_timeout_of(name)?,
        };
        self.forget_call(&["stop"], name, stop_timeout.saturating_add(self.limit))?;
        self.until_unloaded(name)?;
        if let Err(error) = self.keep_held_peak(name, None) {
            tracing::warn!(name: "os.held_peak_left", job = name.as_str(), why = error.why, "os.held_peak_left");
        }
        Ok(())
    }

    fn names(&self, prefix: &str) -> Result<Vec<JobName>, Unreachable> {
        let pattern = format!("{prefix}*.service");
        let ran = self
            .systemctl_reads(&["list-units", "--all", "--plain", "--no-legend"], &pattern)
            .map_err(unanswered)?;
        if !ran.succeeded() {
            return Err(Unreachable {
                runner: SERVICE_MANAGER,
                why: refusal(&format!("systemctl list-units {pattern}"), &ran),
            });
        }
        let mut names: Vec<JobName> = ran
            .stdout
            .lines()
            .filter_map(|line| line.split_whitespace().next())
            .filter_map(|unit| unit.strip_suffix(".service"))
            .filter(|name| name.starts_with(prefix))
            .filter_map(|name| JobName::new(name).ok())
            .collect();
        names.sort();
        names.dedup();
        Ok(names)
    }

    fn memory_available(&self) -> Memory {
        no_more_than(
            read_meminfo(&self.meminfo(), self.limit),
            self.memory_allowed_to_every_service(),
            |allowed| allowed.left,
        )
    }

    fn cores(&self) -> Cores {
        read_cores(&self.cores_online, &self.loadavg, self.limit)
    }

    fn cpu_used_by_all(&self) -> Result<Duration, String> {
        let file = self.cgroups.join("cpu.stat");
        let text = std::fs::read_to_string(&file)
            .map_err(|error| format!("cannot read {}: {error}", file.display()))?;
        parse_cpu_stat(&text)
    }

    fn memory_held(&self, name: &JobName) -> Memory {
        let unit = name.systemd_unit();
        match self.systemctl_reads(&["show", "-p", IN_USE_PROPERTIES], &unit) {
            Err(error) => Memory::Unknown { why: error.why() },
            Ok(ran) if !ran.succeeded() => Memory::Unknown {
                why: refusal(&format!("systemctl show {unit}"), &ran),
            },
            Ok(ran) => parse_held(&ran.stdout, &|group| self.memory_stat_of(group)),
        }
    }

    fn cpu_used(&self, name: &JobName) -> Result<Option<Duration>, Unreachable> {
        let unit = name.systemd_unit();
        let ran = self
            .systemctl_reads(&["show", "-p", CPU_PROPERTY], &unit)
            .map_err(unanswered)?;
        if !ran.succeeded() {
            return Err(Unreachable {
                runner: SERVICE_MANAGER,
                why: refusal(&format!("systemctl show {unit}"), &ran),
            });
        }
        Ok(parse_cpu_used(&ran.stdout))
    }

    fn asleep(&self, _name: &JobName) -> Option<Duration> {
        None
    }

    fn waits_for_folder(&self, name: &JobName) -> Result<Option<HeldFolder>, String> {
        let processes = self.followed.processes_of(name, &self.cgroups);
        read_held_folder(name, processes.as_deref(), &|pid| self.job_of_process(pid))
    }

    fn promised(&self) -> Result<Vec<Promised>, Unreachable> {
        self.admits.lock()?;
        let pattern = format!("{JOB_PREFIX}*.service");
        let ran = self
            .systemctl_reads(&["show", "-p", PROMISED_PROPERTIES], &pattern)
            .map_err(unanswered)?;
        if !ran.succeeded() {
            return Err(Unreachable {
                runner: SERVICE_MANAGER,
                why: refusal(&format!("systemctl show {pattern}"), &ran),
            });
        }
        let mut promised = parse_promised(&ran.stdout, self.admits.apart_in(), &|group| {
            self.memory_stat_of(group)
        });
        for job in promised.iter_mut().filter(|job| job.started) {
            job.peak = self.held_peak(&job.name);
        }
        Ok(promised)
    }

    fn held_peak(&self, name: &JobName) -> Option<HeldPeak> {
        read_held_peak(&self.held_peaks().ok()?, name)
    }

    fn keep_held_peak(&self, name: &JobName, peak: Option<HeldPeak>) -> Result<(), Unreachable> {
        write_held_peak(&self.held_peaks()?, name, peak)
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

    fn install_service(&self, service: &Service) -> Result<Installed, InstallError> {
        if service.command.is_empty() {
            return Err(InstallError::EmptyCommand(service.name.clone()));
        }
        let path = self.unit_dir()?.join(service.name.systemd_unit());
        let (installed, before) =
            self.write_unit_file(&service.name.systemd_unit(), &systemd_unit_text(service))?;
        let must_reload = match installed {
            Installed::New => false,
            Installed::Changed => true,
            Installed::Unchanged => self.loaded_an_earlier_file(&service.name)?,
        };
        if must_reload && let Err(error) = self.reload() {
            if let Some(before) = before {
                std::fs::write(&path, before).map_err(unit_file_error("restore", &path))?;
            }
            return Err(error.into());
        }
        self.unit_call(&self.enabling("enable"), &service.name)?;
        Ok(installed)
    }

    fn service_env(
        &self,
        name: &JobName,
    ) -> Result<Option<BTreeMap<String, String>>, InstallError> {
        let path = self.unit_dir()?.join(name.systemd_unit());
        match std::fs::read_to_string(&path) {
            Ok(text) => Ok(Some(systemd_unit_env(&text))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(InstallError::File {
                what: "read",
                path,
                why: error.to_string(),
            }),
        }
    }

    fn services(&self, prefix: &str) -> Result<Vec<ServiceSeen>, Unreachable> {
        let path = std::env::var("PATH").ok();
        if find_program(&self.systemctl, path.as_deref()) != FoundProgram::Runnable {
            return Ok(Vec::new());
        }
        let pattern = format!("{prefix}*.service");
        let args = [
            "show",
            "--all",
            "--timestamp=us+utc",
            "-p",
            SERVICE_PROPERTIES,
        ];
        let ran = self.systemctl_reads(&args, &pattern).map_err(unanswered)?;
        if !ran.succeeded() {
            return Err(Unreachable {
                runner: SERVICE_MANAGER,
                why: refusal(&format!("systemctl show {pattern}"), &ran),
            });
        }
        let Ok(installs_in) = self.unit_dir() else {
            return Ok(Vec::new());
        };
        Ok(parse_services(&ran.stdout, prefix, &|unit| {
            is_same_folder(unit.parent()?, &installs_in)
                .then(|| std::fs::read_to_string(unit).unwrap_or_default())
        }))
    }

    fn start_service(&self, name: &JobName, restart: bool) -> Result<(), Unreachable> {
        let verb = if restart { "restart" } else { "start" };
        let unit = name.systemd_unit();
        let ran = self.systemctl(&[verb, "--no-block"], &unit)?;
        if ran.succeeded() {
            Ok(())
        } else {
            Err(Unreachable {
                runner: SERVICE_MANAGER,
                why: refusal(&format!("systemctl {verb} {unit}"), &ran),
            })
        }
    }

    fn disable_service(&self, name: &JobName) -> Result<(), Unreachable> {
        self.unit_call(&self.enabling("disable"), name)
    }

    fn remove_service(&self, name: &JobName) -> Result<(), InstallError> {
        let file = self.unit_dir()?.join(name.systemd_unit());
        if file.symlink_metadata().is_err() {
            return Ok(());
        }
        self.unit_call(&["stop"], name)?;
        self.unit_call(&self.enabling("disable"), name)?;
        remove_unit_file(&file)?;
        Ok(self.reload()?)
    }

    fn set_timer(&self, timed: &TimedCommand) -> Result<(), InstallError> {
        if timed.command.is_empty() {
            return Err(InstallError::EmptyCommand(timed.name.clone()));
        }
        let timer = timer_unit(&timed.name);
        let (service_file, _) =
            self.write_unit_file(&timed.name.systemd_unit(), &timed_service_text(timed))?;
        let (timer_file, _) = self.write_unit_file(&timer, &timer_unit_text(timed))?;
        if [service_file, timer_file].contains(&Installed::Changed) {
            self.reload()?;
        }
        self.ask_of_unit(&self.enabling("enable"), &timer)?;
        self.ask_of_unit(&["restart"], &timer)?;
        Ok(())
    }

    fn remove_timer(&self, name: &JobName) -> Result<(), InstallError> {
        let dir = self.unit_dir()?;
        let timer = timer_unit(name);
        let files = [dir.join(&timer), dir.join(name.systemd_unit())];
        if files.iter().all(|file| !file.exists()) {
            return Ok(());
        }
        self.ask_of_unit(&["stop"], &timer)?;
        self.ask_of_unit(&self.enabling("disable"), &timer)?;
        if let Err(error) = self.ask_of_unit(&["clean", "--what=state"], &timer) {
            tracing::warn!(name: "os.timer_stamp_left", timer, why = error.why, "os.timer_stamp_left");
        }
        files.iter().try_for_each(|file| remove_unit_file(file))
    }

    fn manager_answers(&self) -> Result<(), NoManager> {
        let ran = self
            .systemctl_reads(&["show", "--property"], MANAGER_VERSION)
            .map_err(|error| match error {
                RunError::Failed(why) if self.has_no_systemctl() => NoManager::Missing { why },
                error => NoManager::NoAnswer(unanswered(error)),
            })?;
        if !ran.succeeded() {
            return Err(NoManager::Refused(Unreachable {
                runner: SERVICE_MANAGER,
                why: refusal("systemctl --user show", &ran),
            }));
        }
        let version = ran
            .stdout
            .trim()
            .strip_prefix(MANAGER_VERSION)
            .and_then(|rest| rest.strip_prefix('='));
        match version {
            Some(version) if !version.is_empty() => Ok(()),
            _ => Err(NoManager::NoAnswer(Unreachable {
                runner: SERVICE_MANAGER,
                why: format!("systemctl --user show gave no {MANAGER_VERSION}"),
            })),
        }
    }

    fn slow_manager(&self) -> Option<SlowManager> {
        self.manager_calls().ok()?.slow()
    }

    fn units_held(&self) -> Result<UnitsHeld, Unreachable> {
        let asked = format!("{UNITS_HELD},{UNITS_FAILED}");
        let ran = self
            .systemctl_reads(&["show", "--property"], &asked)
            .map_err(unanswered)?;
        if !ran.succeeded() {
            return Err(Unreachable {
                runner: SERVICE_MANAGER,
                why: refusal("systemctl --user show", &ran),
            });
        }
        let count = |property: &str| {
            ran.stdout
                .lines()
                .find_map(|line| line.strip_prefix(property)?.strip_prefix('='))
                .and_then(|count| count.trim().parse().ok())
                .ok_or_else(|| Unreachable {
                    runner: SERVICE_MANAGER,
                    why: format!("systemctl --user show gave no number of {property}"),
                })
        };
        let units = UnitsHeld {
            units: count(UNITS_HELD)?,
            failed: count(UNITS_FAILED)?,
            counted_at: call_ended(),
        };
        self.manager_calls()?.counted(units);
        Ok(units)
    }

    fn environment(&self) -> Result<BTreeMap<String, String>, Unreachable> {
        let ran = self
            .systemctl_reads(&[], "show-environment")
            .map_err(unanswered)?;
        if !ran.succeeded() {
            return Err(Unreachable {
                runner: SERVICE_MANAGER,
                why: refusal("systemctl show-environment", &ran),
            });
        }
        Ok(ran
            .stdout
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect())
    }

    fn lingering(&self) -> Lingering {
        let Some(user) = std::env::var_os("USER").or_else(|| std::env::var_os("LOGNAME")) else {
            return Lingering::Unknown {
                why: String::from("neither USER nor LOGNAME is set"),
            };
        };
        match std::fs::exists(self.linger_dir.join(user)) {
            Ok(true) => Lingering::On,
            Ok(false) => Lingering::Off,
            Err(error) => Lingering::Unknown {
                why: error.to_string(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ffi::OsString;
    use std::path::PathBuf;
    use std::time::Duration;

    use super::start_args;
    use crate::jobs_slice::{JOBS_SLICE, WEIGHT_OF_A_USUAL_UNIT, slice_weight_args};
    use crate::launch::Placed;
    use crate::{Curve, EarlierPeak, Host, JobName, JobSpec, Sandbox, fence_refusal};

    #[test]
    fn start_keeps_the_result_caps_memory_carries_its_promise_and_passes_dollars_through() {
        let spec = JobSpec {
            slot_use: Default::default(),
            cpu_weight: Some(400),
            name: JobName::new("wf-1").unwrap(),
            command: vec![
                String::from("sh"),
                String::from("-c"),
                String::from("echo $$"),
            ],
            dir: PathBuf::from("/work"),
            env: BTreeMap::from([
                (String::from("K"), String::from("v w")),
                (String::from("WF_SLOTS"), String::from("inherited")),
                (String::from("WF_LAUNCHED_AT"), String::from("inherited")),
                (String::from("WF_ADMITTED_IN"), String::from("inherited")),
                (
                    String::from("WF_MEMORY_EARLIER_PEAK"),
                    String::from("inherited"),
                ),
                (
                    String::from("WF_MEMORY_EARLIER_CURVE"),
                    String::from("inherited"),
                ),
                (
                    String::from("WF_MEMORY_EARLIER_HELD"),
                    String::from("inherited"),
                ),
            ]),
            output: PathBuf::from("/out/1.out"),
            memory_max: Some(512),
            memory_needed: Some(1024),
            memory_earlier_peak: Some(EarlierPeak {
                bytes: 300,
                counts_files: false,
            }),
            memory_earlier_curve: Curve::of([(0, 300), (1, 200), (4, 40)]),
            launched_at: jiff::Timestamp::from_millisecond(1_800_000_000_123).unwrap(),
            until_stopped: false,
            keeps_awake: false,
            slots: vec![String::from("heavy"), String::from("gpu")],
            stop_timeout: Duration::from_millis(1500),
            time_limit: Some(Duration::from_secs(90)),
            sandbox: None,
        };
        let args: Vec<String> = start_args(
            &spec,
            &Host::unfenced(),
            Some("/tmp/a world"),
            Placed::InJobsSlice,
            holds_nothing,
        )
        .into_iter()
        .map(|arg| arg.into_string().unwrap())
        .collect();
        assert_eq!(
            args,
            [
                "--user",
                "--unit",
                "wf-1",
                "--quiet",
                "--slice=wf.slice",
                "--working-directory=/work",
                "-E",
                "K=v w",
                "-E",
                "WF_ADMITTED_IN=/tmp/a world",
                "-E",
                "WF_MEMORY_NEEDED=1024",
                "-E",
                "WF_MEMORY_EARLIER_PEAK=300",
                "-E",
                "WF_MEMORY_EARLIER_HELD=1",
                "-E",
                "WF_MEMORY_EARLIER_CURVE=0:300,1:200,2:40,5:0",
                "-E",
                "WF_LAUNCHED_AT=1800000000123",
                "-E",
                "WF_SLOTS=heavy,gpu",
                "-p",
                "StandardOutput=append:/out/1.out",
                "-p",
                "StandardError=append:/out/1.out",
                "-p",
                "RemainAfterExit=yes",
                "-p",
                "OOMScoreAdjust=500",
                "-p",
                "CPUWeight=400",
                "-p",
                "MemoryMax=512",
                "-p",
                "MemorySwapMax=0",
                "-p",
                "TimeoutStopSec=1500ms",
                "-p",
                "WatchdogSignal=SIGKILL",
                "-p",
                "RuntimeMaxSec=90000ms",
                "--expand-environment=no",
                "--",
                "sh",
                "-c",
                "echo $$",
            ]
        );
        assert!(!args.contains(&String::from("--collect")));
    }

    fn holds_nothing(_: &str) -> Option<OsString> {
        None
    }

    #[test]
    fn a_variable_the_starter_holds_with_the_same_value_goes_by_name_and_any_other_is_written_out()
    {
        let spec = JobSpec {
            env: BTreeMap::from([(String::from("TOKEN"), String::from("made-up"))]),
            sandbox: None,
            ..fenced_spec()
        };
        for (held, word) in [
            (Some("made-up"), "TOKEN"),
            (Some("another"), "TOKEN=made-up"),
            (Some(""), "TOKEN=made-up"),
            (None, "TOKEN=made-up"),
        ] {
            let starters_env = |name: &str| held.filter(|_| name == "TOKEN").map(OsString::from);
            let args = start_args(
                &spec,
                &Host::unfenced(),
                None,
                Placed::InJobsSlice,
                starters_env,
            );
            assert_eq!(variables_in(&words(args))[0], word, "{held:?}");
        }
    }

    #[test]
    fn what_wf_promises_of_a_job_is_written_out_also_where_the_starter_holds_the_same_value() {
        let spec = JobSpec {
            memory_earlier_peak: Some(EarlierPeak {
                bytes: 300,
                counts_files: false,
            }),
            ..fenced_spec()
        };
        let promised: BTreeMap<String, String> = spec.promise_env().into_iter().collect();
        assert_eq!(promised["WF_MEMORY_EARLIER_HELD"], "1");
        let started_by = |starters_env: &dyn Fn(&str) -> Option<OsString>| {
            words(start_args(
                &spec,
                &host(),
                None,
                Placed::InJobsSlice,
                starters_env,
            ))
        };
        let holds_the_same = started_by(&|name| promised.get(name).map(OsString::from));
        assert_eq!(holds_the_same, started_by(&holds_nothing));
        assert!(variables_in(&holds_the_same).contains(&"WF_MEMORY_EARLIER_HELD=1"));
    }

    fn variables_in(args: &[String]) -> Vec<&str> {
        args.windows(2)
            .filter(|pair| pair[0] == "-E")
            .map(|pair| pair[1].as_str())
            .collect()
    }

    fn fenced_spec() -> JobSpec {
        JobSpec {
            slot_use: Default::default(),
            cpu_weight: None,
            name: JobName::new("wf-2").unwrap(),
            command: vec![String::from("make"), String::from("all")],
            dir: PathBuf::from("/state/keyed/lane/tree"),
            env: BTreeMap::from([(String::from("PATH"), String::from("/usr/bin"))]),
            output: PathBuf::from("/state/jobs/2.out"),
            memory_max: None,
            memory_needed: Some(1024),
            memory_earlier_peak: None,
            memory_earlier_curve: None,
            slots: vec![String::from("heavy")],
            stop_timeout: Duration::from_secs(1),
            time_limit: None,
            launched_at: jiff::Timestamp::UNIX_EPOCH,
            until_stopped: false,
            keeps_awake: false,
            sandbox: Some(Sandbox {
                hidden: vec![PathBuf::from("/home/someone"), PathBuf::from("/state")],
                writable: vec![PathBuf::from("/state/keyed/lane/tree")],
                read_only: vec![PathBuf::from("/home/someone/a tool")],
            }),
        }
    }

    fn host() -> Host {
        Host {
            network: String::from("net:[1]"),
            hidden: vec![PathBuf::from("/run/user/1"), PathBuf::from("/dev/shm")],
        }
    }

    #[test]
    fn every_job_unit_fenced_or_not_carries_oom_score_adjust_500_so_a_machine_that_runs_out_kills_a_job_first()
     {
        let unfenced = JobSpec {
            sandbox: None,
            ..fenced_spec()
        };
        for (spec, host) in [(fenced_spec(), host()), (unfenced, Host::unfenced())] {
            let args: Vec<String> =
                start_args(&spec, &host, None, Placed::InJobsSlice, holds_nothing)
                    .into_iter()
                    .map(|arg| arg.into_string().unwrap())
                    .collect();
            assert!(
                args.windows(2)
                    .any(|pair| pair[0] == "-p" && pair[1] == "OOMScoreAdjust=500"),
                "{args:?}"
            );
        }
    }

    fn words(args: Vec<OsString>) -> Vec<String> {
        args.into_iter()
            .map(|arg| arg.into_string().unwrap())
            .collect()
    }

    fn weight_in(args: &[String], kind: &str) -> Option<u32> {
        args.iter()
            .find_map(|arg| arg.strip_prefix(kind)?.strip_prefix('='))
            .map(|weight| weight.parse().unwrap())
    }

    #[test]
    fn twenty_jobs_together_weigh_less_than_the_desktop_for_the_low_weight_is_on_the_slice_they_share()
     {
        let shared = words(slice_weight_args());
        assert_eq!(
            shared,
            [
                "--user",
                "set-property",
                "--runtime",
                "wf.slice",
                "CPUWeight=20",
                "IOWeight=20"
            ]
        );
        for kind in ["CPUWeight", "IOWeight"] {
            let beside_the_desktop: BTreeMap<String, u32> = (0..20)
                .map(|number| {
                    let spec = JobSpec {
                        name: JobName::new(format!("wf-{number}")).unwrap(),
                        ..fenced_spec()
                    };
                    let args = words(start_args(
                        &spec,
                        &host(),
                        None,
                        Placed::InJobsSlice,
                        holds_nothing,
                    ));
                    if args.contains(&format!("--slice={JOBS_SLICE}")) {
                        (JOBS_SLICE.to_owned(), weight_in(&shared, kind).unwrap())
                    } else {
                        (
                            spec.name.systemd_unit(),
                            weight_in(&args, kind).unwrap_or(WEIGHT_OF_A_USUAL_UNIT),
                        )
                    }
                })
                .collect();
            let together: u32 = beside_the_desktop.values().sum();
            assert!(
                together < WEIGHT_OF_A_USUAL_UNIT,
                "{kind}: a low weight goes on the slice jobs share, as each job's own would add up: {beside_the_desktop:?}"
            );
        }
    }

    #[test]
    fn a_job_a_system_starts_without_the_slice_is_asked_for_as_in_it_but_for_the_slice() {
        let within = words(start_args(
            &fenced_spec(),
            &host(),
            None,
            Placed::InJobsSlice,
            holds_nothing,
        ));
        let without = words(start_args(
            &fenced_spec(),
            &host(),
            None,
            Placed::WhereSystemdPuts,
            holds_nothing,
        ));
        let slice = format!("--slice={JOBS_SLICE}");
        assert!(!without.contains(&slice));
        let rest: Vec<String> = within.into_iter().filter(|arg| *arg != slice).collect();
        assert_eq!(rest, without);
    }

    #[test]
    fn a_sandboxed_start_hides_and_binds_its_paths_quoted_and_has_no_network_ipc_or_shared_tmp() {
        let args: Vec<String> = start_args(
            &fenced_spec(),
            &host(),
            None,
            Placed::InJobsSlice,
            holds_nothing,
        )
        .into_iter()
        .map(|arg| arg.into_string().unwrap())
        .collect();
        let properties: Vec<&str> = args
            .windows(2)
            .filter(|pair| pair[0] == "-p")
            .map(|pair| pair[1].as_str())
            .collect();
        for wanted in [
            "PrivateUsers=yes",
            "PrivateTmp=yes",
            "PrivateNetwork=yes",
            "PrivateIPC=yes",
            "TemporaryFileSystem=\"/home/someone\"",
            "TemporaryFileSystem=\"/state\"",
            "TemporaryFileSystem=\"/run/user/1\"",
            "TemporaryFileSystem=\"/dev/shm\"",
            "BindPaths=\"/state/keyed/lane/tree\"",
            "BindReadOnlyPaths=\"/home/someone/a tool\"",
        ] {
            assert!(properties.contains(&wanted), "{wanted} in {properties:?}");
        }
    }

    #[test]
    fn a_fenced_command_gets_only_the_passed_environment_through_env_i_behind_the_network_guard() {
        let args: Vec<String> = start_args(
            &fenced_spec(),
            &host(),
            None,
            Placed::InJobsSlice,
            holds_nothing,
        )
        .into_iter()
        .map(|arg| arg.into_string().unwrap())
        .collect();
        let set = variables_in(&args);
        assert_eq!(
            set,
            [
                "WF_MEMORY_NEEDED=1024",
                "WF_LAUNCHED_AT=0",
                "WF_SLOTS=heavy"
            ]
        );
        let command = &args[args.iter().position(|arg| arg == "--").unwrap() + 1..];
        assert_eq!(
            command,
            [
                "sh",
                "-c",
                crate::OWN_NETWORK_GUARD,
                "net:[1]",
                "env",
                "-i",
                "--",
                "PATH=/usr/bin",
                "make",
                "all",
            ]
        );
    }

    #[test]
    fn a_program_named_by_a_relative_path_is_found_in_the_job_directory_fenced_or_not_and_a_bare_or_absolute_one_is_left_as_given()
     {
        let after_dashes = |spec: &JobSpec, host: &Host| -> Vec<String> {
            let args: Vec<String> =
                start_args(spec, host, None, Placed::InJobsSlice, holds_nothing)
                    .into_iter()
                    .map(|arg| arg.into_string().unwrap())
                    .collect();
            let last = args.len() - spec.command.len();
            args[last..].to_vec()
        };
        for (given, launched) in [
            (
                vec!["scripts/build-lock", "cargo", "build"],
                vec![
                    "/state/keyed/lane/tree/scripts/build-lock",
                    "cargo",
                    "build",
                ],
            ),
            (
                vec!["./check.sh", "--all"],
                vec!["/state/keyed/lane/tree/./check.sh", "--all"],
            ),
            (
                vec!["sh", "-c", "targets/x/check.sh"],
                vec!["sh", "-c", "targets/x/check.sh"],
            ),
            (vec!["/usr/bin/make", "all"], vec!["/usr/bin/make", "all"]),
            (vec!["make", "sub/dir"], vec!["make", "sub/dir"]),
        ] {
            let fenced = JobSpec {
                command: given.iter().map(|word| (*word).to_owned()).collect(),
                ..fenced_spec()
            };
            let unfenced = JobSpec {
                sandbox: None,
                ..fenced.clone()
            };
            assert_eq!(after_dashes(&unfenced, &Host::unfenced()), launched);
            assert_eq!(after_dashes(&fenced, &host()), launched);
        }
    }

    #[test]
    fn a_fenced_job_whose_environment_names_a_promise_variable_or_whose_program_holds_an_equals_sign_is_refused_by_name()
     {
        let mut promised = fenced_spec();
        promised
            .env
            .insert(String::from("WF_SLOTS"), String::from("mine"));
        let why = fence_refusal(&promised).unwrap();
        assert!(why.contains("WF_SLOTS"), "{why}");
        let equals = JobSpec {
            command: vec![String::from("a=b")],
            ..fenced_spec()
        };
        let why = fence_refusal(&equals).unwrap();
        assert!(why.contains("a=b"), "{why}");
        let found_in_equals = JobSpec {
            command: vec![String::from("scripts/check.sh")],
            dir: PathBuf::from("/state/a=b/tree"),
            ..fenced_spec()
        };
        let why = fence_refusal(&found_in_equals).unwrap();
        assert!(
            why.contains("directory /state/a=b/tree") && why.contains("absolute path"),
            "{why}"
        );
        assert_eq!(fence_refusal(&fenced_spec()), None);
        let unfenced = JobSpec {
            sandbox: None,
            ..promised
        };
        assert_eq!(fence_refusal(&unfenced), None);
    }

    #[test]
    fn a_sandbox_path_systemd_cannot_take_is_refused_by_name() {
        let spec = JobSpec {
            sandbox: Some(Sandbox {
                hidden: vec![PathBuf::from("/home/someone")],
                writable: vec![PathBuf::from("/state/a:b")],
                read_only: Vec::new(),
            }),
            ..fenced_spec()
        };
        let why = fence_refusal(&spec).unwrap();
        assert!(why.contains("/state/a:b"), "{why}");
        let relative = JobSpec {
            sandbox: Some(Sandbox {
                hidden: vec![PathBuf::from("home")],
                writable: Vec::new(),
                read_only: Vec::new(),
            }),
            ..fenced_spec()
        };
        assert!(fence_refusal(&relative).is_some());
    }
}

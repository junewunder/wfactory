use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Debug;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use os::{
    ADMISSION_WAIT, Admission, Admits, Cores, Disk, ForgetError, FoundProgram, Gate, HeldFolder,
    HeldPeak, InLine, InstallError, Installed, JobName, JobPath, JobSpec, Lingering, Memory,
    MemoryPressure, NoManager, NotAdmitted, Observed, Os, Promised, Reserved, SERVICE_MANAGER,
    Service, ServiceSeen, SlowManager, StartError, TimedCommand, UnitsHeld, Unreachable, WithFiles,
    fence_refusal, systemd_unit_env, systemd_unit_text,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    Start(Box<JobSpec>),
    Observe(JobName),
    Stop(JobName),
    Forget(JobName, Option<Duration>),
    Names(String),
    MemoryAvailable,
    Disk(PathBuf),
    Cores,
    MemoryHeld(JobName),
    CpuUsed(JobName),
    InstallService(Service),
    ServiceEnv(JobName),
    Services(String),
    StartService { name: JobName, restart: bool },
    DisableService(JobName),
    RemoveService(JobName),
    SetTimer(TimedCommand),
    RemoveTimer(JobName),
    ManagerAnswers,
    UnitsHeld,
    Lingering,
    Promised,
    Admission,
}

pub const NOT_SCRIPTED: &str = "the scripted OS was not told";

pub type BeforeStart = Arc<dyn Fn(&JobSpec) + Send + Sync>;
pub type OnStart = Arc<dyn Fn(&JobSpec) -> Vec<Observed> + Send + Sync>;
pub type RefusesStart = Arc<dyn Fn(&JobSpec) -> Option<StartError> + Send + Sync>;
pub type RefusesService = Arc<dyn Fn(&Call) -> Option<Unreachable> + Send + Sync>;
pub type OnDisk = Arc<dyn Fn() -> Result<Disk, String> + Send + Sync>;
pub type OnListening = Arc<dyn Fn() + Send + Sync>;
pub type FindsProgram = Arc<dyn Fn(&Path, &str, Option<&str>) -> FoundProgram + Send + Sync>;
pub type OnStop = Arc<dyn Fn(&JobName) -> Option<Observed> + Send + Sync>;

#[derive(Clone)]
struct Hooks {
    before_start: Option<BeforeStart>,
    on_start: Option<OnStart>,
    on_stop: Option<OnStop>,
    refuses_start: Option<RefusesStart>,
    refuses_service: Option<RefusesService>,
    on_disk: Option<OnDisk>,
    before_listening_is_read: Option<OnListening>,
    finds_program: Option<FindsProgram>,
}

impl Debug for Hooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hooks")
            .field("before_start", &self.before_start.is_some())
            .field("on_start", &self.on_start.is_some())
            .field("on_stop", &self.on_stop.is_some())
            .field("refuses_start", &self.refuses_start.is_some())
            .field("refuses_service", &self.refuses_service.is_some())
            .field("on_disk", &self.on_disk.is_some())
            .field(
                "before_listening_is_read",
                &self.before_listening_is_read.is_some(),
            )
            .field("finds_program", &self.finds_program.is_some())
            .finish()
    }
}

#[derive(Debug, Clone)]
struct Script {
    calls: Vec<Call>,
    seen: BTreeMap<JobName, Observed>,
    planned: BTreeMap<JobName, VecDeque<Observed>>,
    start_error: Option<StartError>,
    sandboxes_refused: Option<String>,
    unreachable: Option<String>,
    available: Option<Memory>,
    memory_pressure: Option<MemoryPressure>,
    admission_wait: Duration,
    disk: Option<Result<Disk, String>>,
    listening: BTreeMap<u16, os::PortHolder>,
    cores: Option<Cores>,
    cpu_used_by_all: Option<Duration>,
    held: BTreeMap<JobName, Memory>,
    cpu_used: BTreeMap<JobName, Duration>,
    asleep: BTreeMap<JobName, Duration>,
    held_folders: BTreeMap<JobName, Result<HeldFolder, String>>,
    held_unread: BTreeMap<JobName, String>,
    peaks: BTreeMap<JobName, HeldPeak>,
    with_files: BTreeMap<JobName, WithFiles>,
    started: BTreeMap<JobName, JobSpec>,
    hooks: Hooks,
    installed: BTreeMap<JobName, String>,
    enabled: BTreeSet<JobName>,
    services: Vec<ServiceSeen>,
    timers: BTreeMap<JobName, TimedCommand>,
    lingering: Option<Lingering>,
    other_factories_unnamed: bool,
    jobs_of_processes: BTreeMap<u32, JobName>,
    environment: Option<BTreeMap<String, String>>,
    added_to_path: Vec<PathBuf>,
    memory_total: Option<Memory>,
    slow_manager: Option<SlowManager>,
    units_held: Option<UnitsHeld>,
}

impl Default for Script {
    fn default() -> Script {
        Script {
            calls: Vec::new(),
            seen: BTreeMap::new(),
            planned: BTreeMap::new(),
            start_error: None,
            sandboxes_refused: None,
            unreachable: None,
            available: None,
            memory_pressure: None,
            admission_wait: ADMISSION_WAIT,
            disk: None,
            listening: BTreeMap::new(),
            cores: None,
            cpu_used_by_all: None,
            held: BTreeMap::new(),
            cpu_used: BTreeMap::new(),
            asleep: BTreeMap::new(),
            held_folders: BTreeMap::new(),
            held_unread: BTreeMap::new(),
            peaks: BTreeMap::new(),
            added_to_path: Vec::new(),
            with_files: BTreeMap::new(),
            installed: BTreeMap::new(),
            enabled: BTreeSet::new(),
            services: Vec::new(),
            timers: BTreeMap::new(),
            lingering: None,
            other_factories_unnamed: false,
            jobs_of_processes: BTreeMap::new(),
            environment: None,
            memory_total: None,
            slow_manager: None,
            units_held: None,
            started: BTreeMap::new(),
            hooks: Hooks {
                before_start: None,
                on_start: None,
                on_stop: None,
                refuses_start: None,
                refuses_service: None,
                on_disk: None,
                before_listening_is_read: None,
                finds_program: None,
            },
        }
    }
}

#[derive(Clone)]
pub struct SavedScript(Script);

const A_SMALL_PROGRAM: &str = "/bin/sleep";

#[derive(Debug)]
pub struct Scripted {
    runner_name: &'static str,
    running_image: &'static Path,
    admits: Admits,
    script: Mutex<Script>,
    gate: Arc<Gate>,
}

impl Default for Scripted {
    fn default() -> Scripted {
        Scripted::called(SERVICE_MANAGER)
    }
}

impl Scripted {
    pub fn called(runner_name: &'static str) -> Scripted {
        Scripted {
            runner_name,
            running_image: Path::new(A_SMALL_PROGRAM),
            admits: Admits::WithTheMachine,
            script: Mutex::default(),
            gate: Arc::default(),
        }
    }

    #[must_use]
    pub fn with_the_real_running_image(self) -> Scripted {
        Scripted {
            running_image: Path::new(os::RUNNING_IMAGE),
            ..self
        }
    }

    pub fn set_job_of_process(&self, pid: u32, name: &JobName) {
        self.script().jobs_of_processes.insert(pid, name.clone());
    }

    pub fn set_environment(&self, environment: BTreeMap<String, String>) {
        self.script().environment = Some(environment);
    }

    pub fn set_memory_total(&self, memory: Memory) {
        self.script().memory_total = Some(memory);
    }

    pub fn set_slow_manager(&self, slow: Option<SlowManager>) {
        self.script().slow_manager = slow;
    }

    pub fn set_units_held(&self, units: Option<UnitsHeld>) {
        self.script().units_held = units;
    }

    pub fn unname_other_factories(&self) {
        self.script().other_factories_unnamed = true;
    }

    pub fn new() -> Scripted {
        Scripted::default()
    }

    fn script(&self) -> MutexGuard<'_, Script> {
        self.script.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn saved(&self) -> SavedScript {
        SavedScript(self.script().clone())
    }

    pub fn put_back(&self, saved: &SavedScript) {
        *self.script() = saved.0.clone();
    }

    pub fn set(&self, name: &JobName, observed: Observed) {
        let mut script = self.script();
        script.planned.remove(name);
        script.seen.insert(name.clone(), observed);
    }

    pub fn before_start(&self, happens: impl Fn(&JobSpec) + Send + Sync + 'static) {
        self.script().hooks.before_start = Some(Arc::new(happens));
    }

    pub fn set_admission_wait(&self, wait: Duration) {
        self.script().admission_wait = wait;
    }

    pub fn on_start(&self, behave: impl Fn(&JobSpec) -> Vec<Observed> + Send + Sync + 'static) {
        self.script().hooks.on_start = Some(Arc::new(behave));
    }

    pub fn refuse_start(
        &self,
        refuses: impl Fn(&JobSpec) -> Option<StartError> + Send + Sync + 'static,
    ) {
        self.script().hooks.refuses_start = Some(Arc::new(refuses));
    }

    pub fn add_to_every_path(&self, folder: impl Into<PathBuf>) {
        self.script().added_to_path.push(folder.into());
    }

    pub fn find_programs_with(
        &self,
        finds: impl Fn(&Path, &str, Option<&str>) -> FoundProgram + Send + Sync + 'static,
    ) {
        self.script().hooks.finds_program = Some(Arc::new(finds));
    }

    pub fn refuse_service_once_installed(
        &self,
        refuses: impl Fn(&Call) -> Option<Unreachable> + Send + Sync + 'static,
    ) {
        self.script().hooks.refuses_service = Some(Arc::new(refuses));
    }

    fn service_refusal(&self, call: &Call) -> Result<(), Unreachable> {
        let refuses = self.script().hooks.refuses_service.clone();
        refuses
            .and_then(|refuses| refuses(call))
            .map_or(Ok(()), Err)
    }

    pub fn on_stop(&self, behave: impl Fn(&JobName) -> Option<Observed> + Send + Sync + 'static) {
        self.script().hooks.on_stop = Some(Arc::new(behave));
    }

    pub fn set_available(&self, memory: Memory) {
        self.script().available = Some(memory);
    }

    pub fn set_memory_pressure(&self, pressure: MemoryPressure) {
        self.script().memory_pressure = Some(pressure);
    }

    pub fn set_disk(&self, disk: Result<Disk, String>) {
        self.script().disk = Some(disk);
    }

    pub fn on_disk(&self, reads: impl Fn() -> Result<Disk, String> + Send + Sync + 'static) {
        self.script().hooks.on_disk = Some(Arc::new(reads));
    }

    pub fn set_listening(&self, held: impl IntoIterator<Item = (u16, os::PortHolder)>) {
        self.script().listening = held.into_iter().collect();
    }

    pub fn before_listening_is_read(&self, acts: impl Fn() + Send + Sync + 'static) {
        self.script().hooks.before_listening_is_read = Some(Arc::new(acts));
    }

    pub fn set_cpu_used_by_all(&self, used: Duration) {
        self.script().cpu_used_by_all = Some(used);
    }

    pub fn set_cores(&self, cores: Cores) {
        self.script().cores = Some(cores);
    }

    pub fn set_held(&self, name: &JobName, memory: Memory) {
        self.script().held.insert(name.clone(), memory);
    }

    pub fn set_cpu_used(&self, name: &JobName, used: Duration) {
        self.script().cpu_used.insert(name.clone(), used);
    }

    pub fn set_asleep(&self, name: &JobName, asleep: Duration) {
        self.script().asleep.insert(name.clone(), asleep);
    }

    pub fn set_waits_for_folder(&self, name: &JobName, waits: Result<Option<HeldFolder>, String>) {
        let mut script = self.script();
        match waits.transpose() {
            Some(waits) => script.held_folders.insert(name.clone(), waits),
            None => script.held_folders.remove(name),
        };
    }

    pub fn set_peak(&self, name: &JobName, bytes: u64) {
        let peak = HeldPeak {
            bytes,
            read_at: jiff::Timestamp::MAX,
            had_gap: false,
        };
        self.script().peaks.insert(name.clone(), peak);
    }

    pub fn set_with_files(&self, name: &JobName, in_use: u64, peak: Option<u64>) {
        let with_files = WithFiles {
            in_use: Memory::Known { bytes: in_use },
            peak,
        };
        self.script().with_files.insert(name.clone(), with_files);
    }

    pub fn set_held_unread(&self, name: &JobName, why: &str) {
        self.script()
            .held_unread
            .insert(name.clone(), why.to_owned());
    }

    pub fn set_services(&self, services: Vec<ServiceSeen>) {
        self.script().services = services;
    }

    pub fn set_lingering(&self, lingering: Lingering) {
        self.script().lingering = Some(lingering);
    }

    pub fn fail_start(&self, error: StartError) {
        self.script().start_error = Some(error);
    }

    pub fn refuse_sandboxes(&self, why: &str) {
        self.script().sandboxes_refused = Some(why.to_owned());
    }

    pub fn unreachable(&self, why: &str) {
        self.script().unreachable = Some(why.to_owned());
    }

    pub fn reachable(&self) {
        self.script().unreachable = None;
    }

    pub fn calls(&self) -> Vec<Call> {
        self.script().calls.clone()
    }

    pub fn starts(&self) -> Vec<JobSpec> {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::Start(spec) => Some(*spec),
                _ => None,
            })
            .collect()
    }

    pub fn timers(&self) -> Vec<TimedCommand> {
        self.script().timers.values().cloned().collect()
    }

    pub fn has_installed(&self, name: &JobName) -> bool {
        self.script().installed.contains_key(name)
    }

    pub fn has_enabled(&self, name: &JobName) -> bool {
        self.script().enabled.contains(name)
    }

    pub fn stops(&self) -> Vec<JobName> {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::Stop(name) => Some(name),
                _ => None,
            })
            .collect()
    }

    pub fn forgets(&self) -> Vec<JobName> {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::Forget(name, _) => Some(name),
                _ => None,
            })
            .collect()
    }

    fn record(&self, call: Call) -> Result<MutexGuard<'_, Script>, Unreachable> {
        let mut script = self.script();
        script.calls.push(call);
        match &script.unreachable {
            Some(why) => Err(Unreachable {
                runner: self.runner_name,
                why: why.clone(),
            }),
            None => Ok(script),
        }
    }
}

impl Os for Scripted {
    fn runner_name(&self) -> &'static str {
        self.runner_name
    }

    fn running_image(&self) -> &Path {
        self.running_image
    }

    fn job_of_process(&self, pid: u32) -> Option<JobName> {
        self.script().jobs_of_processes.get(&pid).cloned()
    }

    fn environment(&self) -> Result<BTreeMap<String, String>, Unreachable> {
        self.script()
            .environment
            .clone()
            .ok_or_else(|| Unreachable {
                runner: self.runner_name,
                why: format!("{NOT_SCRIPTED} which environment a job starts into"),
            })
    }

    fn path_for_a_job(&self, env: &BTreeMap<String, String>) -> JobPath {
        JobPath::as_given(env).ending_in(self.script().added_to_path.clone())
    }

    fn admits(&self) -> &Admits {
        &self.admits
    }

    fn find_program(&self, dir: &Path, program: &str, path: Option<&str>) -> FoundProgram {
        let finds = self.script().hooks.finds_program.clone();
        finds.map_or(FoundProgram::Runnable, |finds| finds(dir, program, path))
    }

    fn memory_total(&self) -> Memory {
        self.script()
            .memory_total
            .clone()
            .unwrap_or_else(|| Memory::Unknown {
                why: format!("{NOT_SCRIPTED} how much memory the machine has"),
            })
    }

    fn names_other_factories(&self) -> bool {
        !self.script().other_factories_unnamed
    }

    fn start(&self, spec: &JobSpec) -> Result<(), StartError> {
        let before_start = self.script().hooks.before_start.clone();
        if let Some(happens) = before_start {
            happens(spec);
        }
        let mut script = self.record(Call::Start(Box::new(spec.clone())))?;
        if spec.command.is_empty() {
            return Err(StartError::EmptyCommand(spec.name.clone()));
        }
        if let Some(error) = &script.start_error {
            return Err(error.clone());
        }
        if let Some(error) = script
            .hooks
            .refuses_start
            .as_ref()
            .and_then(|refuses| refuses(spec))
        {
            return Err(error);
        }
        if spec.sandbox.is_some()
            && let Some(why) = script
                .sandboxes_refused
                .clone()
                .or_else(|| fence_refusal(spec))
        {
            return Err(StartError::SandboxRefused {
                runner: self.runner_name,
                name: spec.name.clone(),
                message: why,
            });
        }
        script
            .seen
            .entry(spec.name.clone())
            .or_insert(Observed::Starting);
        script.started.insert(spec.name.clone(), spec.clone());
        let on_start = script.hooks.on_start.clone();
        drop(script);
        if let Some(behave) = on_start {
            let planned: VecDeque<Observed> = behave(spec).into();
            if !planned.is_empty() {
                self.script().planned.insert(spec.name.clone(), planned);
            }
        }
        Ok(())
    }

    fn observe(&self, name: &JobName) -> Observed {
        match self.record(Call::Observe(name.clone())) {
            Err(Unreachable { why, .. }) => Observed::Unknown { why },
            Ok(mut script) => {
                if let Some(next) = script.planned.get_mut(name).and_then(VecDeque::pop_front) {
                    script.seen.insert(name.clone(), next);
                }
                script.seen.get(name).cloned().unwrap_or(Observed::Absent)
            }
        }
    }

    fn stop(&self, name: &JobName) -> Result<(), Unreachable> {
        let on_stop = self.record(Call::Stop(name.clone()))?.hooks.on_stop.clone();
        if let Some(after) = on_stop.and_then(|behave| behave(name)) {
            self.set(name, after);
        }
        Ok(())
    }

    fn forget(&self, name: &JobName, stop_timeout: Option<Duration>) -> Result<(), ForgetError> {
        let mut script = self
            .record(Call::Forget(name.clone(), stop_timeout))
            .map_err(|Unreachable { runner, why }| ForgetError::NoAnswer { runner, why })?;
        script.seen.remove(name);
        script.planned.remove(name);
        script.peaks.remove(name);
        Ok(())
    }

    fn names(&self, prefix: &str) -> Result<Vec<JobName>, Unreachable> {
        let script = self.record(Call::Names(prefix.to_owned()))?;
        Ok(script
            .seen
            .iter()
            .filter(|(name, observed)| {
                name.as_str().starts_with(prefix) && **observed != Observed::Absent
            })
            .map(|(name, _)| name.clone())
            .collect())
    }

    fn memory_pressure(&self) -> Option<MemoryPressure> {
        self.script().memory_pressure
    }

    fn memory_available(&self) -> Memory {
        match self.record(Call::MemoryAvailable) {
            Err(Unreachable { why, .. }) => Memory::Unknown { why },
            Ok(script) => script.available.clone().unwrap_or_else(|| Memory::Unknown {
                why: format!("{NOT_SCRIPTED} how much memory is available"),
            }),
        }
    }

    fn disk(&self, dir: &Path) -> Result<Disk, String> {
        let mut script = self.script();
        script.calls.push(Call::Disk(dir.to_owned()));
        if let Some(reads) = script.hooks.on_disk.clone() {
            drop(script);
            return reads();
        }
        script
            .disk
            .clone()
            .unwrap_or_else(|| Err(format!("{NOT_SCRIPTED} how much disk is free")))
    }

    fn who_listens(&self, ports: &BTreeSet<u16>) -> Result<BTreeMap<u16, os::PortHolder>, String> {
        let acts = self.script().hooks.before_listening_is_read.clone();
        if let Some(acts) = acts {
            acts();
        }
        let mut held = self.script().listening.clone();
        held.retain(|port, _| ports.contains(port));
        Ok(held)
    }

    fn cores(&self) -> Cores {
        match self.record(Call::Cores) {
            Err(Unreachable { why, .. }) => Cores::Unknown { why },
            Ok(script) => script.cores.clone().unwrap_or_else(|| Cores::Unknown {
                why: format!("{NOT_SCRIPTED} how many cores there are or how busy they are"),
            }),
        }
    }

    fn cpu_used_by_all(&self) -> Result<Duration, String> {
        self.script()
            .cpu_used_by_all
            .ok_or_else(|| format!("{NOT_SCRIPTED} how much processor time everything used"))
    }

    fn install_service(&self, service: &Service) -> Result<Installed, InstallError> {
        let call = Call::InstallService(service.clone());
        let mut script = self.record(call.clone())?;
        if service.command.is_empty() {
            return Err(InstallError::EmptyCommand(service.name.clone()));
        }
        let text = systemd_unit_text(service);
        let installed = match script.installed.insert(service.name.clone(), text.clone()) {
            None => Installed::New,
            Some(found) if found == text => Installed::Unchanged,
            Some(_) => Installed::Changed,
        };
        drop(script);
        self.service_refusal(&call)?;
        self.script().enabled.insert(service.name.clone());
        Ok(installed)
    }

    fn service_env(
        &self,
        name: &JobName,
    ) -> Result<Option<BTreeMap<String, String>>, InstallError> {
        let script = self.record(Call::ServiceEnv(name.clone()))?;
        Ok(script
            .installed
            .get(name)
            .map(|text| systemd_unit_env(text)))
    }

    fn services(&self, prefix: &str) -> Result<Vec<ServiceSeen>, Unreachable> {
        let script = self.record(Call::Services(prefix.to_owned()))?;
        let mut services = script.services.clone();
        services.retain(|service| service.name.as_str().starts_with(prefix));
        Ok(services)
    }

    fn start_service(&self, name: &JobName, restart: bool) -> Result<(), Unreachable> {
        let call = Call::StartService {
            name: name.clone(),
            restart,
        };
        drop(self.record(call.clone())?);
        self.service_refusal(&call)
    }

    fn disable_service(&self, name: &JobName) -> Result<(), Unreachable> {
        let call = Call::DisableService(name.clone());
        drop(self.record(call.clone())?);
        self.service_refusal(&call)?;
        self.script().enabled.remove(name);
        Ok(())
    }

    fn remove_service(&self, name: &JobName) -> Result<(), InstallError> {
        let call = Call::RemoveService(name.clone());
        drop(self.record(call.clone())?);
        self.service_refusal(&call)?;
        self.script().enabled.remove(name);
        Ok(())
    }

    fn set_timer(&self, timed: &TimedCommand) -> Result<(), InstallError> {
        let call = Call::SetTimer(timed.clone());
        drop(self.record(call.clone())?);
        self.service_refusal(&call)?;
        self.script()
            .timers
            .insert(timed.name.clone(), timed.clone());
        Ok(())
    }

    fn remove_timer(&self, name: &JobName) -> Result<(), InstallError> {
        let call = Call::RemoveTimer(name.clone());
        drop(self.record(call.clone())?);
        self.service_refusal(&call)?;
        self.script().timers.remove(name);
        Ok(())
    }

    fn manager_answers(&self) -> Result<(), NoManager> {
        drop(self.record(Call::ManagerAnswers)?);
        Ok(())
    }

    fn slow_manager(&self) -> Option<SlowManager> {
        self.script().slow_manager.clone()
    }

    fn units_held(&self) -> Result<UnitsHeld, Unreachable> {
        self.record(Call::UnitsHeld)?
            .units_held
            .ok_or_else(|| Unreachable {
                runner: self.runner_name,
                why: format!("{NOT_SCRIPTED} how many units it holds"),
            })
    }

    fn lingering(&self) -> Lingering {
        match self.record(Call::Lingering) {
            Err(Unreachable { why, .. }) => Lingering::Unknown { why },
            Ok(script) => script
                .lingering
                .clone()
                .unwrap_or_else(|| Lingering::Unknown {
                    why: format!("{NOT_SCRIPTED} whether the user lingers"),
                }),
        }
    }

    fn memory_held(&self, name: &JobName) -> Memory {
        match self.record(Call::MemoryHeld(name.clone())) {
            Err(Unreachable { why, .. }) => Memory::Unknown { why },
            Ok(script) => script
                .held
                .get(name)
                .cloned()
                .unwrap_or_else(|| Memory::Unknown {
                    why: format!("{NOT_SCRIPTED} what {name} holds"),
                }),
        }
    }

    fn cpu_used(&self, name: &JobName) -> Result<Option<Duration>, Unreachable> {
        let script = self.record(Call::CpuUsed(name.clone()))?;
        Ok(script.cpu_used.get(name).copied())
    }

    fn asleep(&self, name: &JobName) -> Option<Duration> {
        self.script().asleep.get(name).copied()
    }

    fn waits_for_folder(&self, name: &JobName) -> Result<Option<HeldFolder>, String> {
        self.script().held_folders.get(name).cloned().transpose()
    }

    fn promised(&self) -> Result<Vec<Promised>, Unreachable> {
        let script = self.record(Call::Promised)?;
        Ok(script
            .started
            .values()
            .filter(|spec| spec.promises())
            .filter_map(|spec| match script.seen.get(&spec.name)? {
                Observed::NotStarted => Some((spec, false)),
                Observed::Starting | Observed::Running { .. } | Observed::Unknown { .. } => {
                    Some((spec, true))
                }
                Observed::Absent | Observed::Ended(_) | Observed::Lost { .. } => None,
            })
            .map(|(spec, started)| {
                let held = match script.held.get(&spec.name) {
                    _ if !started => Memory::Known { bytes: 0 },
                    Some(held) => held.clone(),
                    None => Memory::Unknown {
                        why: format!("{NOT_SCRIPTED} what {} holds", spec.name),
                    },
                };
                let peak = script.peaks.get(&spec.name).copied();
                let with_files = script
                    .with_files
                    .get(&spec.name)
                    .cloned()
                    .unwrap_or_else(|| WithFiles {
                        in_use: held.clone(),
                        peak: peak.map(|peak| peak.bytes),
                    });
                let held_unread = script.held_unread.get(&spec.name).cloned();
                Promised {
                    slot_use: spec.slot_use.clone(),
                    name: spec.name.clone(),
                    started,
                    memory_needed: spec.memory_needed,
                    slots: spec.slots.clone(),
                    held: match held_unread {
                        Some(_) => with_files.in_use.clone(),
                        None => held,
                    },
                    held_unread,
                    peak,
                    with_files,
                    earlier_peak: spec.memory_needed.and(spec.memory_earlier_peak),
                    earlier_curve: spec.memory_needed.and(spec.memory_earlier_curve.clone()),
                    launched_at: spec.tells_when_launched().then_some(spec.launched_at),
                }
            })
            .collect())
    }

    fn held_peak(&self, name: &JobName) -> Option<HeldPeak> {
        self.script().peaks.get(name).copied()
    }

    fn keep_held_peak(&self, name: &JobName, peak: Option<HeldPeak>) -> Result<(), Unreachable> {
        let mut script = self.script();
        match peak {
            Some(peak) => script.peaks.insert(name.clone(), peak),
            None => script.peaks.remove(name),
        };
        Ok(())
    }

    fn reserved(&self) -> Result<Vec<Reserved>, Unreachable> {
        Ok(self.gate.everyone_reserved())
    }

    fn line(&self) -> Result<Vec<InLine>, Unreachable> {
        Ok(self.gate.everyone_in_line())
    }

    fn admission(&self) -> Result<Admission, NotAdmitted> {
        let wait = self.record(Call::Admission)?.admission_wait;
        Admission::through(&self.gate, wait)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::time::Duration;

    use super::{Call, Scripted};
    use os::{
        Cores, ForgetError, JobName, JobSpec, Memory, Observed, Os, Sandbox, StartError,
        Unreachable,
    };

    fn spec(name: &str) -> JobSpec {
        JobSpec {
            slot_use: Default::default(),
            cpu_weight: None,
            name: JobName::new(name).unwrap(),
            command: vec![String::from("true")],
            dir: PathBuf::from("/"),
            env: BTreeMap::new(),
            output: PathBuf::from("/dev/null"),
            memory_max: None,
            memory_needed: None,
            memory_earlier_peak: None,
            memory_earlier_curve: None,
            launched_at: jiff::Timestamp::UNIX_EPOCH,
            until_stopped: false,
            keeps_awake: false,
            slots: Vec::new(),
            stop_timeout: Duration::from_secs(1),
            time_limit: None,
            sandbox: None,
        }
    }

    #[test]
    fn each_error_of_a_runner_names_it_as_it_calls_itself() {
        let os = Scripted::called("the supervisor");
        os.unreachable("jammed");
        let name = JobName::new("wf-1-1").unwrap();
        assert_eq!(
            os.stop(&name).unwrap_err().to_string(),
            "the supervisor could not be asked: jammed"
        );
        assert_eq!(
            os.forget(&name, None).unwrap_err().to_string(),
            "the supervisor gave no answer: jammed"
        );
        os.reachable();
        os.refuse_sandboxes("no namespaces");
        let mut fenced = spec("wf-1-1");
        fenced.sandbox = Some(Sandbox {
            hidden: Vec::new(),
            writable: Vec::new(),
            read_only: Vec::new(),
        });
        assert_eq!(
            os.start(&fenced).unwrap_err().to_string(),
            "the supervisor could not start wf-1-1 inside the fence outside its tree: no namespaces"
        );
    }

    #[test]
    fn it_records_calls_and_answers_what_it_was_told() {
        let os = Scripted::new();
        let job = spec("wf-a-1");
        os.start(&job).unwrap();
        assert_eq!(os.observe(&job.name), Observed::Starting);
        os.set(
            &job.name,
            Observed::Running {
                pid: 4,
                memory_in_use: None,
            },
        );
        assert_eq!(
            os.observe(&job.name),
            Observed::Running {
                pid: 4,
                memory_in_use: None
            }
        );
        assert_eq!(os.names("wf-a-").unwrap(), vec![job.name.clone()]);
        assert!(os.names("wf-b-").unwrap().is_empty());
        os.stop(&job.name).unwrap();
        os.forget(&job.name, None).unwrap();
        assert_eq!(os.observe(&job.name), Observed::Absent);
        assert_eq!(os.starts(), vec![job.clone()]);
        assert_eq!(os.stops(), vec![job.name.clone()]);
        assert_eq!(os.forgets(), vec![job.name.clone()]);
        assert_eq!(os.calls().len(), 8);
        assert!(matches!(os.calls()[0], Call::Start(_)));
    }

    #[test]
    fn a_start_hook_plans_what_each_observe_sees_and_the_last_stays() {
        let os = Scripted::new();
        let job = spec("wf-a-1");
        let seen_command = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = seen_command.clone();
        os.on_start(move |spec| {
            record.lock().unwrap().extend(spec.command.clone());
            vec![
                Observed::Running {
                    pid: 1,
                    memory_in_use: None,
                },
                Observed::Running {
                    pid: 2,
                    memory_in_use: None,
                },
                Observed::Absent,
            ]
        });
        os.start(&job).unwrap();
        assert_eq!(*seen_command.lock().unwrap(), vec![String::from("true")]);
        assert_eq!(
            os.observe(&job.name),
            Observed::Running {
                pid: 1,
                memory_in_use: None
            }
        );
        assert_eq!(
            os.observe(&job.name),
            Observed::Running {
                pid: 2,
                memory_in_use: None
            }
        );
        assert_eq!(os.observe(&job.name), Observed::Absent);
        assert_eq!(os.observe(&job.name), Observed::Absent);
        assert_eq!(os.starts(), vec![job]);
    }

    #[test]
    fn a_stop_hook_decides_what_is_seen_after_a_stop() {
        let os = Scripted::new();
        let job = spec("wf-a-1");
        os.on_start(|_| {
            vec![Observed::Running {
                pid: 1,
                memory_in_use: None,
            }]
        });
        os.on_stop(|_| Some(Observed::Absent));
        os.start(&job).unwrap();
        assert_eq!(
            os.observe(&job.name),
            Observed::Running {
                pid: 1,
                memory_in_use: None
            }
        );
        os.stop(&job.name).unwrap();
        assert_eq!(os.observe(&job.name), Observed::Absent);
        assert_eq!(os.stops(), vec![job.name]);
    }

    #[test]
    fn memory_is_unknown_until_scripted_and_while_unreachable() {
        let os = Scripted::new();
        let job = spec("wf-a-1");
        assert!(matches!(os.memory_available(), Memory::Unknown { .. }));
        assert!(matches!(os.memory_held(&job.name), Memory::Unknown { .. }));
        os.set_available(Memory::Known { bytes: 10 });
        os.set_held(&job.name, Memory::Known { bytes: 4 });
        assert_eq!(os.memory_available(), Memory::Known { bytes: 10 });
        assert_eq!(os.memory_held(&job.name), Memory::Known { bytes: 4 });
        os.unreachable("jammed");
        assert!(matches!(os.memory_available(), Memory::Unknown { why } if why == "jammed"));
        assert!(matches!(os.memory_held(&job.name), Memory::Unknown { why } if why == "jammed"));
    }

    #[test]
    fn cores_are_unknown_until_scripted_and_while_unreachable() {
        let os = Scripted::new();
        assert!(matches!(os.cores(), Cores::Unknown { .. }));
        let busy = Cores::Known {
            count: 24,
            load_one_minute: 10.5,
        };
        os.set_cores(busy.clone());
        assert_eq!(os.cores(), busy);
        os.unreachable("jammed");
        assert!(matches!(os.cores(), Cores::Unknown { why } if why == "jammed"));
    }

    #[test]
    fn it_can_refuse_a_start_and_be_unreachable() {
        let os = Scripted::new();
        let job = spec("wf-a-1");
        let refused = StartError::Refused {
            runner: os::SERVICE_MANAGER,
            name: job.name.clone(),
            message: String::from("no"),
        };
        os.fail_start(refused.clone());
        assert_eq!(os.start(&job), Err(refused));
        os.unreachable("jammed");
        assert!(matches!(os.observe(&job.name), Observed::Unknown { why } if why == "jammed"));
        let jammed = Unreachable {
            runner: os::SERVICE_MANAGER,
            why: String::from("jammed"),
        };
        assert_eq!(os.stop(&job.name), Err(jammed.clone()));
        assert_eq!(
            os.forget(&job.name, None),
            Err(ForgetError::NoAnswer {
                runner: os::SERVICE_MANAGER,
                why: String::from("jammed")
            })
        );
        assert_eq!(os.names("wf-"), Err(jammed.clone()));
        assert_eq!(os.start(&job), Err(StartError::Unreachable(jammed)));
        os.reachable();
        assert!(os.names("wf-").unwrap().is_empty());
    }

    #[test]
    fn it_can_refuse_a_sandboxed_start_and_still_start_one_without() {
        let os = Scripted::new();
        os.refuse_sandboxes("no user namespaces");
        let fenced = JobSpec {
            sandbox: Some(Sandbox {
                hidden: vec![PathBuf::from("/home/someone")],
                writable: Vec::new(),
                read_only: Vec::new(),
            }),
            ..spec("wf-a-1")
        };
        assert_eq!(
            os.start(&fenced),
            Err(StartError::SandboxRefused {
                runner: os::SERVICE_MANAGER,
                name: fenced.name.clone(),
                message: String::from("no user namespaces"),
            })
        );
        assert_eq!(os.observe(&fenced.name), Observed::Absent);
        os.start(&spec("wf-a-2")).unwrap();
        assert_eq!(os.starts().len(), 2);
    }
}

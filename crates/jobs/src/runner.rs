use std::collections::BTreeMap;
use std::fmt::{Display, Formatter};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use os::{
    Admission, Admits, Cores, Disk, ForgetError, FoundProgram, HeldFolder, HeldPeak, InLine,
    InstallError, Installed, JobName, JobPath, JobRunner, JobSpec, Lingering, Memory, NoManager,
    NotAdmitted, Observed, Os, Promised, READ_LIMITS, ReadLimits, Reserved, RunnerKind, Service,
    ServiceSeen, SlowManager, StartError, System, TimedCommand, UnitsHeld, Unreachable,
};
use serde::Serialize;

use crate::machine::{RunnerPicked, WhyThisRunner, runner_for};
use crate::{BadMachineFile, Job, machine_file};

const A_JOB_INSIDE_A_JOB_IS_FOUND_FIRST: [RunnerKind; 2] =
    [RunnerKind::Supervisor, RunnerKind::Systemd];

pub fn job_runner() -> Result<JobRunner, BadMachineFile> {
    job_runner_read_within(READ_LIMITS)
}

pub fn job_runner_read_within(limits: ReadLimits) -> Result<JobRunner, BadMachineFile> {
    Ok(job_runner_and_why(limits)?.0)
}

pub fn job_runner_and_why(limits: ReadLimits) -> Result<(JobRunner, RunnerPicked), BadMachineFile> {
    let (runner, why) = match os::what_stands_in_for_the_job_runner() {
        Some(runner) => (runner, WhyThisRunner::PickedByThisProgram),
        None => {
            let (kind, why) = runner_for(&machine_file(), &os::why_there_is_no_user_manager)?;
            (os::runner_of_kind(kind, limits), why)
        }
    };
    let picked = RunnerPicked {
        runner: os::runner_in_a_word(&*runner),
        why,
    };
    Ok((runner, picked))
}

pub fn job_runner_picked_at_each_use() -> Result<JobRunner, BadMachineFile> {
    if let Some(runner) = os::what_stands_in_for_the_job_runner() {
        return Ok(runner);
    }
    let of_kind = |kind| os::runner_of_kind(kind, READ_LIMITS);
    Ok(Arc::new(PickedAtEachUse::by(
        machine_file(),
        os::why_there_is_no_user_manager,
        of_kind,
    )?))
}

pub fn job_of_process_under_any_runner(process: u32) -> Option<JobName> {
    match os::what_stands_in_for_the_job_runner() {
        Some(runner) => runner.job_of_process(process),
        None => A_JOB_INSIDE_A_JOB_IS_FOUND_FIRST
            .into_iter()
            .filter(|kind| kind.runs_on(System::HERE))
            .find_map(|kind| os::runner_of_kind(kind, READ_LIMITS).job_of_process(process)),
    }
}

pub fn service_of_process_under_any_runner(process: u32) -> Option<JobName> {
    match os::what_stands_in_for_the_job_runner() {
        Some(runner) => runner.job_of_process(process),
        None => A_JOB_INSIDE_A_JOB_IS_FOUND_FIRST
            .into_iter()
            .filter(|kind| kind.runs_on(System::HERE))
            .find_map(|kind| match kind {
                RunnerKind::Systemd => os::read_service_of_process(process),
                RunnerKind::Supervisor => {
                    os::runner_of_kind(kind, READ_LIMITS).job_of_process(process)
                }
            }),
    }
}

struct PickedAtEachUse {
    file: PathBuf,
    no_user_manager: fn() -> Option<String>,
    systemd: JobRunner,
    supervisor: JobRunner,
    last_read: Mutex<RunnerKind>,
}

impl PickedAtEachUse {
    fn by(
        file: PathBuf,
        no_user_manager: fn() -> Option<String>,
        of_kind: impl Fn(RunnerKind) -> JobRunner,
    ) -> Result<PickedAtEachUse, BadMachineFile> {
        Ok(PickedAtEachUse {
            last_read: Mutex::new(runner_for(&file, &no_user_manager)?.0),
            systemd: of_kind(RunnerKind::Systemd),
            supervisor: of_kind(RunnerKind::Supervisor),
            file,
            no_user_manager,
        })
    }

    fn now(&self) -> &dyn Os {
        let mut last_read = self
            .last_read
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Ok((kind, _)) = runner_for(&self.file, &self.no_user_manager) {
            *last_read = kind;
        }
        match *last_read {
            RunnerKind::Systemd => &*self.systemd,
            RunnerKind::Supervisor => &*self.supervisor,
        }
    }
}

impl Os for PickedAtEachUse {
    fn runner_name(&self) -> &'static str {
        self.now().runner_name()
    }

    fn picked_now(&self) -> Option<&dyn Os> {
        Some(self.now())
    }

    fn running_image(&self) -> &Path {
        self.now().running_image()
    }

    fn start(&self, spec: &JobSpec) -> Result<(), StartError> {
        self.now().start(spec)
    }

    fn observe(&self, name: &JobName) -> Observed {
        self.now().observe(name)
    }

    fn find_program(&self, dir: &Path, program: &str, path: Option<&str>) -> FoundProgram {
        self.now().find_program(dir, program, path)
    }

    fn path_for_a_job(&self, env: &BTreeMap<String, String>) -> JobPath {
        self.now().path_for_a_job(env)
    }

    fn stop(&self, name: &JobName) -> Result<(), Unreachable> {
        self.now().stop(name)
    }

    fn forget(&self, name: &JobName, stop_timeout: Option<Duration>) -> Result<(), ForgetError> {
        self.now().forget(name, stop_timeout)
    }

    fn names(&self, prefix: &str) -> Result<Vec<JobName>, Unreachable> {
        self.now().names(prefix)
    }

    fn job_of_process(&self, pid: u32) -> Option<JobName> {
        self.now().job_of_process(pid)
    }

    fn environment(&self) -> Result<BTreeMap<String, String>, Unreachable> {
        self.now().environment()
    }

    fn admits(&self) -> &Admits {
        self.now().admits()
    }

    fn memory_available(&self) -> Memory {
        self.now().memory_available()
    }

    fn memory_pressure(&self) -> Option<os::MemoryPressure> {
        self.now().memory_pressure()
    }

    fn memory_total(&self) -> Memory {
        self.now().memory_total()
    }

    fn memory_limit(&self) -> Option<u64> {
        self.now().memory_limit()
    }

    fn disk(&self, dir: &Path) -> Result<Disk, String> {
        self.now().disk(dir)
    }

    fn cores(&self) -> Cores {
        self.now().cores()
    }

    fn cpu_used_by_all(&self) -> Result<Duration, String> {
        self.now().cpu_used_by_all()
    }

    fn memory_held(&self, name: &JobName) -> Memory {
        self.now().memory_held(name)
    }

    fn cpu_used(&self, name: &JobName) -> Result<Option<Duration>, Unreachable> {
        self.now().cpu_used(name)
    }

    fn asleep(&self, name: &JobName) -> Option<Duration> {
        self.now().asleep(name)
    }

    fn waits_for_folder(&self, name: &JobName) -> Result<Option<HeldFolder>, String> {
        self.now().waits_for_folder(name)
    }

    fn held_peak(&self, name: &JobName) -> Option<HeldPeak> {
        self.now().held_peak(name)
    }

    fn keep_held_peak(&self, name: &JobName, peak: Option<HeldPeak>) -> Result<(), Unreachable> {
        self.now().keep_held_peak(name, peak)
    }

    fn promised(&self) -> Result<Vec<Promised>, Unreachable> {
        self.now().promised()
    }

    fn reserved(&self) -> Result<Vec<Reserved>, Unreachable> {
        self.now().reserved()
    }

    fn line(&self) -> Result<Vec<InLine>, Unreachable> {
        self.now().line()
    }

    fn admission(&self) -> Result<Admission, NotAdmitted> {
        self.now().admission()
    }

    fn names_other_factories(&self) -> bool {
        self.now().names_other_factories()
    }

    fn manager_answers(&self) -> Result<(), NoManager> {
        self.now().manager_answers()
    }

    fn slow_manager(&self) -> Option<SlowManager> {
        self.now().slow_manager()
    }

    fn units_held(&self) -> Result<UnitsHeld, Unreachable> {
        self.now().units_held()
    }

    fn install_service(&self, service: &Service) -> Result<Installed, InstallError> {
        self.now().install_service(service)
    }

    fn service_env(
        &self,
        name: &JobName,
    ) -> Result<Option<BTreeMap<String, String>>, InstallError> {
        self.now().service_env(name)
    }

    fn services(&self, prefix: &str) -> Result<Vec<ServiceSeen>, Unreachable> {
        self.now().services(prefix)
    }

    fn start_service(&self, name: &JobName, restart: bool) -> Result<(), Unreachable> {
        self.now().start_service(name, restart)
    }

    fn disable_service(&self, name: &JobName) -> Result<(), Unreachable> {
        self.now().disable_service(name)
    }

    fn remove_service(&self, name: &JobName) -> Result<(), InstallError> {
        self.now().remove_service(name)
    }

    fn set_timer(&self, timed: &TimedCommand) -> Result<(), InstallError> {
        self.now().set_timer(timed)
    }

    fn remove_timer(&self, name: &JobName) -> Result<(), InstallError> {
        self.now().remove_timer(name)
    }

    fn lingering(&self) -> Lingering {
        self.now().lingering()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnderAnotherRunner {
    pub started_under: String,
    pub in_use: &'static str,
}

impl Display for UnderAnotherRunner {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let UnderAnotherRunner {
            started_under,
            in_use,
        } = self;
        write!(
            f,
            "it was started under the job runner {started_under}, and this machine's is {in_use} now, which cannot tell how it goes on. Set job_runner = {started_under:?} in {} to follow or stop it",
            machine_file().display()
        )
    }
}

impl Job {
    pub fn started_under(&self) -> &str {
        self.spec
            .runner
            .as_deref()
            .unwrap_or(RunnerKind::usual_on(System::HERE).in_a_word())
    }

    pub(crate) fn under_another_runner_than(&self, os: &dyn Os) -> Option<UnderAnotherRunner> {
        let in_use = os::runner_in_a_word(os);
        (self.started_under() != in_use).then(|| UnderAnotherRunner {
            started_under: self.started_under().to_owned(),
            in_use,
        })
    }

    pub fn observed_by(&self, os: &dyn Os) -> Observed {
        let os = os.picked_now().unwrap_or(os);
        match self.under_another_runner_than(os) {
            Some(under) => Observed::Unknown {
                why: under.to_string(),
            },
            None => os.observe(&self.name),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use os::{JobName, Os, RunnerKind};
    use test_services::Scripted;

    use super::PickedAtEachUse;

    #[test]
    fn a_runner_picked_at_each_use_goes_by_the_file_as_it_stands_and_by_its_last_word_once_broken()
    {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("machine.toml");
        let own = [os::SERVICE_MANAGER, os::JOB_SUPERVISOR].map(|name| {
            let runner = Scripted::called(name);
            runner.set_job_of_process(7, &JobName::new(format!("wf-{}", name.len())).unwrap());
            Arc::new(runner)
        });
        let picked = PickedAtEachUse::by(
            file.clone(),
            || None,
            |kind| match kind {
                RunnerKind::Systemd => own[0].clone(),
                RunnerKind::Supervisor => own[1].clone(),
            },
        )
        .unwrap();
        let usual = os::runner_in_a_word(&picked);
        assert_eq!(usual, RunnerKind::usual_on(os::System::HERE).in_a_word());
        for (text, name) in [
            ("job_runner = \"supervisor\"", os::JOB_SUPERVISOR),
            ("job_runner = ", os::JOB_SUPERVISOR),
            ("job_runner = \"launchd\"", os::JOB_SUPERVISOR),
        ] {
            std::fs::write(&file, text).unwrap();
            assert_eq!(picked.runner_name(), name, "{text}");
            let job = picked.job_of_process(7).unwrap();
            assert_eq!(job.as_str(), format!("wf-{}", name.len()), "{text}");
        }
        let held = picked.picked_now().unwrap();
        std::fs::remove_file(&file).unwrap();
        assert_eq!(held.runner_name(), os::JOB_SUPERVISOR);
        assert_eq!(os::runner_in_a_word(&picked), usual);
    }
}

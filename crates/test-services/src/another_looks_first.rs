use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use os::{
    Admission, Cores, Disk, ForgetError, HeldFolder, HeldPeak, InLine, JobName, JobSpec, Memory,
    NotAdmitted, Observed, Os, Promised, Reserved, StartError, Unreachable,
};

use crate::Scripted;

type Meanwhile<'a> = Box<dyn FnOnce(&Scripted) + 'a>;

pub struct AnotherLooksFirst<'a> {
    os: &'a Scripted,
    meanwhile: Mutex<Option<Meanwhile<'a>>>,
    once: Box<dyn Fn(&JobName) -> bool + 'a>,
    answers_from_before: bool,
}

impl<'a> AnotherLooksFirst<'a> {
    pub fn before(os: &'a Scripted, meanwhile: impl FnOnce(&Scripted) + 'a) -> Self {
        AnotherLooksFirst {
            os,
            meanwhile: Mutex::new(Some(Box::new(meanwhile))),
            once: Box::new(|_| true),
            answers_from_before: false,
        }
    }

    pub fn after(os: &'a Scripted, meanwhile: impl FnOnce(&Scripted) + 'a) -> Self {
        AnotherLooksFirst {
            answers_from_before: true,
            ..AnotherLooksFirst::before(os, meanwhile)
        }
    }

    pub fn once(self, looks_at: impl Fn(&JobName) -> bool + 'a) -> Self {
        AnotherLooksFirst {
            once: Box::new(looks_at),
            ..self
        }
    }

    pub fn has_acted(&self) -> bool {
        self.meanwhile
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
    }

    fn the_other_process_acts(&self, looked_at: &JobName) {
        if !(self.once)(looked_at) {
            return;
        }
        let meanwhile = self
            .meanwhile
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(meanwhile) = meanwhile {
            meanwhile(self.os);
        }
    }
}

impl Os for AnotherLooksFirst<'_> {
    fn runner_name(&self) -> &'static str {
        self.os.runner_name()
    }

    fn running_image(&self) -> &Path {
        self.os.running_image()
    }

    fn job_of_process(&self, pid: u32) -> Option<JobName> {
        self.os.job_of_process(pid)
    }

    fn admits(&self) -> &os::Admits {
        self.os.admits()
    }

    fn memory_limit(&self) -> Option<u64> {
        self.os.memory_limit()
    }

    fn memory_total(&self) -> Memory {
        self.os.memory_total()
    }

    fn environment(&self) -> Result<std::collections::BTreeMap<String, String>, Unreachable> {
        self.os.environment()
    }

    fn find_program(
        &self,
        dir: &std::path::Path,
        program: &str,
        path: Option<&str>,
    ) -> os::FoundProgram {
        self.os.find_program(dir, program, path)
    }

    fn path_for_a_job(&self, env: &std::collections::BTreeMap<String, String>) -> os::JobPath {
        self.os.path_for_a_job(env)
    }

    fn start(&self, spec: &JobSpec) -> Result<(), StartError> {
        self.os.start(spec)
    }

    fn observe(&self, name: &JobName) -> Observed {
        if self.answers_from_before {
            let seen = self.os.observe(name);
            self.the_other_process_acts(name);
            return seen;
        }
        self.the_other_process_acts(name);
        self.os.observe(name)
    }

    fn stop(&self, name: &JobName) -> Result<(), Unreachable> {
        self.os.stop(name)
    }

    fn forget(&self, name: &JobName, stop_timeout: Option<Duration>) -> Result<(), ForgetError> {
        self.os.forget(name, stop_timeout)
    }

    fn names(&self, prefix: &str) -> Result<Vec<JobName>, Unreachable> {
        self.os.names(prefix)
    }

    fn memory_available(&self) -> Memory {
        self.os.memory_available()
    }

    fn memory_pressure(&self) -> Option<os::MemoryPressure> {
        self.os.memory_pressure()
    }

    fn disk(&self, dir: &Path) -> Result<Disk, String> {
        self.os.disk(dir)
    }

    fn who_listens(
        &self,
        ports: &std::collections::BTreeSet<u16>,
    ) -> Result<std::collections::BTreeMap<u16, os::PortHolder>, String> {
        self.os.who_listens(ports)
    }

    fn cores(&self) -> Cores {
        self.os.cores()
    }

    fn cpu_used_by_all(&self) -> Result<Duration, String> {
        self.os.cpu_used_by_all()
    }

    fn memory_held(&self, name: &JobName) -> Memory {
        self.os.memory_held(name)
    }

    fn cpu_used(&self, name: &JobName) -> Result<Option<Duration>, Unreachable> {
        self.os.cpu_used(name)
    }

    fn asleep(&self, name: &JobName) -> Option<Duration> {
        self.os.asleep(name)
    }

    fn waits_for_folder(&self, name: &JobName) -> Result<Option<HeldFolder>, String> {
        self.os.waits_for_folder(name)
    }

    fn held_peak(&self, name: &JobName) -> Option<HeldPeak> {
        self.os.held_peak(name)
    }

    fn keep_held_peak(&self, name: &JobName, peak: Option<HeldPeak>) -> Result<(), Unreachable> {
        self.os.keep_held_peak(name, peak)
    }

    fn promised(&self) -> Result<Vec<Promised>, Unreachable> {
        self.os.promised()
    }

    fn reserved(&self) -> Result<Vec<Reserved>, Unreachable> {
        self.os.reserved()
    }

    fn line(&self) -> Result<Vec<InLine>, Unreachable> {
        self.os.line()
    }

    fn admission(&self) -> Result<Admission, NotAdmitted> {
        self.os.admission()
    }
}

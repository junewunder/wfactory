use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use os::{
    Admission, Cores, Disk, ForgetError, HeldFolder, HeldPeak, InLine, InstallError, JobName,
    JobSpec, Lingering, Memory, NoManager, NotAdmitted, Observed, Os, Promised, ReadLimits,
    Reserved, StartError, Unreachable,
};
use serde::Serialize;

use super::clock_time;
use crate::up::KeepersService;

pub const OUTSIDE_LIMIT: Duration = Duration::from_secs(5);
pub const SERVICE_READS: ReadLimits = ReadLimits::each(Duration::from_millis(1500));
const SERVICES_LIMIT: Duration = Duration::from_secs(3);
const DISK_LIMIT: Duration = Duration::from_secs(1);
const _: () = assert!(
    OUTSIDE_LIMIT.as_millis()
        + SERVICES_LIMIT.as_millis()
        + DISK_LIMIT.as_millis()
        + super::not_written::LOG_LIMIT.as_millis()
        < 10_000,
    "status answers within a few seconds: lower one of the limits it waits for others"
);

pub fn part<T>(name: &'static str, read: impl FnOnce() -> T) -> T {
    tracing::info_span!("status.part", part = name).in_scope(read)
}

pub fn within<T: Send + 'static>(
    limit: Duration,
    read: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(read());
    });
    receiver.recv_timeout(limit).ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outside {
    Git,
    Github,
    ServiceManager,
    Disk,
}

impl Outside {
    pub fn gave_no_answer(self, limit: Duration) -> String {
        format!("{} gave no answer within {limit:?}", self.name())
    }

    fn name(self) -> &'static str {
        match self {
            Outside::Git => "git",
            Outside::Github => "GitHub",
            Outside::ServiceManager => "the service manager",
            Outside::Disk => "the disk",
        }
    }

    fn shown_instead(self) -> &'static str {
        match self {
            Outside::Git => "what needs the checkout is left out",
            Outside::Github => "its issues are left out",
            Outside::ServiceManager => "jobs are shown as last recorded",
            Outside::Disk => "free space is left out",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotRead {
    pub part: Outside,
    pub why: String,
    pub shown_from: Option<Timestamp>,
    pub age_seconds: Option<i64>,
    pub instead: String,
}

impl NotRead {
    pub fn left_out(part: Outside, why: String) -> NotRead {
        NotRead {
            part,
            why,
            shown_from: None,
            age_seconds: None,
            instead: part.shown_instead().to_owned(),
        }
    }

    pub fn with_no_earlier_listing(self) -> NotRead {
        NotRead {
            instead: format!("{}, as no earlier listing is kept", self.instead),
            ..self
        }
    }

    pub fn shown_from(self, at: Timestamp, now: Timestamp) -> NotRead {
        let age = now.duration_since(at).as_secs().max(0);
        NotRead {
            shown_from: Some(at),
            age_seconds: Some(age),
            instead: format!(
                "issues are shown as listed at {}, {:#} ago",
                clock_time(at),
                SignedDuration::from_secs(age)
            ),
            ..self
        }
    }

    pub fn line(&self) -> String {
        format!("not read: {}; {}\n", self.why, self.instead)
    }
}

type ReadsDisk = fn(&Path) -> Result<Disk, String>;

pub struct AsksBriefly<'a> {
    os: &'a dyn Os,
    keepers_service: &'a KeepersService,
    disk: ReadsDisk,
    limit: Duration,
    left: Cell<Duration>,
    unread: RefCell<Option<String>>,
    disk_unread: RefCell<Option<String>>,
}

impl<'a> AsksBriefly<'a> {
    pub fn of(os: &'a dyn Os, keepers_service: &'a KeepersService) -> AsksBriefly<'a> {
        AsksBriefly::within(os, keepers_service, Disk::read, SERVICES_LIMIT)
    }

    fn within(
        os: &'a dyn Os,
        keepers_service: &'a KeepersService,
        disk: ReadsDisk,
        limit: Duration,
    ) -> AsksBriefly<'a> {
        AsksBriefly {
            os,
            keepers_service,
            disk,
            limit,
            left: Cell::new(limit),
            unread: RefCell::new(None),
            disk_unread: RefCell::new(None),
        }
    }

    pub fn not_read(&self) -> Vec<NotRead> {
        [
            (Outside::ServiceManager, &self.unread),
            (Outside::Disk, &self.disk_unread),
        ]
        .into_iter()
        .filter_map(|(part, why)| Some(NotRead::left_out(part, why.borrow().clone()?)))
        .collect()
    }

    pub fn has_time_left(&self) -> bool {
        !self.left.get().is_zero()
    }

    fn asked<T>(
        &self,
        asked: &'static str,
        ask: impl FnOnce() -> T,
        unanswered: impl FnOnce(&T) -> Option<String>,
        instead: impl FnOnce(String) -> T,
    ) -> T {
        if !self.has_time_left() {
            let why = format!(
                "{asked} took over {:?} to answer, so it was asked no more",
                self.limit
            );
            self.unread.borrow_mut().get_or_insert_with(|| why.clone());
            return instead(why);
        }
        let began = os::call_began();
        let answer = ask();
        self.left
            .set(self.left.get().saturating_sub(began.elapsed()));
        if let Some(why) = unanswered(&answer) {
            self.unread.borrow_mut().get_or_insert(why);
        }
        answer
    }

    fn reachable<T>(&self, ask: impl FnOnce() -> Result<T, Unreachable>) -> Result<T, Unreachable> {
        self.reachable_by(self.os.runner_name(), ask)
    }

    fn reachable_by<T>(
        &self,
        runner: &'static str,
        ask: impl FnOnce() -> Result<T, Unreachable>,
    ) -> Result<T, Unreachable> {
        self.asked(
            runner,
            ask,
            |answer| answer.as_ref().err().map(|error| error.why.clone()),
            |why| Err(Unreachable { runner, why }),
        )
    }
}

impl Os for AsksBriefly<'_> {
    fn runner_name(&self) -> &'static str {
        self.os.runner_name()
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

    fn find_program(
        &self,
        dir: &std::path::Path,
        program: &str,
        path: Option<&str>,
    ) -> os::FoundProgram {
        self.os.find_program(dir, program, path)
    }

    fn path_for_a_job(&self, env: &BTreeMap<String, String>) -> os::JobPath {
        self.os.path_for_a_job(env)
    }

    fn start(&self, spec: &JobSpec) -> Result<(), StartError> {
        self.os.start(spec)
    }

    fn observe(&self, name: &JobName) -> Observed {
        self.asked(
            self.os.runner_name(),
            || self.os.observe(name),
            |observed| match observed {
                Observed::Unknown { why } => Some(why.clone()),
                _ => None,
            },
            |why| Observed::Unknown { why },
        )
    }

    fn stop(&self, name: &JobName) -> Result<(), Unreachable> {
        self.reachable(|| self.os.stop(name))
    }

    fn forget(&self, name: &JobName, stop_timeout: Option<Duration>) -> Result<(), ForgetError> {
        self.os.forget(name, stop_timeout)
    }

    fn names(&self, prefix: &str) -> Result<Vec<JobName>, Unreachable> {
        self.reachable(|| self.os.names(prefix))
    }

    fn memory_available(&self) -> Memory {
        self.os.memory_available()
    }

    fn memory_pressure(&self) -> Option<os::MemoryPressure> {
        self.os.memory_pressure()
    }

    fn disk(&self, dir: &Path) -> Result<Disk, String> {
        let (read, at) = (self.disk, dir.to_path_buf());
        let answer = within(DISK_LIMIT, move || read(&at))
            .unwrap_or_else(|| Err(Outside::Disk.gave_no_answer(DISK_LIMIT)));
        if let Err(why) = &answer {
            self.disk_unread.replace(Some(why.clone()));
        }
        answer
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
        self.reachable(|| self.os.cpu_used(name))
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
        self.reachable(|| self.os.promised())
    }

    fn reserved(&self) -> Result<Vec<Reserved>, Unreachable> {
        self.reachable(|| self.os.reserved())
    }

    fn line(&self) -> Result<Vec<InLine>, Unreachable> {
        self.reachable(|| self.os.line())
    }

    fn admission(&self) -> Result<Admission, NotAdmitted> {
        self.os.admission()
    }

    fn manager_answers(&self) -> Result<(), NoManager> {
        let runner = self.os.runner_name();
        self.asked(
            runner,
            || self.os.manager_answers(),
            |answer| match answer {
                Ok(()) => None,
                Err(
                    NoManager::Missing { why }
                    | NoManager::Refused(Unreachable { why, .. })
                    | NoManager::NoAnswer(Unreachable { why, .. }),
                ) => Some(why.clone()),
            },
            |why| Err(NoManager::NoAnswer(Unreachable { runner, why })),
        )
    }

    fn slow_manager(&self) -> Option<os::SlowManager> {
        self.os.slow_manager()
    }

    fn units_held(&self) -> Result<os::UnitsHeld, Unreachable> {
        self.reachable(|| self.os.units_held())
    }

    fn environment(&self) -> Result<BTreeMap<String, String>, Unreachable> {
        self.reachable_by(self.keepers_service.manager_name(), || {
            self.keepers_service.environment()
        })
    }

    fn names_other_factories(&self) -> bool {
        self.os.names_other_factories()
    }

    fn services(&self, prefix: &str) -> Result<Vec<os::ServiceSeen>, Unreachable> {
        self.reachable_by(self.keepers_service.manager_name(), || {
            self.keepers_service.services(prefix)
        })
    }

    fn service_env(
        &self,
        name: &JobName,
    ) -> Result<Option<BTreeMap<String, String>>, InstallError> {
        self.keepers_service.env(name)
    }

    fn lingering(&self) -> Lingering {
        self.keepers_service.lingering()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use os::{Observed, Os};

    use super::{AsksBriefly, Outside};
    use crate::up::KeepersService;

    fn no_service() -> KeepersService {
        KeepersService::run_by(test_services::Scripted::new())
    }

    #[test]
    fn jobs_are_read_from_their_runner_and_only_the_keepers_service_from_its_manager() {
        let runner = test_services::Scripted::called("the supervisor");
        let name = os::JobName::new("wf-1-1").unwrap();
        runner.set_job_of_process(7, &name);
        let manager = test_services::Scripted::new();
        manager.set_lingering(os::Lingering::On);
        manager.set_environment([(String::from("A"), String::from("b"))].into());
        let service = KeepersService::run_by(manager);
        let brief = AsksBriefly::of(&runner, &service);
        assert_eq!(brief.runner_name(), "the supervisor");
        assert_eq!(brief.job_of_process(7), Some(name.clone()));
        assert_eq!(brief.observe(&name), Observed::Absent);
        assert_eq!(runner.calls(), [test_services::Call::Observe(name.clone())]);
        assert_eq!(brief.lingering(), os::Lingering::On);
        assert_eq!(brief.environment().unwrap()["A"], "b");
        assert_eq!(brief.service_env(&name), Ok(None));
        assert_eq!(runner.calls().len(), 1, "{:?}", runner.calls());
    }

    #[test]
    fn a_service_manager_that_used_up_its_time_is_asked_no_more_and_named_once() {
        let os = test_services::Scripted::new();
        let service = no_service();
        let brief = AsksBriefly::within(&os, &service, os::Disk::read, Duration::ZERO);
        let name = os::JobName::new("wf-1-1").unwrap();
        assert!(!brief.has_time_left());
        assert!(matches!(brief.observe(&name), Observed::Unknown { .. }));
        assert!(brief.names("wf-").is_err());
        assert!(brief.cpu_used(&name).is_err());
        assert!(os.calls().is_empty(), "{:?}", os.calls());
        let not_read = brief.not_read();
        assert_eq!(not_read.len(), 1, "{not_read:?}");
        assert_eq!(not_read[0].part, Outside::ServiceManager);
    }

    #[test]
    fn processor_time_the_service_manager_does_not_tell_is_named_as_not_read() {
        let os = test_services::Scripted::new();
        let service = no_service();
        let brief = AsksBriefly::within(&os, &service, os::Disk::read, Duration::from_secs(60));
        let name = os::JobName::new("wf-1-1").unwrap();
        os.set_cpu_used(&name, Duration::from_millis(130));
        assert_eq!(brief.cpu_used(&name), Ok(Some(Duration::from_millis(130))));
        assert_eq!(brief.not_read(), []);
        os.unreachable("jammed");
        assert!(brief.cpu_used(&name).is_err());
        let not_read = brief.not_read();
        assert_eq!(not_read.len(), 1, "{not_read:?}");
        assert_eq!(not_read[0].part, Outside::ServiceManager);
        assert_eq!(not_read[0].why, "jammed");
    }

    #[test]
    fn a_disk_that_gives_no_answer_is_named_and_not_waited_for() {
        fn hangs(_: &std::path::Path) -> Result<os::Disk, String> {
            std::thread::sleep(Duration::from_secs(120));
            Err(String::from("too late"))
        }
        let os = test_services::Scripted::new();
        let service = no_service();
        let brief = AsksBriefly::within(&os, &service, hangs, Duration::from_secs(60));
        let why = brief.disk(std::path::Path::new("/")).unwrap_err();
        assert_eq!(why, "the disk gave no answer within 1s");
        assert_eq!(brief.not_read()[0].part, Outside::Disk);
        assert_eq!(
            brief.not_read()[0].line(),
            "not read: the disk gave no answer within 1s; free space is left out\n"
        );
    }
}

use std::fmt::{Display, Formatter};
use std::str::FromStr;
use std::sync::{Arc, OnceLock};

use crate::{JOB_SUPERVISOR, Os, ReadLimits, SETUP_EXIT_CODES, Supervised, System, Systemd};

pub type JobRunner = Arc<dyn Os + Send + Sync>;

pub const SERVICE_MANAGER: &str = "the service manager";

pub const SANDBOX_EXEC_EXIT_CODES: [i32; 2] = [65, 71];

pub const A_JOB_RUNNER: &str = "the job runner";

static STANDS_IN: OnceLock<JobRunner> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnerKind {
    Systemd,
    Supervisor,
}

impl RunnerKind {
    pub const ALL: [RunnerKind; 2] = [RunnerKind::Systemd, RunnerKind::Supervisor];

    pub fn usual_on(system: System) -> RunnerKind {
        match system {
            System::Linux => RunnerKind::Systemd,
            System::MacOs => RunnerKind::Supervisor,
        }
    }

    pub fn runs_on(self, system: System) -> bool {
        self == RunnerKind::Supervisor || system == System::Linux
    }

    pub fn in_a_word(self) -> &'static str {
        match self {
            RunnerKind::Systemd => "systemd",
            RunnerKind::Supervisor => "supervisor",
        }
    }

    pub fn may_say_the_fence_failed(self, exit: i32) -> bool {
        match self {
            RunnerKind::Systemd => SETUP_EXIT_CODES.contains(&exit),
            RunnerKind::Supervisor => SANDBOX_EXEC_EXIT_CODES.contains(&exit),
        }
    }

    fn runner_name(self) -> &'static str {
        match self {
            RunnerKind::Systemd => SERVICE_MANAGER,
            RunnerKind::Supervisor => JOB_SUPERVISOR,
        }
    }
}

impl Display for RunnerKind {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.in_a_word())
    }
}

impl FromStr for RunnerKind {
    type Err = String;

    fn from_str(word: &str) -> Result<RunnerKind, String> {
        RunnerKind::ALL
            .into_iter()
            .find(|kind| kind.in_a_word() == word)
            .ok_or_else(|| {
                let known = RunnerKind::ALL.map(|kind| format!("{:?}", kind.in_a_word()));
                format!("{word:?} is no job runner: use {}", known.join(" or "))
            })
    }
}

pub fn runner_in_a_word(runner: &dyn Os) -> &'static str {
    let name = runner.runner_name();
    RunnerKind::ALL
        .into_iter()
        .find(|kind| kind.runner_name() == name)
        .map_or(name, RunnerKind::in_a_word)
}

pub fn runner_of_kind(kind: RunnerKind, limits: ReadLimits) -> JobRunner {
    match kind {
        RunnerKind::Systemd => Arc::new(Systemd::new().with_read_limits(limits)),
        RunnerKind::Supervisor => Arc::new(Supervised::new()),
    }
}

pub fn stand_in_for_the_job_runner(runner: JobRunner) -> Result<(), JobRunner> {
    STANDS_IN.set(runner)
}

pub fn what_stands_in_for_the_job_runner() -> Option<JobRunner> {
    STANDS_IN.get().cloned()
}

#[cfg(test)]
mod tests {
    use super::{RunnerKind, runner_in_a_word, runner_of_kind};
    use crate::{READ_LIMITS, System};

    #[test]
    fn each_kind_of_runner_is_made_and_told_by_the_word_the_machine_file_takes() {
        for kind in RunnerKind::ALL {
            assert_eq!(kind.in_a_word().parse(), Ok(kind));
            assert_eq!(
                runner_in_a_word(&*runner_of_kind(kind, READ_LIMITS)),
                kind.in_a_word()
            );
        }
        assert_eq!(
            "launchd".parse::<RunnerKind>(),
            Err(String::from(
                "\"launchd\" is no job runner: use \"systemd\" or \"supervisor\""
            ))
        );
    }

    #[test]
    fn a_mac_runs_jobs_under_the_supervisor_alone_and_linux_under_systemd_unless_told() {
        assert_eq!(RunnerKind::usual_on(System::Linux), RunnerKind::Systemd);
        assert_eq!(RunnerKind::usual_on(System::MacOs), RunnerKind::Supervisor);
        assert!(!RunnerKind::Systemd.runs_on(System::MacOs));
        assert!(RunnerKind::Supervisor.runs_on(System::Linux));
    }
}

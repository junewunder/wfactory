use std::fmt::{Display, Formatter};

use os::{JobRunner, Observed, Os, READ_LIMITS, ReadLimits, RunnerKind, System};
use serde::Serialize;

use crate::machine::runner_for;
use crate::{BadMachineFile, Job, machine_file};

pub fn job_runner() -> Result<JobRunner, BadMachineFile> {
    job_runner_read_within(READ_LIMITS)
}

pub fn job_runner_read_within(limits: ReadLimits) -> Result<JobRunner, BadMachineFile> {
    match os::what_stands_in_for_the_job_runner() {
        Some(runner) => Ok(runner),
        None => Ok(os::runner_of_kind(runner_for(&machine_file())?, limits)),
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
        match self.under_another_runner_than(os) {
            Some(under) => Observed::Unknown {
                why: under.to_string(),
            },
            None => os.observe(&self.name),
        }
    }
}

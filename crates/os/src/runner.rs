use std::sync::{Arc, OnceLock};

use crate::{Os, READ_LIMITS, ReadLimits, Systemd};

pub type JobRunner = Arc<dyn Os + Send + Sync>;

pub const SERVICE_MANAGER: &str = "the service manager";

pub const A_JOB_RUNNER: &str = "the job runner";

static STANDS_IN: OnceLock<JobRunner> = OnceLock::new();

pub fn job_runner() -> JobRunner {
    job_runner_read_within(READ_LIMITS)
}

pub fn job_runner_read_within(limits: ReadLimits) -> JobRunner {
    STANDS_IN
        .get()
        .cloned()
        .unwrap_or_else(|| Arc::new(Systemd::new().with_read_limits(limits)))
}

pub fn stand_in_for_the_job_runner(runner: JobRunner) -> Result<(), JobRunner> {
    STANDS_IN.set(runner)
}

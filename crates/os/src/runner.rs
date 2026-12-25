use std::sync::{Arc, OnceLock};

use crate::{Os, Systemd};

pub type JobRunner = Arc<dyn Os + Send + Sync>;

pub const SERVICE_MANAGER: &str = "the service manager";

pub const A_JOB_RUNNER: &str = "the job runner";

static STANDS_IN: OnceLock<JobRunner> = OnceLock::new();

pub fn job_runner() -> JobRunner {
    STANDS_IN
        .get()
        .cloned()
        .unwrap_or_else(|| Arc::new(Systemd::new()))
}

pub fn stand_in_for_the_job_runner(runner: JobRunner) -> Result<(), JobRunner> {
    STANDS_IN.set(runner)
}

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use crate::launch::{LAUNCH_LIMITS, STALL_A_CALL_OUTLASTS};
use crate::promised::ADMISSION_WAIT;
use crate::run::{Ran, RunError, run};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadLimits {
    pub first_try: Duration,
    pub second_try: Duration,
}

pub const READ_LIMITS: ReadLimits = ReadLimits {
    first_try: Duration::from_secs(5),
    second_try: Duration::from_secs(11),
};

const _: () = assert!(
    READ_LIMITS.total().as_millis() > STALL_A_CALL_OUTLASTS.as_millis(),
    "a busy machine's service manager stalls this long and then answers: raise READ_LIMITS.second_try until both tries outlast STALL_A_CALL_OUTLASTS"
);

const _: () = assert!(
    READ_LIMITS
        .total()
        .saturating_add(LAUNCH_LIMITS.total())
        .as_millis()
        < ADMISSION_WAIT.as_millis(),
    "an admission is held while the running jobs are read and the job is launched: keep READ_LIMITS and LAUNCH_LIMITS together below ADMISSION_WAIT, or the next launch gives up behind one stall"
);

impl ReadLimits {
    pub const fn each(limit: Duration) -> ReadLimits {
        ReadLimits {
            first_try: limit,
            second_try: limit,
        }
    }

    pub const fn total(&self) -> Duration {
        self.first_try.saturating_add(self.second_try)
    }
}

pub(crate) fn read(program: &Path, args: &[OsString], limits: ReadLimits) -> Result<Ran, RunError> {
    match run(program, args, limits.first_try) {
        Err(RunError::NoAnswer(_)) => {}
        answered => return answered,
    }
    run(program, args, limits.second_try).map_err(|error| match error {
        RunError::NoAnswer(why) => RunError::NoAnswer(format!(
            "{why}, asked again after no answer within {:?}",
            limits.first_try
        )),
        failed @ RunError::Failed(_) => failed,
    })
}

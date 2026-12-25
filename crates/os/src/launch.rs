use std::ffi::OsString;
use std::time::Duration;

use crate::run::{Ran, RunError, call_began};
use crate::{JobName, Observed, SERVICE_MANAGER, Systemd, Unreachable};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaunchLimits {
    pub first_try: Duration,
    pub look: Duration,
    pub second_try: Duration,
}

pub const LAUNCH_LIMITS: LaunchLimits = LaunchLimits {
    first_try: Duration::from_secs(16),
    look: Duration::from_secs(3),
    second_try: Duration::from_secs(5),
};

pub const STALL_A_CALL_OUTLASTS: Duration = Duration::from_secs(15);

const _: () = assert!(
    LAUNCH_LIMITS.first_try.as_millis() > STALL_A_CALL_OUTLASTS.as_millis(),
    "a busy machine's service manager stalls this long and then answers: raise LAUNCH_LIMITS.first_try above STALL_A_CALL_OUTLASTS"
);

impl LaunchLimits {
    pub const fn each(limit: Duration) -> LaunchLimits {
        LaunchLimits {
            first_try: limit,
            look: limit,
            second_try: limit,
        }
    }

    pub const fn total(&self) -> Duration {
        self.first_try
            .saturating_add(self.look)
            .saturating_add(self.second_try)
            .saturating_add(self.look)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placed {
    InJobsSlice,
    WhereSystemdPuts,
}

type StartArgs<'a> = &'a dyn Fn(Placed) -> Vec<OsString>;

pub(crate) enum Launch {
    Answered,
    FoundByName,
    Refused(Ran),
    NotAsked(String),
}

impl Launch {
    fn from_answer(ran: Ran) -> Launch {
        if ran.succeeded() {
            Launch::Answered
        } else {
            Launch::Refused(ran)
        }
    }
}

pub(crate) const ANSWERED: &str = "answered";

pub(crate) fn log_launch(name: &JobName, tries: u32, took: Duration, ended: &str) {
    let took_ms = u64::try_from(took.as_millis()).unwrap_or(u64::MAX);
    if tries == 1 && ended == ANSWERED {
        tracing::info!(name: "os.launch", unit = name.as_str(), tries, took_ms, ended, "os.launch");
    } else {
        tracing::warn!(name: "os.launch", unit = name.as_str(), tries, took_ms, ended, "os.launch");
    }
}

impl Systemd {
    pub(crate) fn launch(
        &self,
        name: &JobName,
        args: StartArgs<'_>,
    ) -> Result<Launch, Unreachable> {
        let began = call_began();
        let (tries, launch) = self.launch_in_at_most_two_tries(name, args);
        let ended = match &launch {
            Ok(Launch::Answered) => ANSWERED,
            Ok(Launch::FoundByName) => "found_by_name",
            Ok(Launch::Refused(_)) => "refused",
            Ok(Launch::NotAsked(_)) => "not_asked",
            Err(_) => "unreachable",
        };
        log_launch(name, tries, began.elapsed(), ended);
        if matches!(launch, Ok(Launch::Answered | Launch::FoundByName)) {
            self.weigh_jobs_slice();
        }
        launch
    }

    fn launch_in_at_most_two_tries(
        &self,
        name: &JobName,
        args: StartArgs<'_>,
    ) -> (u32, Result<Launch, Unreachable>) {
        let in_slice = args(Placed::InJobsSlice);
        let limits = self.launch_limits;
        let unanswered = match self.asked(&self.systemd_run, &in_slice, limits.first_try) {
            Ok(ran) if !ran.succeeded() && self.refuses_jobs_slice(limits.look) => {
                return (2, self.launch_again(name, &args(Placed::WhereSystemdPuts)));
            }
            Ok(ran) => return (1, Ok(Launch::from_answer(ran))),
            Err(RunError::Failed(why)) => return (1, Ok(Launch::NotAsked(why))),
            Err(RunError::NoAnswer(why)) => why,
        };
        match self.is_loaded(name) {
            Ok(true) => (1, Ok(Launch::FoundByName)),
            Ok(false) => (2, self.launch_again(name, &in_slice)),
            Err(look) => (1, Err(neither_answered(&unanswered, &look))),
        }
    }

    fn launch_again(&self, name: &JobName, args: &[OsString]) -> Result<Launch, Unreachable> {
        let again = self.asked(&self.systemd_run, args, self.launch_limits.second_try);
        if again.as_ref().is_ok_and(Ran::succeeded) {
            return Ok(Launch::Answered);
        }
        match (again, self.is_loaded(name)) {
            (_, Ok(true)) => Ok(Launch::FoundByName),
            (Ok(refused), _) => Ok(Launch::Refused(refused)),
            (Err(error), Ok(false)) => Err(Unreachable {
                runner: SERVICE_MANAGER,
                why: format!("tried twice, and {name} is not there: {}", error.why()),
            }),
            (Err(error), Err(look)) => Err(neither_answered(&error.why(), &look)),
        }
    }

    fn is_loaded(&self, name: &JobName) -> Result<bool, Unreachable> {
        match self.observe_in_one_try(name, self.launch_limits.look) {
            Observed::Absent => Ok(false),
            Observed::Unknown { why } => Err(Unreachable {
                runner: SERVICE_MANAGER,
                why,
            }),
            Observed::NotStarted
            | Observed::Starting
            | Observed::Running { .. }
            | Observed::Ended(_)
            | Observed::Lost { .. } => Ok(true),
        }
    }
}

fn neither_answered(launch: &str, look: &Unreachable) -> Unreachable {
    Unreachable {
        runner: SERVICE_MANAGER,
        why: format!(
            "{launch}; then whether it had started could not be read: {}",
            look.why
        ),
    }
}

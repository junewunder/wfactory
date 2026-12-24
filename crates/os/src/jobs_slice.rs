use std::ffi::OsString;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::Systemd;
use crate::run::run;
use crate::systemd::refusal;

pub const JOBS_SLICE: &str = "wf.slice";

pub const JOBS_WEIGHT: u32 = 20;

pub const WEIGHT_OF_A_USUAL_UNIT: u32 = 100;

const _: () = assert!(
    JOBS_WEIGHT < WEIGHT_OF_A_USUAL_UNIT,
    "all jobs together give way to the person at the machine: keep JOBS_WEIGHT below what systemd gives every other unit"
);

#[derive(Debug, Clone, Default)]
pub(crate) struct JobsSlice {
    weighed: Arc<OnceLock<()>>,
    refusal_told: Arc<OnceLock<()>>,
}

impl JobsSlice {
    fn tell_once(&self, why: &str) {
        self.refusal_told.get_or_init(|| {
            tracing::warn!(name: "os.jobs_slice_refused", slice = JOBS_SLICE, why, "os.jobs_slice_refused");
        });
    }
}

pub fn slice_weight_args() -> Vec<OsString> {
    ["--user", "set-property", "--runtime", JOBS_SLICE]
        .map(OsString::from)
        .into_iter()
        .chain(["CPUWeight", "IOWeight"].map(|kind| format!("{kind}={JOBS_WEIGHT}").into()))
        .collect()
}

impl Systemd {
    pub(crate) fn weigh_jobs_slice(&self) {
        if self.jobs_slice.weighed.get().is_some() {
            return;
        }
        match run(
            &self.systemctl,
            &slice_weight_args(),
            self.launch_limits.look,
        ) {
            Ok(ran) if ran.succeeded() => {
                self.jobs_slice.weighed.get_or_init(|| ());
            }
            Ok(ran) => self
                .jobs_slice
                .tell_once(&refusal("systemctl set-property", &ran)),
            Err(_) => {}
        }
    }

    pub(crate) fn refuses_jobs_slice(&self, limit: Duration) -> bool {
        match self.systemctl_within(&["start"], JOBS_SLICE, limit) {
            Ok(ran) if !ran.succeeded() => {
                self.jobs_slice
                    .tell_once(&refusal(&format!("systemctl start {JOBS_SLICE}"), &ran));
                true
            }
            _ => false,
        }
    }
}

use anyhow::Context;
use jiff::Timestamp;
use lane::{FailedCheckStep, FixAsked};
use store::Store;
use wf::Hand;

use crate::assignment::AssignmentFiles;
use crate::calls::{Calls, StateLog};
use crate::check_reruns::CHECK_RERUN_UNCHANGED;
use crate::count::FrictionName;
use crate::fix::Fix;
use crate::friction::{Kind, name_of};
use crate::opened::Picked;
use crate::picked::calls_of;

pub struct Past {
    pub calls: Calls,
    pub(crate) reviews: Vec<FixAsked>,
    pub(crate) failed_checks: Vec<FailedCheckStep>,
    pub(crate) since: Timestamp,
}

impl Past {
    pub fn since(
        since: Timestamp,
        files: AssignmentFiles,
        hand: &Hand<'_>,
    ) -> anyhow::Result<Past> {
        let log = StateLog::open(hand.state_dir())?.with_assignment_in(files);
        let calls = calls_of(Picked::Both, &log, Some(since.as_microsecond()), &[], hand)
            .context("cannot read the past sessions")?;
        let store = Store::open_to_read(&hand.state_dir().join(wf::DATABASE_FILE))?;
        Ok(Past {
            calls: calls.each_session_once(),
            reviews: lane::fixes_asked(store.sql()?)?,
            failed_checks: lane::failed_check_steps(store.sql()?)?,
            since,
        })
    }

    pub fn of_calls(calls: Calls, since: Timestamp) -> Past {
        Past {
            calls,
            reviews: Vec::new(),
            failed_checks: Vec::new(),
            since,
        }
    }

    pub fn fix(&self, name: &str, min: usize) -> anyhow::Result<Fix> {
        if Kind::ReviewFinding.names(name) {
            return Fix::of_review_finding(&self.reviews, name, min);
        }
        if Kind::GateFailure.names(name) {
            return Fix::of_gate_failure(&self.failed_checks, name, min);
        }
        if Kind::EmptyInput.names(name) {
            return Fix::of_empty_input(&self.calls, name, min);
        }
        if name == name_of(Kind::Detour, CHECK_RERUN_UNCHANGED) {
            return Fix::of_check_reruns(&self.calls, min);
        }
        Fix::of_calls(&self.calls, &name.parse::<FrictionName>()?, min)
    }
}

use jiff::{SignedDuration, Timestamp};
use os::{MANAGER_JUDGED_OVER, Os, SERVICE_MANAGER, SlowManager};
use store::Store;
use tracker::{ManagerWatch, SlowManagerTold};

use crate::Error;

pub const CLEARS_FAILED_UNITS: &str = "systemctl --user reset-failed 'wf-*'";
const LOOKED_AT_EVERY: SignedDuration = SignedDuration::from_mins(1);
const COUNTED_EVERY: SignedDuration = SignedDuration::from_mins(10);

pub fn slow_manager(os: &dyn Os) -> Option<SlowManager> {
    if os.runner_name() != SERVICE_MANAGER {
        return None;
    }
    os.slow_manager()
}

fn time(at: Timestamp) -> impl std::fmt::Display {
    at.strftime("%Y-%m-%dT%H:%M:%SZ")
}

pub fn says_slow_manager(slow: &SlowManager) -> String {
    let holds = match &slow.units {
        Some(held) => format!(
            "It held {} units at {}, and {} of them had failed.",
            held.units,
            time(held.counted_at),
            held.failed
        ),
        None => String::from("It has not said how many units it holds."),
    };
    format!(
        "The user's service manager answers too slowly: {} calls to it got no answer in time since {}, the last at {}. Jobs and checks can fail for that alone. {holds} Failed units that pile up slow it down. `{CLEARS_FAILED_UNITS}` clears those of `wf-*` names, and a job among them whose end wf has not read yet is then recorded as lost. The fault ends once it answers in time and no call has gone unanswered for {} minutes.",
        slow.unanswered,
        time(slow.since),
        time(slow.last_unanswered),
        MANAGER_JUDGED_OVER.as_mins()
    )
}

fn is_due(last: Option<Timestamp>, every: SignedDuration, now: Timestamp) -> bool {
    last.is_none_or(|last| last > now || now.duration_since(last) >= every)
}

#[derive(Default)]
pub(crate) struct WatchesManager {
    looked_at: Option<Timestamp>,
    counted_at: Option<Timestamp>,
}

impl WatchesManager {
    pub(crate) fn look(
        &mut self,
        store: &mut Store,
        os: &dyn Os,
        now: Timestamp,
    ) -> Result<(), Error> {
        if !is_due(self.looked_at, LOOKED_AT_EVERY, now) {
            return Ok(());
        }
        self.looked_at = Some(now);
        let mut slow = slow_manager(os);
        if let Some(slow) = &mut slow
            && is_due(self.counted_at, COUNTED_EVERY, now)
        {
            self.counted_at = Some(now);
            match os.units_held() {
                Ok(units) => slow.units = Some(units),
                Err(error) => {
                    tracing::warn!(name: "keeper.units_not_counted", why = %error, "keeper.units_not_counted");
                }
            }
        }
        let told = slow.map(|slow| SlowManagerTold {
            since: slow.since,
            says: says_slow_manager(&slow),
        });
        ManagerWatch::new(store).see(told.as_ref(), now)?;
        Ok(())
    }
}

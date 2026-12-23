use jiff::SignedDuration;
use serde::Serialize;
use tracker::{Claim, Tracker, UnitId, Wait};

use super::units::{Moved, describe};
use crate::commands::{Call, open_store};
use crate::output::Render;

pub(super) fn claim(holder: &str, ttl: SignedDuration, call: Call<'_>) -> anyhow::Result<()> {
    let now = call.now;
    let mut store = open_store(call.state_dir, now)?;
    lane::expire_claims_of_gone_holders(
        &mut store,
        call.state_dir,
        tracker::DEFAULT_MAX_ATTEMPTS,
        now,
    )?;
    match Tracker::new(&mut store).claim(holder, ttl, now)? {
        Ok(claim) => call.out.show(&Claimed(claim)),
        Err(wait) => call.out.show(&Waiting { wait }),
    }
}

pub(super) fn renew(
    id: UnitId,
    attempt: u32,
    ttl: SignedDuration,
    call: Call<'_>,
) -> anyhow::Result<()> {
    let unit = call.tracker(|tracker| tracker.renew(id, attempt, ttl, call.now))?;
    call.out.show(&Moved(unit))
}

pub(super) fn finish(id: UnitId, attempt: u32, note: &str, call: Call<'_>) -> anyhow::Result<()> {
    let unit = call.tracker(|tracker| tracker.finish(id, attempt, note, call.now))?;
    call.out.show(&Moved(unit))
}

pub(super) fn release(
    id: UnitId,
    attempt: u32,
    reason: &str,
    call: Call<'_>,
) -> anyhow::Result<()> {
    let unit = call.tracker(|tracker| tracker.release(id, attempt, reason, call.now))?;
    call.out.show(&Moved(unit))
}

pub(super) fn escalate(
    id: UnitId,
    attempt: u32,
    reason: &str,
    call: Call<'_>,
) -> anyhow::Result<()> {
    let unit = call.tracker(|tracker| tracker.escalate(id, attempt, reason, call.now))?;
    call.out.show(&Moved(unit))
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Claimed(Claim);

impl Render for Claimed {
    fn human(&self) -> String {
        format!(
            "claimed unit {} at attempt {}: {}\n{}",
            self.0.unit.id,
            self.0.attempt,
            self.0.unit.title,
            describe(&self.0.unit)
        )
    }
}

#[derive(Debug, Serialize)]
struct Waiting {
    wait: Wait,
}

impl Render for Waiting {
    fn human(&self) -> String {
        self.wait.to_string()
    }
}

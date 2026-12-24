use jiff::SignedDuration;
use tracker::{Tracker, UnitId};

use super::call_off::wait_for_its_end;
use super::drop::LeftOpen;
use super::units::Moved;
use crate::commands::{Call, open_store};

pub(super) fn park(
    id: UnitId,
    note: &str,
    wait: Option<SignedDuration>,
    call: Call<'_>,
) -> anyhow::Result<()> {
    let mut store = open_store(call.state_dir, call.now)?;
    let mut tracker = Tracker::new(&mut store).acting(call.acting);
    let unit = tracker.park(id, note, call.now)?;
    let unit = wait_for_its_end(&tracker, unit, wait)?;
    call.out.show(&LeftOpen::of(&tracker, unit)?)
}

pub(super) fn unpark(id: UnitId, note: &str, call: Call<'_>) -> anyhow::Result<()> {
    let unit = call.acting_tracker(|tracker| tracker.unpark(id, note, call.now))?;
    call.out.show(&Moved(unit))
}

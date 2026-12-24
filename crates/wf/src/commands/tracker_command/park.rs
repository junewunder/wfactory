use tracker::UnitId;

use super::drop::LeftOpen;
use super::units::Moved;
use crate::commands::Call;

pub(super) fn park(id: UnitId, note: &str, call: Call<'_>) -> anyhow::Result<()> {
    let left = call.acting_tracker(|tracker| {
        let unit = tracker.park(id, note, call.now)?;
        LeftOpen::of(tracker, unit)
    })?;
    call.out.show(&left)
}

pub(super) fn unpark(id: UnitId, note: &str, call: Call<'_>) -> anyhow::Result<()> {
    let unit = call.acting_tracker(|tracker| tracker.unpark(id, note, call.now))?;
    call.out.show(&Moved(unit))
}

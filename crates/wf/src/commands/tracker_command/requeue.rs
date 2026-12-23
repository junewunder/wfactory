use tracker::UnitId;

use super::units::Moved;
use crate::commands::Call;

pub(super) fn requeue(id: UnitId, note: &str, call: Call<'_>) -> anyhow::Result<()> {
    let unit = call.acting_tracker(|tracker| tracker.requeue(id, note, call.now))?;
    call.out.show(&Moved(unit))
}

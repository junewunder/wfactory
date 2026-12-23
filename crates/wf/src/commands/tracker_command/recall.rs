use tracker::UnitId;

use super::units::Moved;
use crate::commands::Call;

pub(super) fn recall(id: UnitId, note: &str, call: Call<'_>) -> anyhow::Result<()> {
    let unit = call.acting_tracker(|tracker| tracker.recall(id, note, call.now))?;
    call.out.show(&Moved(unit))
}

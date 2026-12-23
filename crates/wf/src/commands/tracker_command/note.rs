use tracker::UnitId;

use super::units::Moved;
use crate::commands::Call;

pub(super) fn note(id: UnitId, text: &str, call: Call<'_>) -> anyhow::Result<()> {
    let unit = call.acting_tracker(|tracker| tracker.note(id, text, call.now))?;
    call.out.show(&Moved(unit))
}

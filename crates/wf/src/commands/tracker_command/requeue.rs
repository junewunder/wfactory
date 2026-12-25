use std::num::NonZeroU32;

use tracker::UnitId;

use super::units::Moved;
use crate::commands::Call;

pub(super) fn requeue(
    id: UnitId,
    attempts: Option<NonZeroU32>,
    note: &str,
    call: Call<'_>,
) -> anyhow::Result<()> {
    let unit = call.acting_tracker(|tracker| match attempts {
        Some(attempts) => tracker.requeue_with_attempts(id, attempts, note, call.now),
        None => tracker.requeue(id, note, call.now),
    })?;
    call.out.show(&Moved(unit))
}

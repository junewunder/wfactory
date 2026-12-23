use serde::Serialize;
use tracker::{Unit, UnitId};

use crate::commands::Call;
use crate::output::Render;

pub(super) fn prioritize(id: UnitId, priority: i64, call: Call<'_>) -> anyhow::Result<()> {
    let unit = call.acting_tracker(|tracker| tracker.prioritize(id, priority))?;
    call.out.show(&Reprioritized(unit))
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Reprioritized(Unit);

impl Render for Reprioritized {
    fn human(&self) -> String {
        format!("unit {} priority: {}", self.0.id, self.0.priority)
    }
}

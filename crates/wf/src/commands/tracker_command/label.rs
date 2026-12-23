use serde::Serialize;
use tracker::{LabelChange, Unit, UnitId};

use super::units::labels_cell;
use crate::commands::Call;
use crate::output::Render;

pub(super) fn label(id: UnitId, changes: &[LabelChange], call: Call<'_>) -> anyhow::Result<()> {
    let unit = call.tracker(|tracker| tracker.label(id, changes))?;
    call.out.show(&Relabelled(unit))
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Relabelled(Unit);

impl Render for Relabelled {
    fn human(&self) -> String {
        format!("unit {} labels: {}", self.0.id, labels_cell(&self.0))
    }
}

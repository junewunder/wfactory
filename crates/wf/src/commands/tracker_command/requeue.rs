use jiff::SignedDuration;
use serde::Serialize;
use tracker::{Tracker, Unit, UnitId};

use super::call_off::{said_of, wait_for_its_end};
use super::units::describe;
use crate::commands::{Call, open_store};
use crate::output::Render;

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Requeued(Unit);

impl Render for Requeued {
    fn human(&self) -> String {
        let mut lines = vec![describe(&self.0)];
        lines.extend(said_of(&self.0));
        lines.join("\n")
    }
}

pub(super) fn requeue(
    id: UnitId,
    note: &str,
    wait: Option<SignedDuration>,
    call: Call<'_>,
) -> anyhow::Result<()> {
    let mut store = open_store(call.state_dir, call.now)?;
    let mut tracker = Tracker::new(&mut store).acting(call.acting);
    let unit = tracker.requeue(id, note, call.now)?;
    call.out
        .show(&Requeued(wait_for_its_end(&tracker, unit, wait)?))
}

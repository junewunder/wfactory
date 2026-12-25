use serde::Serialize;
use tracker::{Need, On, UnitId};

use crate::commands::Call;
use crate::output::Render;

pub const PLAIN_WF_RUNS_NO_PROBES: &str = "plain wf knows no factory's probes: add a need on a probe with the factory's own command, which refuses a name it does not register";

pub(super) fn refuse_unregistered_probes(
    on: &[On],
    probes: Option<&[String]>,
) -> anyhow::Result<()> {
    match probes {
        Some(registered) => Ok(tracker::refuse_unregistered(on, registered)?),
        None if on.iter().any(|thing| matches!(thing, On::Probe { .. })) => {
            anyhow::bail!(PLAIN_WF_RUNS_NO_PROBES)
        }
        None => Ok(()),
    }
}

pub(super) fn need(id: UnitId, on: &On, call: Call<'_>) -> anyhow::Result<()> {
    refuse_unregistered_probes(std::slice::from_ref(on), call.factory.probes)?;
    let needs = call.tracker(|tracker| tracker.need(id, on, call.now))?;
    call.out.show(&NeedsOf { unit: id, needs })
}

pub(super) fn unneed(id: UnitId, on: &On, call: Call<'_>) -> anyhow::Result<()> {
    let needs = call.tracker(|tracker| tracker.unneed(id, on, call.now))?;
    call.out.show(&NeedsOf { unit: id, needs })
}

#[derive(Debug, Serialize)]
struct NeedsOf {
    unit: UnitId,
    needs: Vec<Need>,
}

impl Render for NeedsOf {
    fn human(&self) -> String {
        if self.needs.is_empty() {
            return format!("unit {} needs nothing", self.unit);
        }
        self.needs
            .iter()
            .map(|need| format!("unit {}: {}", self.unit, need_line(need)))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub(super) fn need_line(need: &Need) -> String {
    need_line_on(need, &need.on.to_string())
}

pub(super) fn need_line_on(need: &Need, on: &str) -> String {
    if need.met {
        format!("needed {on}, met")
    } else {
        format!("waits on {on}")
    }
}

use serde::Serialize;
use tracker::Exemption;

use crate::commands::Call;
use crate::output::Render;
use crate::unit_name::UnitName;

pub(super) fn exempt(which: &UnitName, call: Call<'_>) -> anyhow::Result<()> {
    let key = call.issue_key(which)?;
    let exemption = call.acting_tracker(|tracker| tracker.exempt(&key, call.now))?;
    call.out.show(&NowExempt(exemption))
}

pub(super) fn unexempt(which: &UnitName, call: Call<'_>) -> anyhow::Result<()> {
    let key = call.issue_key(which)?;
    let exemption = call.acting_tracker(|tracker| tracker.unexempt(&key, call.now))?;
    call.out.show(&NoLongerExempt(exemption))
}

fn named(exemption: &Exemption) -> String {
    match (&exemption.title, exemption.unit) {
        (Some(title), Some(unit)) => format!("{title:?} (unit {unit}, {})", exemption.key),
        _ => format!("{}, which has no unit yet,", exemption.key),
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct NowExempt(Exemption);

impl Render for NowExempt {
    fn human(&self) -> String {
        format!(
            "{} is exempt from the factory's hold: lanes take it by its priority, until it is done or `tracker unexempt` takes this back",
            named(&self.0)
        )
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct NoLongerExempt(Exemption);

impl Render for NoLongerExempt {
    fn human(&self) -> String {
        format!(
            "{} is no longer exempt: the factory's hold keeps it back like any other",
            named(&self.0)
        )
    }
}

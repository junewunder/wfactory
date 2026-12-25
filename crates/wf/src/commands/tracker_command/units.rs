use jiff::Timestamp;
use serde::Serialize;
use tracker::{Child, Unit};

use crate::output::Render;

pub(super) fn describe(unit: &Unit) -> String {
    describe_with_time(unit, |until| until.to_string())
}

pub(super) fn describe_with_time(unit: &Unit, said: impl FnOnce(Timestamp) -> String) -> String {
    let mut line = format!(
        "unit {}: {} (attempt {})",
        unit.id, unit.state, unit.attempt
    );
    if let (Some(holder), Some(until)) = (&unit.holder, unit.lease_until) {
        line.push_str(&format!(", held by {holder} until {}", said(until)));
    }
    if let Some(candidate) = unit.candidate {
        line.push_str(&format!(", candidate {candidate}"));
    }
    if unit.refusals > 0 {
        line.push_str(&format!(", refused {} times", unit.refusals));
    }
    line
}

pub(super) fn labels_cell(unit: &Unit) -> String {
    if unit.labels.is_empty() {
        String::from("-")
    } else {
        unit.labels.join(" ")
    }
}

pub(super) fn child_line(child: &Child) -> String {
    format!(
        "  unit {} {:?} ({}), key {}",
        child.unit.id, child.unit.title, child.unit.state, child.key
    )
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
pub(super) struct Moved(pub(super) Unit);

impl Render for Moved {
    fn human(&self) -> String {
        describe(&self.0)
    }
}

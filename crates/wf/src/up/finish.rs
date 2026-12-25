use serde::Serialize;
use tracker::{InFlight, Run, ToFinish};

use super::down::waits_on;
use super::sign_ins::local_time;
use crate::output::Render;

#[derive(Debug, Serialize)]
pub struct FinishLine {
    pub run: Run,
    pub dry_run: bool,
    #[serde(flatten)]
    pub to_finish: ToFinish,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_flight_unread: Option<String>,
}

impl Render for FinishLine {
    fn human(&self) -> String {
        let run = &self.run;
        let mut text = if self.dry_run {
            format!("nothing changed. down would do this to run {}: ", run.id)
        } else {
            format!("run {}: ", run.id)
        };
        text.push_str(&format!(
            "lanes claim nothing new, and the run {}. up before then keeps it open",
            ends_once_landed(run)
        ));
        if let Some(why) = &self.in_flight_unread {
            text.push_str(&format!(
                "\nwarning: the run ends so, but the units in flight could not be listed: {why}"
            ));
        } else {
            for line in to_finish_lines(&self.to_finish) {
                text.push_str(&format!("\n  {line}"));
            }
        }
        text
    }
}

pub fn ends_once_landed(run: &Run) -> String {
    let cut_off = run.finish_is_cut_off_at().map(|at| {
        format!(
            ", and at {} its grace of {:#} starts if something still is",
            local_time(at),
            run.grace
        )
    });
    format!(
        "ends once nothing is in flight any more{}",
        cut_off.unwrap_or_default()
    )
}

pub fn to_finish_lines(to_finish: &ToFinish) -> Vec<String> {
    let mut lines: Vec<String> = to_finish
        .waits_for
        .iter()
        .map(|unit| format!("waits for {}", in_flight(unit)))
        .collect();
    if lines.is_empty() {
        lines.push(String::from("nothing is in flight that it waits for"));
    }
    lines.extend(
        to_finish
            .left_waiting
            .iter()
            .map(|unit| format!("does not wait for {}", in_flight(unit))),
    );
    lines
}

fn in_flight(unit: &InFlight) -> String {
    format!(
        "unit {} {:?} (attempt {}, {}){}",
        unit.unit,
        unit.title,
        unit.attempt,
        unit.state,
        waits_on(&unit.on)
    )
}

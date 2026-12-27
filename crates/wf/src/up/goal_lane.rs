use machines::goal_lane::State;
use serde::Serialize;
use tracker::{GoalLane, Reading};

use super::sign_ins::local_time;
use crate::output::Render;

#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct GoalLaneChanged(pub GoalLane);

impl Render for GoalLaneChanged {
    fn human(&self) -> String {
        let lane = &self.0;
        let stands = match lane.state {
            State::Ending => String::from(
                "ends once its unit in flight is through; the run's other lanes take what is left under its label if they take that label",
            ),
            _ => format!("takes units labelled {} until it is ended", lane.label),
        };
        format!(
            "{} ({}) in run {} {stands}\n{}",
            lane.name,
            lane.holder,
            lane.run,
            goal_lines(lane, "  ")
        )
        .trim_end()
        .to_owned()
    }
}

pub(crate) fn goal_lines(lane: &GoalLane, indent: &str) -> String {
    let goal = &lane.goal;
    let mut text = format!("{indent}goal: {}\n", goal.text);
    let set = if goal.set_at == lane.started_at {
        String::new()
    } else {
        format!(
            ", goal set by {} at {} because {}",
            tracker::actor_in_words(&goal.set_by),
            local_time(goal.set_at),
            goal.why
        )
    };
    text.push_str(&format!(
        "{indent}started by {} at {}{set}\n",
        tracker::actor_in_words(&lane.started_by),
        local_time(lane.started_at)
    ));
    text.push_str(&format!("{indent}{}\n", readings(lane)));
    text
}

pub(crate) fn readings(lane: &GoalLane) -> String {
    let read = |reading: &Reading| format!("{} at {}", reading.value, local_time(reading.at));
    match (&lane.first_reading, &lane.latest_reading) {
        (Some(first), Some(latest)) if first == latest => format!("one reading: {}", read(first)),
        (Some(first), Some(latest)) => {
            format!("first reading {}, latest {}", read(first), read(latest))
        }
        _ => String::from("no reading of its goal yet"),
    }
}

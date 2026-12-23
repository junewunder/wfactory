use jiff::Timestamp;
use machines::unit::State;
use serde::Serialize;
use tracker::{Need, Needed, Standing, Unit, Waiting as UnitWait};

use super::units::labels_cell;
use crate::commands::{Call, table};
use crate::output::Render;

pub(super) fn list(state: Option<State>, labels: &[String], call: Call<'_>) -> anyhow::Result<()> {
    let now = call.now;
    let (units, needs, waits, left_running) = call.tracker(|tracker| {
        Ok((
            lane::in_lane_order(
                tracker.list_labelled(state, labels)?,
                call.factory.issue_kinds,
            ),
            tracker.all_needs(now)?,
            tracker.waits(now)?,
            tracker.left_running()?,
        ))
    })?;
    call.out.show(&UnitTable(
        units
            .into_iter()
            .map(|unit| Listed {
                waits_on: waits_on(&unit, &needs),
                waiting: waits
                    .iter()
                    .find(|waiting| waiting.unit == unit.id)
                    .map(ListedWait::of),
                left_running: left_running
                    .iter()
                    .find(|left| left.unit == unit.id)
                    .cloned(),
                unit,
            })
            .collect(),
    ))
}

fn waits_on(unit: &Unit, needs: &[Need]) -> Vec<Needed> {
    if unit.state != State::Queued {
        return Vec::new();
    }
    needs
        .iter()
        .filter(|need| need.unit == unit.id && !need.met)
        .map(|need| need.on.clone())
        .collect()
}

#[derive(Debug, Serialize)]
struct Listed {
    #[serde(flatten)]
    unit: Unit,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    waits_on: Vec<Needed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    waiting: Option<ListedWait>,
    #[serde(skip_serializing_if = "Option::is_none")]
    left_running: Option<tracker::LeftRunning>,
}

#[derive(Debug, Serialize)]
struct ListedWait {
    since: Timestamp,
    ready: bool,
    only_the_owner_moves: bool,
    left: Vec<Standing>,
}

impl ListedWait {
    fn of(waiting: &UnitWait) -> ListedWait {
        let owner = waiting.only_the_owner_moves();
        ListedWait {
            since: waiting.since,
            ready: waiting.over,
            only_the_owner_moves: owner.is_some(),
            left: waiting
                .things
                .iter()
                .filter(|thing| !thing.stands.ended())
                .cloned()
                .collect(),
        }
    }

    fn line(&self) -> String {
        let left =
            |say: fn(&Standing) -> String| self.left.iter().map(say).collect::<Vec<_>>().join("; ");
        if self.ready {
            String::from("    wait over: a lane resumes it next")
        } else if self.only_the_owner_moves {
            format!(
                "    only the owner can move it: {}",
                left(Standing::for_the_owner)
            )
        } else {
            let left = left(ToString::to_string);
            format!("    waits since {} on {left}", self.since)
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct UnitTable(Vec<Listed>);

impl Render for UnitTable {
    fn human(&self) -> String {
        let mut rows = vec![[
            String::from("ID"),
            String::from("STATE"),
            String::from("KIND"),
            String::from("PRIORITY"),
            String::from("LABELS"),
            String::from("ATTEMPT"),
            String::from("REFUSALS"),
            String::from("HOLDER"),
            String::from("CANDIDATE"),
            String::from("TITLE"),
        ]];
        for Listed { unit, .. } in &self.0 {
            rows.push([
                unit.id.to_string(),
                unit.state.to_string(),
                unit.kind.clone(),
                unit.priority.to_string(),
                labels_cell(unit),
                unit.attempt.to_string(),
                unit.refusals.to_string(),
                unit.holder.clone().unwrap_or_else(|| String::from("-")),
                unit.candidate
                    .map_or_else(|| String::from("-"), |candidate| candidate.to_string()),
                unit.title.clone(),
            ]);
        }
        let rendered = table(&rows);
        let mut lines = rendered.lines();
        let mut shown: Vec<String> = lines.next().map(String::from).into_iter().collect();
        for (listed, line) in self.0.iter().zip(lines) {
            shown.push(line.to_owned());
            shown.extend(
                listed
                    .waits_on
                    .iter()
                    .map(|needed| format!("    waits on {needed}")),
            );
            shown.extend(listed.waiting.as_ref().map(ListedWait::line));
            shown.extend(listed.left_running.as_ref().map(tracker::LeftRunning::line));
        }
        shown.join("\n")
    }
}

use std::path::Path;
use std::process::ExitCode;

use jiff::Timestamp;
use tracker::{Acting, NewGoal, NewGoalLane, Runs};

use super::Factory;
use crate::cli::GoalLaneCommand;
use crate::commands::open_store;
use crate::output::Output;

impl Factory {
    pub(super) fn goal_lane(
        &self,
        command: &GoalLaneCommand,
        acting: &Acting,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        if let GoalLaneCommand::Start { kind, .. } = command {
            self.kind_named(kind.as_deref())?;
        }
        let now = clock();
        let mut store = open_store(state_dir, now)?;
        let mut runs = Runs::new(&mut store).acting(acting);
        let lane = match command {
            GoalLaneCommand::Start {
                name,
                label,
                goal,
                kind,
                reading,
                ..
            } => runs.start_goal_lane(
                &NewGoalLane {
                    name,
                    label,
                    kind: kind.as_deref(),
                    goal,
                    reading: *reading,
                },
                now,
            )?,
            GoalLaneCommand::Goal {
                name,
                goal,
                same_number,
                reading,
                ..
            } => runs.set_lane_goal(
                name,
                &NewGoal {
                    text: goal,
                    same_number: *same_number,
                    reading: *reading,
                },
                now,
            )?,
            GoalLaneCommand::Reading { name, value, .. } => {
                runs.read_lane_goal(name, *value, now)?
            }
            GoalLaneCommand::End { name, .. } => runs.end_goal_lane(name, now)?,
        };
        out.show(&crate::up::GoalLaneChanged(lane))?;
        Ok(ExitCode::SUCCESS)
    }
}

use serde::Serialize;

use crate::arm::change::{self, Change, listed};
use crate::arm::{Arm, Input};
use crate::retired::RETIRED;

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Differences {
    pub changes: Vec<String>,
    pub no_change_names: Vec<String>,
}

impl Differences {
    pub fn between(from: &Arm, to: &Arm) -> Differences {
        let mut made = from.clone();
        let mut changes = change::between(from, to);
        changes.retain(|written| {
            Change::parse(written)
                .and_then(|change| change.apply(&mut made, RETIRED))
                .is_ok()
        });
        Differences {
            changes,
            no_change_names: left_over(&made, to),
        }
    }
}

fn left_over(made: &Arm, to: &Arm) -> Vec<String> {
    let Arm {
        name: _,
        worker,
        time_limit,
        rules,
        checks,
        jobs,
        proves,
        first_inputs,
        wording,
        guides,
        plan_first,
        three_plans,
        checked_by,
        names_its_checks: _,
        asks_once_for,
    } = to;
    let inputs = [
        ("work", &made.first_inputs.work, &first_inputs.work),
        ("fix", &made.first_inputs.fix, &first_inputs.fix),
    ]
    .into_iter()
    .filter(|(_, had, has)| had != has)
    .map(|(session, had, has)| {
        format!(
            "a {session} session's first inputs are {}, not {}",
            files(has),
            files(had)
        )
    });
    let others = [
        ("worker", *worker == made.worker),
        ("time limit", *time_limit == made.time_limit),
        ("rules", *rules == made.rules),
        ("checks", *checks == made.checks),
        ("jobs", *jobs == made.jobs),
        ("new tests' commands", *proves == made.proves),
        ("wording", *wording == made.wording),
        ("guides", *guides == made.guides),
        ("plan tool", *plan_first == made.plan_first),
        ("planners", *three_plans == made.three_plans),
        ("way it is checked", *checked_by == made.checked_by),
        (
            "tools asked for before done",
            *asks_once_for == made.asks_once_for,
        ),
    ]
    .into_iter()
    .filter(|(_, same)| !same)
    .map(|(what, _)| format!("{what}: not the same, and no change says how"));
    inputs.chain(others).collect()
}

fn files(inputs: &[Input]) -> String {
    listed(inputs.iter().map(|input| input.file_name()))
}

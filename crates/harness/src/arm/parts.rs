use wf::WorkerChoice;

use crate::arm::{
    Arm, FIX, FIX_WITHOUT_FIRST_INPUTS, PROMPT, PROMPT_WITHOUT_FIRST_INPUTS, Wording,
};
use crate::chosen_tests::CheckedBy;
use crate::plan_first;

const CHECKED_BY: &str = "checks it is handed over after";
const OTHER_GUIDES: &str = "guides of the checkout";

impl Arm {
    pub fn parts_that_differ(&self, other: &Arm) -> Vec<String> {
        if self.checked_by != other.checked_by {
            let both_choose = [self, other].map(|arm| arm.checked_by(CheckedBy::ChosenTests));
            return both_choose[0]
                .parts_that_differ(&both_choose[1])
                .into_iter()
                .chain([CHECKED_BY.to_owned()])
                .collect();
        }
        let Arm {
            name: _,
            worker: _,
            time_limit,
            rules,
            checks,
            jobs,
            proves,
            first_inputs,
            wording: _,
            guides,
            plan_first,
            three_plans,
            checked_by: _,
            names_its_checks: _,
            asks_once_for,
        } = self;
        let mut parts = each_that_differs(
            "job",
            jobs.iter().map(|job| (job.name.as_str(), job)),
            other.jobs.iter().map(|job| (job.name.as_str(), job)),
        );
        parts.extend(each_that_differs(
            "check",
            checks.iter().map(|check| (check.name.as_str(), check)),
            other.checks.iter().map(|it| (it.name.as_str(), it)),
        ));
        parts.extend(each_that_differs(
            "tool",
            proves.iter().map(|run| (lane::NEW_TESTS_TOOL, run)),
            other.proves.iter().map(|run| (lane::NEW_TESTS_TOOL, run)),
        ));
        parts.extend(each_that_differs(
            "guide",
            guides
                .given()
                .map(|placed| (placed.guide.name.as_str(), placed)),
            other.guides.given().map(|it| (it.guide.name.as_str(), it)),
        ));
        if guides.others() != other.guides.others() {
            parts.push(OTHER_GUIDES.to_owned());
        }
        parts.extend(each_that_differs(
            "tool",
            plan_first.iter().map(|plan| (plan_first::TOOL, plan)),
            other.plan_first.iter().map(|it| (plan_first::TOOL, it)),
        ));
        parts.extend(each_that_differs(
            "tool",
            self.hidden_tool().map(|tool| (tool, ())).into_iter(),
            other.hidden_tool().map(|tool| (tool, ())).into_iter(),
        ));
        parts.extend(each_that_differs(
            "ask before done for",
            asks_once_for.iter().map(|tool| (*tool, ())),
            other.asks_once_for.iter().map(|tool| (*tool, ())),
        ));
        parts.extend(
            [
                ("first inputs", *first_inputs != other.first_inputs),
                ("ground rules", rules.text() != other.rules.text()),
                (
                    "prompt",
                    self.wording_but_for_the_first_inputs()
                        != other.wording_but_for_the_first_inputs(),
                ),
                (
                    "worker",
                    self.worker_but_for_a_hidden_tool() != other.worker_but_for_a_hidden_tool(),
                ),
                ("planners", *three_plans != other.three_plans),
                ("time limit", *time_limit != other.time_limit),
            ]
            .into_iter()
            .filter(|(_, differs)| *differs)
            .map(|(part, _)| part.to_owned()),
        );
        parts
    }

    fn wording_but_for_the_first_inputs(&self) -> Wording {
        let mut wording = self.wording.clone();
        if self.first_inputs.are_none() {
            if wording.prompt == PROMPT_WITHOUT_FIRST_INPUTS {
                wording.prompt = PROMPT;
            }
            if wording.fix == FIX_WITHOUT_FIRST_INPUTS {
                wording.fix = FIX;
            }
        }
        wording
    }

    fn worker_but_for_a_hidden_tool(&self) -> WorkerChoice {
        let mut worker = self.worker.clone().unwrap_or_default();
        if self.hidden_tool().is_some() {
            worker.name = None;
        }
        worker
    }
}

fn each_that_differs<'a, T: PartialEq>(
    kind: &str,
    ones: impl Iterator<Item = (&'a str, T)>,
    others: impl Iterator<Item = (&'a str, T)>,
) -> Vec<String> {
    let (ones, others): (Vec<_>, Vec<_>) = (ones.collect(), others.collect());
    let only_here = ones.iter().filter(|one| !others.contains(one));
    let only_there = others.iter().filter(|other| !ones.contains(other));
    let mut parts: Vec<String> = Vec::new();
    for (name, _) in only_here.chain(only_there) {
        let part = format!("{kind} {name}");
        if !parts.contains(&part) {
            parts.push(part);
        }
    }
    parts
}

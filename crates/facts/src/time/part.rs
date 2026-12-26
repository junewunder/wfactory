use serde::Serialize;
use wf::report::BASH_TOOL;

const FOR_A_PERSON_TO_ANSWER: [&str; 2] = ["AskUserQuestion", "ExitPlanMode"];
pub(super) const WAITS_FOR_A_TASK: &str = "TaskOutput";
const CHECKS_AND_JOBS: [&str; 6] = [
    lane::RUN_CHECK_TOOL,
    lane::START_JOB_TOOL,
    lane::JOB_TOOL,
    lane::NEW_TESTS_TOOL,
    lane::FAILED_BEFORE_TOOL,
    lane::REVIEW_TOOL,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Part {
    Model,
    ChecksAndJobs,
    Commands,
    OtherTools,
    Person,
    ToBeWoken,
    Unaccounted,
}

impl Part {
    pub(crate) const ALL: [Part; 7] = [
        Part::Model,
        Part::ChecksAndJobs,
        Part::Commands,
        Part::OtherTools,
        Part::Person,
        Part::ToBeWoken,
        Part::Unaccounted,
    ];

    pub(crate) fn in_words(self) -> &'static str {
        match self {
            Part::Model => "the model",
            Part::ChecksAndJobs => "checks and jobs of the factory",
            Part::Commands => "commands",
            Part::OtherTools => "other tools",
            Part::Person => "waiting for a person",
            Part::ToBeWoken => "waiting to be woken",
            Part::Unaccounted => "not accounted for",
        }
    }

    pub(super) fn of_call(tool: &str, is_a_check: impl FnOnce() -> bool) -> Part {
        let is_served = |served: &str| tool == lane::served_name(served);
        if tool == BASH_TOOL {
            match is_a_check() {
                true => Part::ChecksAndJobs,
                false => Part::Commands,
            }
        } else if CHECKS_AND_JOBS.into_iter().any(is_served) {
            Part::ChecksAndJobs
        } else if FOR_A_PERSON_TO_ANSWER.contains(&tool) || is_served(lane::RUN_BY_PERSON_TOOL) {
            Part::Person
        } else if tool == WAITS_FOR_A_TASK {
            Part::ToBeWoken
        } else {
            Part::OtherTools
        }
    }
}

use std::path::{Path, PathBuf};

use serde::Deserialize;
use wf::{Cause, Cx, Factory, Gh, Outcome, RunCheck, Script, Stop, Unit};

use crate::arm;
use crate::intake::Assignment;
use crate::issue_work::Given;
use crate::issue_work::rounds::{Rounds, rounds};
use crate::red_base::RedBase;
use crate::rules;
use crate::{MAX_SESSIONS, check, github, offered_to_sessions, settings, worker};

pub const TRIAL: &str = "WFACTORY_TRIAL";
pub const TRIAL_WORKER: &str = "WFACTORY_TRIAL_WORKER";
pub const KIND: &str = "trial";

const ON: &str = "on";
const OFF: &str = "off";
const ISSUE: &str = "issue.json";
const REFUSES: &str = "false";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trial {
    worker: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frozen {
    assignment: PathBuf,
    arm: Option<String>,
    gate: Option<Vec<String>>,
}

impl Trial {
    pub fn from_env() -> Result<Option<Trial>, String> {
        Trial::read(|name| std::env::var_os(name).map(|value| value.to_string_lossy().into_owned()))
    }

    fn read(var: impl Fn(&str) -> Option<String>) -> Result<Option<Trial>, String> {
        match var(TRIAL).as_deref() {
            None | Some(OFF) => return Ok(None),
            Some(ON) => {}
            Some(other) => {
                return Err(format!(
                    "{TRIAL} is {other:?}: set it to {ON} for a factory that works frozen assignments and never reaches GitHub, or {OFF} for the usual one"
                ));
            }
        }
        let worker = var(TRIAL_WORKER);
        if worker.as_ref().is_some_and(|it| it.trim().is_empty()) {
            return Err(format!(
                "{TRIAL_WORKER} is empty: set it to the program that stands in for Claude, or unset it to use Claude"
            ));
        }
        Ok(Some(Trial { worker }))
    }

    pub fn factory(self) -> Factory {
        let factory = Factory::new("wfactory-trial")
            .env(TRIAL, ON)
            .gh(refusing())
            .max_sessions(MAX_SESSIONS)
            .ground_rules(rules::text())
            .owner_check(check())
            .program(KIND, work);
        offered_to_sessions(match self.worker {
            Some(program) => factory.env(TRIAL_WORKER, &program).worker(Script {
                command: vec![program],
            }),
            None => factory.requires("claude").worker(worker::claude()),
        })
    }
}

fn refusing() -> Gh {
    Gh {
        program: REFUSES.into(),
        ..github()
    }
}

fn frozen(path: &Path, red_base: &RedBase) -> Result<String, String> {
    if !path.is_absolute() {
        return Err(format!(
            "the payload names {}: give the assignment's absolute path, since the lane may run in any directory",
            path.display()
        ));
    }
    let assignment = Assignment {
        red_base: red_base.clone(),
        ..Assignment::read(path)?
    };
    assignment.issue_ref()?;
    assignment.to_json()
}

fn case_gate(command: Vec<String>) -> RunCheck {
    RunCheck { command, ..check() }
}

fn work(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let (share, red_base) = match settings() {
        Ok(settings) => settings,
        Err(why) => return Ok(Outcome::HandedBack { why }),
    };
    let Frozen {
        assignment,
        arm,
        gate,
    } = unit.payload()?;
    let arm = match arm::named(arm) {
        Ok(arm) => arm,
        Err(unknown) => {
            return Ok(Outcome::Cant {
                why: unknown.in_a_payload(),
            });
        }
    };
    let workspace = cx.workspace()?;
    let issue = cx.gather(&workspace, ISSUE, |_| frozen(&assignment, &red_base))?;
    let at = Assignment::read(&workspace.path.join(issue.relative_path()))
        .and_then(|gathered| gathered.issue_ref())
        .map_err(|why| Stop::GatherFailed {
            name: ISSUE.into(),
            why,
            cause: Cause::Unclassified,
        })?;
    let given = Given {
        issue,
        corrections: None,
        case_gate: gate.map(case_gate),
        files_pieces_with: None,
    };
    Ok(
        match rounds(
            cx,
            &arm,
            &workspace,
            &at,
            &given,
            share.as_ref(),
            move |_| Assignment::read(&assignment),
        )? {
            Rounds::Passed(passed) => Outcome::Finished {
                note: format!("handed in {}", passed.candidate().commit()),
            },
            Rounds::Ended(outcome) => outcome,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(trial: Option<&str>, worker: Option<&str>) -> Result<Option<Trial>, String> {
        Trial::read(|name| {
            match name {
                TRIAL => trial,
                TRIAL_WORKER => worker,
                _ => None,
            }
            .map(String::from)
        })
    }

    #[test]
    fn friction_knows_every_file_name_an_assignment_is_gathered_under() {
        for name in [crate::ASSIGNMENT, ISSUE] {
            assert!(
                mining::ASSIGNMENT_FILES.contains(&name),
                "Add {name} to mining::ASSIGNMENT_FILES, or a session that rereads it is counted as clean"
            );
        }
    }

    #[test]
    fn the_worker_is_read_only_when_a_trial_is_asked_for() {
        for usual in [None, Some(OFF)] {
            assert_eq!(read(usual, Some("./worker")), Ok(None));
            assert_eq!(read(usual, Some("")), Ok(None));
        }
        assert_eq!(read(Some(ON), None), Ok(Some(Trial { worker: None })));
        assert_eq!(
            read(Some(ON), Some("./worker")),
            Ok(Some(Trial {
                worker: Some("./worker".into())
            }))
        );
    }

    #[test]
    fn a_setting_that_means_nothing_is_refused() {
        assert!(read(Some("yes"), None).is_err_and(|why| why.contains("set it to on")));
        assert!(read(Some(ON), Some(" ")).is_err_and(|why| why.contains(TRIAL_WORKER)));
    }

    #[test]
    fn a_frozen_assignment_is_named_by_an_absolute_path_and_an_issue_url() {
        let relative = frozen(Path::new("issue.json"), &RedBase::Strict);
        assert!(relative.is_err_and(|why| why.contains("absolute path")));
        let mut answer = crate::intake::tests::raw_answer(&[]);
        answer["labels"] = wf::json!([]);
        answer["comments"] = wf::json!([]);
        let mut assignment: Assignment =
            serde_json::from_value(answer).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(
            assignment.issue_ref().map(|at| at.key()),
            Ok(String::from("github:o/r#42"))
        );
        for url in [
            "https://github.test/o/r/issues/7",
            "https://github.test/o/issues/42",
            "https://github.test/o/r/more/issues/42",
            "o/r/issues/42",
        ] {
            assignment.url = url.into();
            assert!(assignment.issue_ref().is_err(), "{url}");
        }
    }
}

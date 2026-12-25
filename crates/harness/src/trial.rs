mod edit_guides;
mod older_base;

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use cases::TRIAL_ARM;
use serde::{Deserialize, Serialize};
use wf::{Cause, Cx, Factory, Gh, Outcome, RunCheck, Stop, Unit};

use crate::arm::{self, Arm, UnknownArm};
use crate::chosen_tests::{self, CheckedBy, ChosenTests, RunAs, but_tests};
use crate::intake::Assignment;
use crate::issue_work::rounds::{Rounds, rounds};
use crate::issue_work::{Given, gathered_in};
use crate::plan_first;
use crate::red_base::RedBase;
use crate::rules;
use crate::{MAX_SESSIONS, cargo_jobs, check, github, offered_to_sessions, settings, worker};

pub const TRIAL: &str = "WFACTORY_TRIAL";
pub const TRIAL_WORKER: &str = "WFACTORY_TRIAL_WORKER";
pub const KIND: &str = "trial";

const ON: &str = "on";
const OFF: &str = "off";
pub const ISSUE: &str = "issue.json";

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Trial {
    worker: Option<String>,
    arm: Option<String>,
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
        if std::env::var_os(TRIAL).is_none()
            && let Some(state_dir) = std::env::var_os(lane::WF_STATE_DIR)
            && let Ok(unit) = std::env::var(lane::WF_UNIT)
        {
            return Trial::noted_at(&note_of(Path::new(&state_dir), &unit));
        }
        Trial::read(|name| std::env::var_os(name).map(|value| value.to_string_lossy().into_owned()))
    }

    fn noted_at(path: &Path) -> Result<Option<Trial>, String> {
        let text = match std::fs::read(path) {
            Ok(text) => text,
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
        };
        serde_json::from_slice(&text).map(Some).map_err(|error| {
            format!(
                "{} does not say which trial its unit is: {error}",
                path.display()
            )
        })
    }

    fn note_for_its_sessions(&self, path: &Path) -> Result<(), String> {
        let unfinished = path.with_extension("new");
        serde_json::to_vec(self)
            .map_err(std::io::Error::other)
            .and_then(|text| std::fs::write(&unfinished, text))
            .and_then(|()| std::fs::rename(&unfinished, path))
            .map_err(|error| format!("cannot write {}: {error}", path.display()))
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
        let arm = var(TRIAL_ARM);
        if arm.as_ref().is_some_and(|it| it.trim().is_empty()) {
            return Err(format!(
                "{TRIAL_ARM} is empty: set it to the one arm this factory's units name, or unset it for the arms that need no tool of their own"
            ));
        }
        Ok(Some(Trial { worker, arm }))
    }

    fn works(&self, named: Option<String>) -> Result<Arm, String> {
        let arm = arm::named(named).map_err(|unknown| unknown.in_a_payload())?;
        match &self.arm {
            Some(own) if *own != arm.name => Err(format!(
                "the unit's arm is {}, and {TRIAL_ARM} gives this factory the tools of {own}: set it to {}, or add the unit with the arm {own}",
                arm.name, arm.name
            )),
            None if arm.plan_first.is_some() => Err(format!(
                "this factory offers no {} tool, so no session could do what the arm {} asks: set {TRIAL_ARM} to {}",
                plan_first::TOOL,
                arm.name,
                arm.name
            )),
            _ => Ok(arm),
        }
    }

    fn with_its_arms_tools(&self, factory: Factory) -> Factory {
        let Some(name) = &self.arm else {
            return factory;
        };
        match arm::named(Some(name.clone())) {
            Ok(Arm {
                plan_first: Some(plan_first),
                ..
            }) => factory.tool(plan_first.tool()),
            Ok(_) | Err(_) => factory,
        }
    }

    pub fn factory(self) -> Factory {
        let factory = Factory::new("wfactory-trial")
            .gh(refusing())
            .max_sessions(MAX_SESSIONS)
            .ground_rules(rules::text())
            .owner_check(check())
            .program(KIND, work);
        let factory = self.with_its_arms_tools(factory);
        offered_to_sessions(
            match self.worker {
                Some(program) => worker::register_stand_in(factory, program),
                None => worker::register(factory.requires("claude")),
            },
            cargo_jobs(),
        )
    }
}

pub fn only_a_trial_takes_a_plan(arm: &Arm) -> String {
    format!(
        "the arm {} takes a plan first, and only a trial's factory offers the tool for it: run it with trial run",
        arm.name
    )
}

fn refusing() -> Gh {
    Gh {
        program: lane::RUNS_FOR_GH_IN_A_TRIAL.into(),
        ..github()
    }
}

fn note_of(state_dir: &Path, unit: &str) -> PathBuf {
    state_dir.join(format!("trial-of-unit-{unit}.json"))
}

fn frozen(path: &Path, red_base: &RedBase, checked_by: CheckedBy) -> Result<String, String> {
    if !path.is_absolute() {
        return Err(format!(
            "the payload names {}: give the assignment's absolute path, since the lane may run in any directory",
            path.display()
        ));
    }
    let assignment = Assignment {
        red_base: red_base.clone(),
        checked_by,
        ..Assignment::read(path)?
    };
    assignment.issue_ref()?;
    assignment.to_json()
}

pub fn arm_as_set(name: Option<String>, setting: ChosenTests) -> Result<Arm, UnknownArm> {
    Ok(arm::named(name)?.or_checked_by(setting.of_a_unit_of_no_half()))
}

pub fn case_gate(command: Vec<String>) -> RunCheck {
    RunCheck {
        command,
        slots: Vec::new(),
        ..check()
    }
}

fn work(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let ((share, red_base), chosen_tests) =
        match settings().and_then(|settings| Ok((settings, ChosenTests::from_env()?))) {
            Ok(settings) => settings,
            Err(why) => return Ok(Outcome::HandedBack { why }),
        };
    let Frozen {
        assignment,
        arm,
        gate,
    } = unit.payload()?;
    let trial = match Trial::from_env() {
        Ok(trial) => trial.unwrap_or_default(),
        Err(why) => return Ok(Outcome::HandedBack { why }),
    };
    let arm = match trial.works(arm) {
        Ok(arm) => arm,
        Err(why) => return Ok(Outcome::Cant { why }),
    };
    if let Err(why) = trial.note_for_its_sessions(&note_of(cx.state_dir(), &unit.id.to_string())) {
        return Ok(Outcome::HandedBack { why });
    }
    let workspace = cx.workspace()?;
    if edit_guides::are_placed_by(&arm)
        && let Some(why) = cx.observe(&workspace, edit_guides::OBSERVED, |tree| {
            edit_guides::why_not_given(&arm, &tree.path, &tree.base)
        })?
    {
        return Ok(Outcome::Cant { why });
    }
    let by = arm
        .or_checked_by(chosen_tests.of_a_unit_of_no_half())
        .checked_by;
    let issue = cx.gather(&workspace, ISSUE, |_| frozen(&assignment, &red_base, by))?;
    let read = gathered_in(&workspace, &issue)?;
    let arm = arm.checked_by(read.checked_by);
    chosen_tests::log_way(cx.unit(), cx.attempt(), read.checked_by);
    let chosen_run_as = match &gate {
        Some(command) => RunAs {
            but_tests: RunCheck {
                command: command.clone(),
                ..but_tests()
            },
            ..RunAs::default()
        },
        None if read.checked_by.is_whole()
            || cx.observe(&workspace, older_base::OBSERVED, |tree| {
                older_base::runs_chosen_tests(&tree.path, &tree.base)
            })? =>
        {
            RunAs::default()
        }
        None => older_base::run_as(),
    };
    let at = read.issue_ref().map_err(|why| Stop::GatherFailed {
        name: ISSUE.into(),
        why,
        cause: Cause::Unclassified,
    })?;
    let given = Given {
        issue,
        pictures: Vec::new(),
        corrections: None,
        case_gate: gate.map(case_gate),
        chosen_run_as,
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

    fn trial_for(arm: Option<&str>) -> Trial {
        Trial {
            arm: arm.map(String::from),
            ..Trial::default()
        }
    }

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
        assert_eq!(read(Some(ON), None), Ok(Some(Trial::default())));
        assert_eq!(
            read(Some(ON), Some("./worker")),
            Ok(Some(Trial {
                worker: Some("./worker".into()),
                ..Trial::default()
            }))
        );
    }

    #[test]
    fn a_unit_is_worked_only_where_its_arms_tools_are_offered() {
        const PLANNED: &str = "current+plan-first";
        for (factory, unit, works) in [
            (None, None, true),
            (None, Some(arm::MINIMAL), true),
            (None, Some(PLANNED), false),
            (Some(PLANNED), Some(PLANNED), true),
            (Some(PLANNED), Some(arm::CURRENT), false),
            (Some(PLANNED), None, false),
            (Some(arm::CURRENT), None, true),
            (Some(arm::CURRENT), Some(PLANNED), false),
        ] {
            let worked = trial_for(factory).works(unit.map(String::from));
            assert_eq!(worked.is_ok(), works, "{factory:?} {unit:?}: {worked:?}");
            if let Err(why) = worked {
                assert!(why.contains(TRIAL_ARM), "{why}");
            }
        }
    }

    #[test]
    fn an_empty_arm_is_refused() {
        let blank = Trial::read(|name| match name {
            TRIAL => Some(ON.into()),
            TRIAL_ARM => Some(" ".into()),
            _ => None,
        });
        assert!(blank.is_err_and(|why| why.contains(TRIAL_ARM)));
    }

    #[test]
    fn a_setting_that_means_nothing_is_refused() {
        assert!(read(Some("yes"), None).is_err_and(|why| why.contains("set it to on")));
        assert!(read(Some(ON), Some(" ")).is_err_and(|why| why.contains(TRIAL_WORKER)));
    }

    #[test]
    fn a_frozen_assignment_is_named_by_an_absolute_path_and_an_issue_url() {
        let relative = frozen(
            Path::new("issue.json"),
            &RedBase::Strict,
            CheckedBy::WholeCheck,
        );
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

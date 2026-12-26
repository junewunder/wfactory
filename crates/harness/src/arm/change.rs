use crate::arm::{Arm, FIX_WITHOUT_FIRST_INPUTS, FirstInputs, PROMPT_WITHOUT_FIRST_INPUTS};
use crate::chosen_tests::CheckedBy;
use crate::guide::Moment;
use crate::plan_first::PlanFirst;
use crate::retired::{Kind, Retired, refuse};
use crate::three_plans::ThreePlans;
use crate::{CLAUDE_MODEL, worker};

const NO_RULE: &str = "no-rule-";
const NO_RULES: &str = "no-rules";
const NO_JOB: &str = "no-job-";
const NO_TOOL: &str = "no-tool-";
const NO_FIRST_INPUTS: &str = "no-first-inputs";
const UP_FRONT: &str = "up-front-";
const CUE: &str = "cue-";
const EDIT: &str = "edit-";
const MODEL: &str = "model-";
const PLAN_FIRST: &str = "plan-first";
const THREE_PLANS: &str = "three-plans";
const CHOSEN_TESTS: &str = "chosen-tests";
const WHOLE_CHECK: &str = "whole-check";
const NO_ASK_BEFORE_DONE: &str = "no-ask-before-done";

const GUIDE_FORMS: [(&str, Moment); 3] = [
    (UP_FRONT, Moment::UpFront),
    (CUE, Moment::Cue),
    (EDIT, Moment::Edit),
];

pub const FORMS: &str = "no-rule-RULE, no-rules, no-job-JOB, no-tool-TOOL, no-first-inputs, up-front-GUIDE, cue-GUIDE, edit-GUIDE, model-MODEL, plan-first, three-plans, chosen-tests, whole-check, no-ask-before-done";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change<'a> {
    WithoutRule(&'a str),
    WithoutRules,
    WithoutJob(&'a str),
    WithoutTool(&'a str),
    WithoutFirstInputs,
    Guide { name: &'a str, moment: Moment },
    Model(&'a str),
    PlanFirst,
    ThreePlans,
    CheckedBy(CheckedBy),
    WithoutAskBeforeDone,
}

impl<'a> Change<'a> {
    pub fn parse(written: &'a str) -> Result<Change<'a>, String> {
        if written == NO_FIRST_INPUTS {
            return Ok(Change::WithoutFirstInputs);
        }
        if written == NO_RULES {
            return Ok(Change::WithoutRules);
        }
        if written == PLAN_FIRST {
            return Ok(Change::PlanFirst);
        }
        if written == THREE_PLANS {
            return Ok(Change::ThreePlans);
        }
        if written == CHOSEN_TESTS {
            return Ok(Change::CheckedBy(CheckedBy::ChosenTests));
        }
        if written == WHOLE_CHECK {
            return Ok(Change::CheckedBy(CheckedBy::WholeCheck));
        }
        if written == NO_ASK_BEFORE_DONE {
            return Ok(Change::WithoutAskBeforeDone);
        }
        let after = |form: &str| written.strip_prefix(form);
        after(NO_RULE)
            .map(Change::WithoutRule)
            .or_else(|| after(NO_JOB).map(Change::WithoutJob))
            .or_else(|| after(NO_TOOL).map(Change::WithoutTool))
            .or_else(|| {
                GUIDE_FORMS.into_iter().find_map(|(form, moment)| {
                    after(form).map(|name| Change::Guide { name, moment })
                })
            })
            .or_else(|| after(MODEL).map(Change::Model))
            .ok_or_else(|| format!("{written:?} is no change an arm can take"))
    }

    pub fn apply(self, arm: &mut Arm, retired: &[Retired]) -> Result<(), String> {
        match self {
            Change::WithoutRule(id) => {
                refuse(retired, Kind::Rule, id)?;
                if !arm.rules.take_away(id) {
                    let has = listed(arm.rules.iter().map(|rule| rule.id));
                    return Err(format!("it has no rule {id:?}; its rules: {has}"));
                }
            }
            Change::WithoutRules => {
                if arm.rules.are_none() {
                    return Err("it has no ground rules left to take away".to_owned());
                }
                arm.rules.take_all_away();
            }
            Change::WithoutJob(name) => {
                refuse(retired, Kind::Job, name)?;
                let Some(at) = arm.jobs.iter().position(|job| job.name == name) else {
                    let has = listed(arm.jobs.iter().map(|job| job.name.as_str()));
                    return Err(format!("it has no job {name:?}; its jobs: {has}"));
                };
                arm.jobs.remove(at);
            }
            Change::WithoutTool(name) => {
                let Some(tool) = worker::hideable_tools().find(|tool| *tool == name) else {
                    let may_hide = listed(worker::hideable_tools());
                    return Err(format!(
                        "{name:?} is no tool an arm may hide; the tools it may hide: {may_hide}"
                    ));
                };
                if let Some(hidden) = arm.hidden_tool() {
                    return Err(format!("it already hides {hidden}: hide one tool"));
                }
                let missing = match tool {
                    lane::READ_INPUTS_TOOL if arm.first_inputs.are_none() => Some("first inputs"),
                    lane::START_JOB_TOOL if arm.jobs.is_empty() => Some("jobs"),
                    lane::JOB_TOOL if arm.jobs.is_empty() && arm.checks.is_empty() => {
                        Some("jobs and no checks")
                    }
                    lane::NEW_TESTS_TOOL if arm.proves.is_empty() => {
                        Some("command that runs new tests")
                    }
                    _ => None,
                };
                if let Some(missing) = missing {
                    return Err(format!(
                        "it has no {missing}, so its sessions are not offered {tool}"
                    ));
                }
                arm.worker.get_or_insert_default().name = Some(worker::name_without(tool));
            }
            Change::WithoutFirstInputs => {
                if arm.first_inputs.are_none() {
                    return Err("it has no first inputs left to take away".to_owned());
                }
                let FirstInputs { work, fix } = &mut arm.first_inputs;
                work.clear();
                fix.clear();
                arm.wording.prompt = PROMPT_WITHOUT_FIRST_INPUTS;
                arm.wording.fix = FIX_WITHOUT_FIRST_INPUTS;
            }
            Change::Guide { name, moment } => {
                refuse(retired, Kind::Guide, name)?;
                arm.guides.place(name, moment)?;
            }
            Change::Model(model) => {
                if !names_one_model(model) {
                    return Err(format!(
                        "{model:?} may name another model tomorrow: write a full model id, such as {CLAUDE_MODEL}"
                    ));
                }
                if arm.worker.as_ref().is_some_and(|it| it.model.is_some()) {
                    return Err("it already runs another model: name one".to_owned());
                }
                if model == CLAUDE_MODEL {
                    return Err(format!(
                        "it already runs {CLAUDE_MODEL}: name another model"
                    ));
                }
                arm.worker.get_or_insert_default().model = Some(model.to_owned());
            }
            Change::PlanFirst => {
                if arm.plan_first.is_some() {
                    return Err("it already takes a plan first".to_owned());
                }
                arm.plan_first = Some(PlanFirst::offered());
            }
            Change::ThreePlans => {
                if arm.three_plans.is_some() {
                    return Err("it already has three agents plan".to_owned());
                }
                arm.three_plans = Some(ThreePlans::offered());
            }
            Change::CheckedBy(by) => {
                if arm.names_its_checks.is_some() {
                    return Err(format!(
                        "it already says what its work is checked with: name one of {CHOSEN_TESTS} and {WHOLE_CHECK}"
                    ));
                }
                *arm = arm.checked_by(by);
                arm.names_its_checks = Some(by);
            }
            Change::WithoutAskBeforeDone => {
                if arm.asks_once_for.is_empty() {
                    return Err("it asks for no tool before done".to_owned());
                }
                arm.asks_once_for.clear();
            }
        }
        Ok(())
    }
}

pub fn all_but_models(arm: &Arm) -> Vec<String> {
    let rules = arm.rules.iter().map(|rule| format!("{NO_RULE}{}", rule.id));
    let jobs = arm.jobs.iter().map(|job| format!("{NO_JOB}{}", job.name));
    let tools = worker::hideable_tools().map(|tool| format!("{NO_TOOL}{tool}"));
    let guides = arm
        .guides
        .iter()
        .flat_map(|placed| GUIDE_FORMS.map(|(form, _)| format!("{form}{}", placed.guide.name)));
    rules
        .chain(jobs)
        .chain(tools)
        .chain(guides)
        .chain(
            [
                NO_RULES,
                NO_FIRST_INPUTS,
                PLAN_FIRST,
                THREE_PLANS,
                CHOSEN_TESTS,
                NO_ASK_BEFORE_DONE,
            ]
            .map(String::from),
        )
        .collect()
}

pub fn between(from: &Arm, to: &Arm) -> Vec<String> {
    let chooses_its_tests = from.checked_by.is_whole() && to.checked_by == CheckedBy::ChosenTests;
    let from = &if chooses_its_tests {
        from.checked_by(CheckedBy::ChosenTests)
    } else {
        from.clone()
    };
    let takes_all_rules = to.rules.are_none() && !from.rules.are_none();
    let rules = from
        .rules
        .iter()
        .filter(|rule| !takes_all_rules && to.rules.iter().all(|kept| kept.id != rule.id))
        .map(|rule| format!("{NO_RULE}{}", rule.id))
        .chain(takes_all_rules.then(|| NO_RULES.to_owned()));
    let jobs = from
        .jobs
        .iter()
        .filter(|job| to.jobs.iter().all(|kept| kept.name != job.name))
        .map(|job| format!("{NO_JOB}{}", job.name));
    let tool = to
        .hidden_tool()
        .filter(|tool| from.hidden_tool() != Some(*tool))
        .map(|tool| format!("{NO_TOOL}{tool}"));
    let guides = GUIDE_FORMS.into_iter().flat_map(|(form, moment)| {
        to.guides
            .at(moment)
            .filter(move |guide| from.guides.at(moment).all(|had| had != *guide))
            .map(move |guide| format!("{form}{}", guide.name))
    });
    let model_of = |arm: &Arm| arm.worker.as_ref().and_then(|worker| worker.model.clone());
    let model = model_of(to)
        .filter(|model| model_of(from).as_ref() != Some(model))
        .map(|model| format!("{MODEL}{model}"));
    let inputs = (to.first_inputs.are_none() && !from.first_inputs.are_none())
        .then(|| NO_FIRST_INPUTS.to_owned());
    let plan =
        (to.plan_first.is_some() && from.plan_first.is_none()).then(|| PLAN_FIRST.to_owned());
    let three_plans =
        (to.three_plans.is_some() && from.three_plans.is_none()).then(|| THREE_PLANS.to_owned());
    let no_ask = (to.asks_once_for.is_empty() && !from.asks_once_for.is_empty())
        .then(|| NO_ASK_BEFORE_DONE.to_owned());
    let mut written: Vec<String> = rules
        .chain(jobs)
        .chain(tool)
        .chain(guides)
        .chain(model)
        .chain(inputs)
        .chain(plan)
        .chain(three_plans)
        .chain(no_ask)
        .chain(chooses_its_tests.then(|| CHOSEN_TESTS.to_owned()))
        .collect();
    written.sort_unstable();
    written
}

pub fn listed<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let names: Vec<&str> = names.collect();
    match names[..] {
        [] => "none".to_owned(),
        _ => names.join(", "),
    }
}

pub fn names_one_model(id: &str) -> bool {
    let parts: Vec<&str> = id.split('-').collect();
    let plain = |part: &&str| {
        !part.is_empty()
            && part
                .chars()
                .all(|it| it.is_ascii_lowercase() || it.is_ascii_digit())
    };
    parts.iter().all(plain)
        && matches!(parts[..], ["claude", family, .., version]
            if family.starts_with(|first: char| first.is_ascii_lowercase())
                && version.chars().all(|digit| digit.is_ascii_digit()))
}

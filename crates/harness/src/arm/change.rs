use crate::arm::{Arm, FirstInputs};
use crate::guide::Moment;
use crate::plan_first::PlanFirst;
use crate::retired::{Kind, Retired, refuse};
use crate::{CLAUDE_MODEL, worker};

const NO_RULE: &str = "no-rule-";
const NO_JOB: &str = "no-job-";
const NO_TOOL: &str = "no-tool-";
const NO_FIRST_INPUTS: &str = "no-first-inputs";
const UP_FRONT: &str = "up-front-";
const CUE: &str = "cue-";
const EDIT: &str = "edit-";
const MODEL: &str = "model-";
const PLAN_FIRST: &str = "plan-first";

pub const FORMS: &str = "no-rule-RULE, no-job-JOB, no-tool-TOOL, no-first-inputs, up-front-GUIDE, cue-GUIDE, edit-GUIDE, model-MODEL, plan-first";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change<'a> {
    WithoutRule(&'a str),
    WithoutJob(&'a str),
    WithoutTool(&'a str),
    WithoutFirstInputs,
    Guide { name: &'a str, moment: Moment },
    Model(&'a str),
    PlanFirst,
}

impl<'a> Change<'a> {
    pub fn parse(written: &'a str) -> Result<Change<'a>, String> {
        if written == NO_FIRST_INPUTS {
            return Ok(Change::WithoutFirstInputs);
        }
        if written == PLAN_FIRST {
            return Ok(Change::PlanFirst);
        }
        let after = |form: &str| written.strip_prefix(form);
        let guide = |moment| move |name| Change::Guide { name, moment };
        after(NO_RULE)
            .map(Change::WithoutRule)
            .or_else(|| after(NO_JOB).map(Change::WithoutJob))
            .or_else(|| after(NO_TOOL).map(Change::WithoutTool))
            .or_else(|| after(UP_FRONT).map(guide(Moment::UpFront)))
            .or_else(|| after(CUE).map(guide(Moment::Cue)))
            .or_else(|| after(EDIT).map(guide(Moment::Edit)))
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
                    lane::START_JOB_TOOL | lane::JOB_TOOL if arm.jobs.is_empty() => Some("jobs"),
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
        }
        Ok(())
    }
}

fn listed<'a>(names: impl Iterator<Item = &'a str>) -> String {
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

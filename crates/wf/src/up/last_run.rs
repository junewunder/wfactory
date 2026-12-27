use std::collections::BTreeMap;

use jiff::Timestamp;
use secrets::Secrets;
use serde::Serialize;
use tracker::{ClaimHours, LastRun, NewQueueCap, Only, PassedVariables, RunId, StopTime, Up};

use super::session_settings::{SettingShown, for_worker};
use super::settings::{BESIDE_SETTINGS, SettingChange, is_setting, lines_beside, naming};
use super::sign_ins::local_time;
use crate::describe::names_a_secret;
use crate::output::Render;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Taken {
    pub what: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TakenOver {
    pub run: RunId,
    pub ended_at: Option<Timestamp>,
    pub taken: Vec<Taken>,
    pub not_taken: Vec<String>,
}

pub fn variables_to_keep(env: &BTreeMap<String, String>) -> PassedVariables {
    let secrets = Secrets::default();
    let mut variables = PassedVariables::default();
    for (name, value) in env.iter().filter(|(name, _)| is_setting(name)) {
        if names_a_secret(name) || secrets.hide(value) != *value {
            variables.only_named.push(name.clone());
        } else {
            variables.kept.insert(name.clone(), value.clone());
        }
    }
    variables
}

pub fn values_asked_for(run: RunId, missing: &[&str]) -> String {
    let leave_out: Vec<String> = missing
        .iter()
        .flat_map(|name| [String::from("--change-setting"), (*name).to_owned()])
        .collect();
    format!(
        "up started nothing: run {run} passed on variables that may hold a secret, so their values were not kept, and this up does not pass them: {}. Set them in this shell and run up again, or start without them by adding: {}",
        missing.join(", "),
        lane::shell_join(&leave_out)
    )
}

pub fn passed_on_otherwise(run: RunId, changes: &[SettingChange]) -> String {
    format!(
        "up started nothing: the factory's own code sets these variables otherwise than run {run} had them:{}\nTo take what the code sets, add: {}",
        lines_beside(changes, "with this up"),
        naming(changes)
    )
}

impl TakenOver {
    pub fn of(
        last: &LastRun,
        beside: &Up,
        named: &[String],
        settings: &[SettingShown],
    ) -> TakenOver {
        let run = &last.starts_from;
        let mut taken = Vec::new();
        let mut take = |what: &str, value: String| {
            taken.push(Taken {
                what: what.to_owned(),
                value,
            });
        };
        if beside.lanes.is_none() {
            take("lanes", run.lanes.to_string());
        }
        if beside.kinds.is_none() && !run.kinds.is_empty() {
            take("kinds", run.kinds.join(", "));
        }
        if beside.only == Only::Keep && !run.only.is_empty() {
            take("only labels", run.only.join(", "));
        }
        if beside.mine.is_none() && run.mine {
            take("issues", super::answers::MINE.to_owned());
        }
        if beside.until_empty.is_none() && run.until_empty {
            take("until empty", String::from("ends once out of work"));
        }
        if let (ClaimHours::Keep, Some(hours)) = (beside.hours, run.hours) {
            take("hours", hours.to_string());
        }
        if let (NewQueueCap::Keep, Some(cap)) = (beside.queue_cap, run.queue_cap) {
            take("queue cap", cap.to_string());
        }
        if beside.grace.is_none() {
            take("grace", format!("{:#}", run.grace));
        }
        if beside.stack_lander.is_none() && run.stack_lander {
            take("stack lander", String::from("kept by this run"));
        }
        for SettingShown {
            setting,
            no_longer_applies,
        } in settings
        {
            let of = match setting.value.provider() {
                Some(provider) => format!(" of {provider}"),
                None if setting.value.is_for_a_session() => {
                    format!(" for {}", for_worker(setting.worker.as_deref()))
                }
                None => String::new(),
            };
            let fault = no_longer_applies
                .as_ref()
                .map(|why| format!(", which no longer applies: {why}"))
                .unwrap_or_default();
            take(
                &format!("{}{of}", setting.value.name()),
                format!("{}{fault}", setting.value.shown()),
            );
        }
        let variables = last.variables.iter().flat_map(|variables| &variables.kept);
        for (name, value) in variables.filter(|(name, _)| !named.contains(name)) {
            take(name, format!("{value:?}"));
        }
        TakenOver {
            run: run.id,
            ended_at: last.ended_at,
            taken,
            not_taken: left_out(last, beside, named),
        }
    }
}

fn left_out(last: &LastRun, beside: &Up, named: &[String]) -> Vec<String> {
    let mut left = Vec::new();
    if beside.until == StopTime::Keep {
        left.push(String::from(
            "its stop time: this run has none, as --until gives none",
        ));
    }
    if beside.stack_lander.is_none() && last.leaves_a_stack_lander {
        left.push(String::from(
            "its stack lander: this state was restored from a backup since, so another machine may keep that one. Add --stack-lander if this machine is to keep it",
        ));
    }
    match &last.variables {
        None => left.push(String::from(
            "its variables: the wf build it ran on kept none, so this run passes on those of this shell",
        )),
        Some(variables) => {
            left.push(format!(
                "its {}: this run passes on those of this shell, as after every up",
                BESIDE_SETTINGS.join(" and ")
            ));
            let from_this_shell: Vec<&str> = variables
                .only_named
                .iter()
                .filter(|name| !named.contains(name))
                .map(String::as_str)
                .collect();
            if !from_this_shell.is_empty() {
                left.push(format!(
                    "the values of {}, which may be secret and were not kept: this shell gives them",
                    from_this_shell.join(", ")
                ));
            }
        }
    }
    left
}

impl Render for TakenOver {
    fn human(&self) -> String {
        let ended = self
            .ended_at
            .map(|at| format!(", which ended at {}", local_time(at)))
            .unwrap_or_default();
        let mut text = format!("taken over from run {}{ended}:", self.run);
        for Taken { what, value } in &self.taken {
            text.push_str(&format!("\n  {what}: {value}"));
        }
        if !self.not_taken.is_empty() {
            text.push_str("\nnot taken over:");
        }
        for left in &self.not_taken {
            text.push_str(&format!("\n  {left}"));
        }
        text
    }
}

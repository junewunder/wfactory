use serde::{Deserialize, Serialize};

use crate::cues::{commands, paths};

pub const FOLLOWED: &str = "followed";
pub const AVOIDED: &str = "avoided";
const FOLLOWED_FORM: &str = "followed = { command = \"cargo xtask machines\" }, followed = { path = \"machines/**\" } or followed = { check = \"tests\" }";
const AVOIDED_FORM: &str = "avoided = { command = \"git stash\" }";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Asked {
    Followed(Sign),
    Avoided(Avoided),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sign {
    Command(String),
    Path(String),
    Check(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Avoided {
    pub command: String,
}

impl Asked {
    pub fn in_words(&self) -> String {
        match self {
            Asked::Followed(Sign::Command(command)) => format!("{FOLLOWED}: command {command}"),
            Asked::Followed(Sign::Path(path)) => format!("{FOLLOWED}: path {path}"),
            Asked::Followed(Sign::Check(check)) => format!("{FOLLOWED}: check {check}"),
            Asked::Avoided(Avoided { command }) => format!("{AVOIDED}: command {command}"),
        }
    }
}

pub fn read(
    followed: Option<toml::Value>,
    avoided: Option<toml::Value>,
    faults: &mut Vec<String>,
) -> Option<Asked> {
    let read = match (followed, avoided) {
        (None, None) => return None,
        (Some(_), Some(_)) => Err(format!(
            "it has both {FOLLOWED} and {AVOIDED}: keep the one that tells best whether a session did what it asks"
        )),
        (Some(written), None) => written.try_into().map(Asked::Followed).map_err(|_| {
            format!("its {FOLLOWED} is not one command, path or check: write {FOLLOWED_FORM}")
        }),
        (None, Some(written)) => written
            .try_into()
            .map(Asked::Avoided)
            .map_err(|_| format!("its {AVOIDED} is not one command: write {AVOIDED_FORM}")),
    };
    let (key, wrong) = match &read {
        Err(fault) => {
            faults.push(fault.clone());
            return None;
        }
        Ok(Asked::Followed(Sign::Command(command))) => (FOLLOWED, commands::fault(command)),
        Ok(Asked::Followed(Sign::Path(glob))) => (FOLLOWED, paths::fault(glob)),
        Ok(Asked::Followed(Sign::Check(check))) => (FOLLOWED, fault_of_a_check(check)),
        Ok(Asked::Avoided(Avoided { command })) => (AVOIDED, commands::fault(command)),
    };
    faults.extend(wrong.map(|why| format!("in {key}, {why}")));
    read.ok()
}

fn fault_of_a_check(name: &str) -> Option<String> {
    let is_a_name = !name.is_empty() && !name.contains(char::is_whitespace);
    (!is_a_name).then(|| {
        format!("{name:?} is no name of a check: write it as run_check takes it, such as tests")
    })
}

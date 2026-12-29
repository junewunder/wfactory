mod carried;
mod expression;
mod matrix;
mod set_off;
mod step;
mod workflow;

use serde::Serialize;
use serde_json::Value;

pub use self::expression::{OPENS, filled};
pub use self::step::is_like_sh;
use crate::files::Files;
use crate::followed::Followed;
use crate::judge::Index;
use crate::{Called, NotRead, Said};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, strum::Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "lowercase")]
pub enum System {
    Linux,
    #[strum(to_string = "macOS")]
    Mac,
    Windows,
}

impl System {
    pub const HERE: System = if cfg!(target_os = "macos") {
        System::Mac
    } else if cfg!(target_os = "windows") {
        System::Windows
    } else {
        System::Linux
    };

    fn on_github(self) -> &'static str {
        match self {
            System::Linux => "Linux",
            System::Mac => "macOS",
            System::Windows => "Windows",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Trigger {
    pub event: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub paths_ignore: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub branches: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub branches_ignore: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub types: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Runner {
    pub labels: String,
    pub system: Option<System>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "why")]
pub enum Reason {
    ReadsASecret { names: Vec<String> },
    NeedsAnotherSystem { systems: Vec<System> },
    UsesAnAction { action: String },
    NeedsAnEarlierOutput { names: Vec<String> },
    NeedsAValueFromGithub { names: Vec<String> },
    MayReadASecret { names: Vec<String> },
    MayReadAnEarlierOutput { names: Vec<String> },
    MayReadAValueFromGithub { names: Vec<String> },
    CannotTellTheSystem { runners: Vec<String> },
    ExpectsServices { names: Vec<String> },
    RunsInAContainer { image: String },
}

impl Reason {
    fn is_sure(&self) -> bool {
        match self {
            Reason::ReadsASecret { .. }
            | Reason::NeedsAnotherSystem { .. }
            | Reason::UsesAnAction { .. }
            | Reason::NeedsAnEarlierOutput { .. }
            | Reason::NeedsAValueFromGithub { .. } => true,
            Reason::MayReadASecret { .. }
            | Reason::MayReadAnEarlierOutput { .. }
            | Reason::MayReadAValueFromGithub { .. }
            | Reason::CannotTellTheSystem { .. }
            | Reason::ExpectsServices { .. }
            | Reason::RunsInAContainer { .. } => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, strum::Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "lowercase")]
pub enum RunsHere {
    Yes,
    No,
    #[strum(to_string = "cannot tell")]
    CannotTell,
}

impl std::fmt::Display for Reason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let around = |f: &mut std::fmt::Formatter<'_>, what: &str, names: &[String]| {
            write!(
                f,
                "the {what} is set around it",
                what = what.replace("{}", &names.join(", "))
            )
        };
        match self {
            Reason::ReadsASecret { names } => write!(f, "reads the secret {}", names.join(", ")),
            Reason::NeedsAnotherSystem { systems } => {
                write!(f, "needs {}", joined(systems, " or "))
            }
            Reason::UsesAnAction { .. } => write!(f, "uses an action"),
            Reason::NeedsAnEarlierOutput { names } => {
                write!(f, "needs an earlier output, {}", names.join(", "))
            }
            Reason::NeedsAValueFromGithub { names } => {
                write!(f, "needs a value from GitHub, {}", names.join(", "))
            }
            Reason::MayReadASecret { names } => around(f, "secret {}", names),
            Reason::MayReadAnEarlierOutput { names } => around(f, "earlier output {}", names),
            Reason::MayReadAValueFromGithub { names } => around(f, "value {} from GitHub", names),
            Reason::CannotTellTheSystem { runners } => {
                write!(f, "runs on {}", runners.join(" or "))
            }
            Reason::ExpectsServices { names } => {
                write!(f, "expects the services {}", names.join(", "))
            }
            Reason::RunsInAContainer { image } => write!(f, "runs in the container {image}"),
        }
    }
}

pub fn joined(systems: &[System], by: &str) -> String {
    let systems: Vec<String> = systems.iter().map(ToString::to_string).collect();
    systems.join(by)
}

impl RunsHere {
    fn given(because: &[Reason]) -> RunsHere {
        if because.iter().any(Reason::is_sure) {
            RunsHere::No
        } else if because.is_empty() {
            RunsHere::Yes
        } else {
            RunsHere::CannotTell
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Runs {
    pub(crate) followed: Vec<Followed>,
    pub(crate) by_hand: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum What {
    Command {
        command: String,
        directory: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        shell: Option<String>,
        calls: Vec<Called>,
        #[serde(skip)]
        runs: Runs,
    },
    Action {
        action: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Step {
    pub name: Option<String>,
    #[serde(flatten)]
    pub what: What,
    #[serde(rename = "if")]
    pub condition: Option<String>,
    pub runs_here: RunsHere,
    pub because: Vec<Reason>,
    #[serde(skip)]
    pub also_on: Vec<System>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub guides: Vec<Said>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, strum::Display)]
#[serde(rename_all = "snake_case")]
pub enum NotFollowedBecause {
    #[strum(to_string = "it is in another repository")]
    Elsewhere,
    #[strum(to_string = "there is no such workflow here")]
    Missing,
    #[strum(to_string = "it could not be read")]
    NotRead,
    #[strum(to_string = "it is called from itself")]
    CallsItself,
    #[strum(to_string = "too many workflows call each other on the way to it")]
    TooDeep,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotFollowed {
    pub uses: String,
    pub because: NotFollowedBecause,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Job {
    #[serde(skip)]
    pub id: String,
    pub name: String,
    pub workflow: String,
    pub file: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub called_from: Vec<String>,
    pub on: Vec<Trigger>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
    #[serde(rename = "if")]
    pub conditions: Vec<String>,
    pub runs_on: Vec<Runner>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub matrices: Vec<Value>,
    pub steps: Vec<Step>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_followed: Option<NotFollowed>,
}

pub struct Found {
    pub jobs: Vec<Job>,
    pub not_read: Vec<NotRead>,
}

pub fn read(files: &Files, scripts: &Index<'_>, here: System) -> Found {
    workflow::read(files, scripts, here)
}

pub fn has_workflows(files: &Files) -> bool {
    workflow::is_there(files)
}

fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(is_true) => Some(is_true.to_string()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

fn condition(of: &Value) -> Result<Option<String>, &'static str> {
    match of.get("if") {
        None | Some(Value::Null) => Ok(None),
        Some(condition) => {
            let words = text(condition)
                .ok_or("its if is not text, so put it in quotes or between ${{ and }}")?;
            let words = words.trim();
            Ok((!words.is_empty()).then(|| words.to_owned()))
        }
    }
}

fn texts(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(parts)) => parts.iter().filter_map(text).collect(),
        Some(one) => text(one).into_iter().collect(),
        None => Vec::new(),
    }
}

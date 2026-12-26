mod arguments;
mod ci;
mod commands;
mod covered;
mod files;
mod followed;
mod guides;
mod judge;
mod lints;
mod names;
mod paths;
mod shell;
mod sources;
mod tools;
mod wrappers;

use std::path::Path;

use serde::Serialize;

pub use crate::ci::{
    Job, NotFollowed, NotFollowedBecause, Reason, Runner, Runs, RunsHere, Step, System, Trigger,
    What,
};
pub use crate::commands::kind_of_check_run_by;
pub use crate::covered::{
    Asked, Doubt, NotRun, Offered, Unrun, Verdict, not_run_by, not_run_by_as_on,
};
pub use crate::lints::Lints;
pub use crate::names::says_it_checks;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, strum::Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "lowercase")]
pub enum Kind {
    Format,
    Lint,
    Types,
    Tests,
    Build,
    #[strum(to_string = "cannot tell")]
    CannotTell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, strum::Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "lowercase")]
pub enum Does {
    Deploys,
    Publishes,
    Installs,
    #[strum(to_string = "starts a server")]
    StartsAServer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, strum::Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "lowercase")]
pub enum SaidBy {
    Name,
    Tools,
    Calls,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Evidence {
    pub by: SaidBy,
    pub words: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, strum::Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "lowercase")]
pub enum Advice {
    Recommended,
    Discouraged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Said {
    pub file: String,
    pub line: usize,
    pub command: String,
    pub sentence: Option<String>,
    pub advice: Option<Advice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Script {
    pub command: String,
    pub directory: String,
    pub file: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
    pub calls: Vec<Called>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advice: Option<Advice>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub guides: Vec<Said>,
}

impl Script {
    pub fn is_only_in_a_guide(&self) -> bool {
        self.guides.iter().any(|said| said.file == self.file)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Called {
    pub command: String,
    pub directory: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    #[serde(flatten)]
    pub script: Script,
    pub kind: Kind,
    pub from: Option<Evidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotACheck {
    #[serde(flatten)]
    pub script: Script,
    pub does: Does,
    pub from: Evidence,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct NotRead {
    pub file: String,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Listing {
    pub top: String,
    pub checks: Vec<Check>,
    pub not_checks: Vec<NotACheck>,
    pub ci: Vec<Job>,
    pub not_read: Vec<NotRead>,
}

pub fn list(folder: &Path) -> anyhow::Result<Listing> {
    list_as_on(folder, System::HERE)
}

pub fn list_as_on(folder: &Path, here: System) -> anyhow::Result<Listing> {
    let tracked = files::Files::of(folder)?;
    let mut found = sources::read(&tracked);
    let index = judge::Index::of(&found.entries);
    let mut ci = ci::read(&tracked, &index, here);
    let guides = guides::read(&tracked, &index, &mut ci.jobs);
    found.entries.extend(guides.entries);
    let index = judge::Index::of(&found.entries);
    let (checks, not_checks) = judge::sorted(&index, &guides.said_of);
    let mut not_read = found.not_read;
    not_read.extend(ci.not_read);
    not_read.extend(guides.not_read);
    not_read.sort();
    not_read.dedup();
    Ok(Listing {
        top: tracked.top().display().to_string(),
        checks,
        not_checks,
        ci: ci.jobs,
        not_read,
    })
}

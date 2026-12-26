mod arguments;
mod ci;
mod commands;
mod covered;
mod effects;
mod files;
mod followed;
mod git;
mod judge;
mod lints;
mod names;
mod paths;
mod shell;
mod sources;
mod tools;
mod whose;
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
pub use crate::effects::{Command, Effect};
pub use crate::lints::Lints;
pub use crate::names::{build_word_in, says_it_checks};
pub use crate::whose::{LeftOut, Named, Why};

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Script {
    #[serde(skip)]
    pub name: String,
    #[serde(skip)]
    pub runs: Vec<String>,
    #[serde(skip)]
    pub commands: Vec<Command>,
    pub command: String,
    pub directory: String,
    pub file: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
    pub calls: Vec<Called>,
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
    pub left_out: Vec<LeftOut>,
    pub not_on_disk: usize,
}

pub fn files_looked_for() -> impl Iterator<Item = &'static str> {
    sources::file_names()
}

pub fn scripts_called_by(folder: &Path, commands: &[Vec<String>]) -> anyhow::Result<Vec<Called>> {
    let found = sources::read(&files::Files::of(folder, &Named::default())?);
    let index = judge::Index::of(&found.entries);
    let called = commands.iter();
    Ok(called
        .flat_map(|words| index.scripts_called_by_words(words))
        .collect())
}

pub fn list(folder: &Path) -> anyhow::Result<Listing> {
    list_named(folder, &Named::default())
}

pub fn list_named(folder: &Path, named: &Named) -> anyhow::Result<Listing> {
    listed(folder, named, System::HERE)
}

pub fn list_as_on(folder: &Path, here: System) -> anyhow::Result<Listing> {
    listed(folder, &Named::default(), here)
}

fn listed(folder: &Path, named: &Named, here: System) -> anyhow::Result<Listing> {
    let tracked = files::Files::of(folder, named)?;
    let found = sources::read(&tracked);
    let index = judge::Index::of(&found.entries);
    let (checks, not_checks) = judge::sorted(&index);
    let ci = ci::read(&tracked, &index, here);
    let mut not_read = found.not_read;
    not_read.extend(ci.not_read);
    not_read.sort();
    not_read.dedup();
    Ok(Listing {
        top: tracked.top().display().to_string(),
        checks,
        not_checks,
        ci: ci.jobs,
        not_read,
        left_out: tracked.left_out().to_vec(),
        not_on_disk: tracked.not_on_disk(),
    })
}

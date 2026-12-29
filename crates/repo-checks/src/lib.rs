mod arguments;
mod ci;
mod commands;
mod conventions;
mod covered;
mod effects;
mod files;
mod followed;
mod git;
mod guides;
mod in_ci;
mod judge;
mod lints;
mod names;
mod paths;
mod references;
mod shell;
mod sources;
mod standalone;
mod tools;
mod whose;
mod wrappers;

use std::collections::BTreeSet;
use std::path::Path;

use serde::Serialize;

use crate::followed::{Followed, Follower};

pub use crate::ci::{
    Job, NotFollowed, NotFollowedBecause, Reason, Runner, Runs, RunsHere, Step, System, Trigger,
    What,
};
pub use crate::commands::kind_of_check_run_by;
pub use crate::covered::{
    Asked, Doubt, NotRun, Offered, Unrun, Verdict, not_run_by, not_run_by_as_on,
};
pub use crate::effects::{Command, Effect};
pub use crate::files::ListedFiles;
pub use crate::in_ci::{AsInCi, InCi, Taken};
pub use crate::lints::Lints;
pub use crate::names::{build_word_in, says_it_checks};
pub use crate::references::References;
pub use crate::standalone::{EntryPoint, Standalone, StandaloneScript};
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
    Convention,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advice: Option<Advice>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub guides: Vec<Said>,
    #[serde(skip)]
    pub in_ci: AsInCi,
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
pub struct NoCommand {
    pub file: String,
    pub missing: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Listing {
    pub top: String,
    pub checks: Vec<Check>,
    pub not_checks: Vec<NotACheck>,
    pub no_command: Vec<NoCommand>,
    pub ci: Vec<Job>,
    pub not_read: Vec<NotRead>,
    pub left_out: Vec<LeftOut>,
    pub not_on_disk: usize,
}

pub struct Inventory {
    pub listing: Listing,
    pub files: BTreeSet<String>,
    pub unlisted_commands: Vec<String>,
}

pub fn files_looked_for() -> impl Iterator<Item = &'static str> {
    let is_among_the_sources = |name: &&str| sources::file_names().any(|other| other == *name);
    let others = conventions::file_names().filter(move |name| !is_among_the_sources(name));
    sources::file_names().chain(others)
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

pub struct Survey {
    pub listing: Listing,
    pub files: ListedFiles,
    run_by_recipes: BTreeSet<String>,
}

impl Survey {
    pub fn standalone_scripts(&self, also_run: &[Vec<String>]) -> Standalone {
        let files = self.files.all();
        let mut run_already = self.run_by_recipes.clone();
        for words in also_run {
            run_already.extend(standalone::run_by_words(files, words));
        }
        standalone::read(files, &run_already)
    }
}

pub fn survey(folder: &Path) -> anyhow::Result<Survey> {
    let files = files::Files::of(folder, &Named::default())?;
    let (listing, entries, _) = listed(&files, System::HERE);
    let run_by_recipes = standalone::run_by_recipes(&files, &judge::Index::of(&entries));
    Ok(Survey {
        listing,
        files: files.into_listed(),
        run_by_recipes,
    })
}

pub fn list_named(folder: &Path, named: &Named) -> anyhow::Result<Listing> {
    Ok(inventory(folder, named, System::HERE)?.listing)
}

pub fn list_as_on(folder: &Path, here: System) -> anyhow::Result<Listing> {
    Ok(inventory(folder, &Named::default(), here)?.listing)
}

pub fn inventory(folder: &Path, named: &Named, here: System) -> anyhow::Result<Inventory> {
    let tracked = files::Files::of(folder, named)?;
    let (listing, entries, mut unlisted_commands) = listed(&tracked, here);
    for entry in entries {
        if entry.declared.only_called {
            unlisted_commands.push(entry.declared.command);
            unlisted_commands.extend(entry.declared.runs);
        }
    }
    Ok(Inventory {
        listing,
        files: tracked.into_names(),
        unlisted_commands,
    })
}

fn listed(tracked: &files::Files, here: System) -> (Listing, Vec<sources::Entry>, Vec<String>) {
    let mut found = sources::read(tracked);
    let index = judge::Index::of(&found.entries);
    let already_run: Vec<Followed> = judge::listed_as_checks(&index)
        .into_iter()
        .flat_map(|check| Follower::new(&index, tracked).run_by(check))
        .collect();
    let usual = conventions::read(tracked, &already_run, here);
    found.entries.extend(usual.entries);
    let index = judge::Index::of(&found.entries);
    let mut ci = ci::read(tracked, &index, here);
    let in_ci = in_ci::read(&index, tracked, &ci.jobs);
    in_ci::take(&mut found.entries, &in_ci);
    let index = judge::Index::of(&found.entries);
    let guides = guides::read(tracked, &index, &mut ci.jobs);
    found.entries.extend(guides.entries);
    let index = judge::Index::of(&found.entries);
    let (checks, not_checks) = judge::sorted(&index, &guides.said_of, &in_ci);
    let mut not_read = found.not_read;
    not_read.extend(usual.not_read);
    not_read.extend(ci.not_read);
    not_read.extend(guides.not_read);
    not_read.sort();
    not_read.dedup();
    let listing = Listing {
        top: tracked.top().display().to_string(),
        checks,
        not_checks,
        no_command: usual.no_command,
        ci: ci.jobs,
        not_read,
        left_out: tracked.left_out().to_vec(),
        not_on_disk: tracked.not_on_disk(),
    };
    (listing, found.entries, guides.unlisted_commands)
}

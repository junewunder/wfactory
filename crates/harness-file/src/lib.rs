#![deny(clippy::print_stdout, clippy::print_stderr)]

mod check;
mod format;
mod glob;
mod guard;
mod job;
mod mended;
mod mistake;
mod open_value;
mod ready;
mod renamed;
mod runs;
mod setup;
mod table;
mod targets;
mod tool;

use std::path::PathBuf;

use toml::de::DeTable;

pub use crate::check::Check;
pub use crate::format::{NEWEST_FORMAT, READS_FORMATS, format_of};
pub use crate::glob::Glob;
pub use crate::guard::{Guard, GuardAnswer, GuardedCommand, Instead};
pub use crate::job::Job;
pub use crate::mistake::{FILE, Mistake, Mistakes};
pub use crate::ready::{Ready, Remedy, ToldBy};
pub use crate::renamed::{Renamed, RenamedKey, with_newest_keys};
pub use crate::runs::{Command, Runs};
pub use crate::targets::Targets;
pub use crate::tool::{Tool, ToolMistake};

use crate::format::Format;
use crate::mended::Mended;
use crate::mistake::Found;
use crate::ready::Shared;
use crate::table::Table;

const KEYS: &[&str] = &[
    format::KEY,
    check::KEY,
    job::KEY,
    ready::KEY,
    tool::FOLDER,
    tool::KEY,
    guard::GUIDES,
    guard::KEY,
    setup::KEY,
];

#[derive(Debug, Clone, Default)]
pub struct References {
    pub commands: Vec<CommandAt>,
    pub tool_folder: Option<PathAt>,
    pub locks: Vec<PathAt>,
    pub target_globs: Vec<Glob>,
    pub advice: Vec<AdviceAt>,
}

#[derive(Debug, Clone)]
pub struct PathAt {
    pub key: String,
    pub line: usize,
    pub path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct AdviceAt {
    pub guard: String,
    pub line: usize,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct CommandAt {
    pub key: String,
    pub line: usize,
    pub command: Command,
}

#[derive(Debug, Clone, Default)]
pub struct HarnessFile {
    pub references: References,
    pub checks: Vec<Check>,
    pub jobs: Vec<Job>,
    pub globs: Vec<Glob>,
    pub tool_folder: Option<PathBuf>,
    pub tools: Vec<Tool>,
    pub tool_mistakes: Vec<ToolMistake>,
    pub guards: Vec<Guard>,
    pub guard_mistakes: Vec<Mistake>,
    pub guides_switched_on_line: Option<usize>,
    pub declined: Vec<String>,
}

impl HarnessFile {
    pub fn parse(text: &str) -> Result<HarnessFile, Mistakes> {
        let mended = Mended::new(text);
        let (root, unreadable) = DeTable::parse_recoverable(&mended.text);
        let root = Table::root(root.get_ref());
        let mut found = Found::new(text, &mended, &unreadable);
        if let Format::Newer(mistake) = format::read(&root, &mut found) {
            return Err(Mistakes(vec![mistake]));
        }
        root.allow_only(KEYS, &mut found);
        let shared = Shared::read(&root, &mut found);
        let mut globs = Vec::new();
        let mut read = HarnessFile {
            checks: check::read(&root, &shared, &mut globs, &mut found),
            jobs: job::read(&root, &mut found),
            globs,
            tool_folder: tool::read_folder(&root, &mut found),
            tools: tool::read(&root, &mended.text, &mut found),
            tool_mistakes: Vec::new(),
            guards: guard::read(&root, &mut found),
            guard_mistakes: Vec::new(),
            guides_switched_on_line: guard::read_guides(&root, &mut found),
            declined: setup::declined(&root, &mut found),
            references: std::mem::take(&mut found.references),
        };
        let apart = found.only_in_tools_and_guards()?;
        read.tool_mistakes = apart.tools;
        read.guard_mistakes = apart.guards;
        read.guards
            .retain(|guard| !apart.guards_on.contains(&guard.line));
        let is_mistaken = |name: &str| read.tool_mistakes.iter().any(|told| told.tool == name);
        read.tools.retain(|tool| !is_mistaken(&tool.name));
        Ok(read)
    }
}

#![deny(clippy::print_stdout, clippy::print_stderr)]

mod check;
mod format;
mod glob;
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
    setup::KEY,
];

#[derive(Debug, Clone, Default)]
pub struct HarnessFile {
    pub checks: Vec<Check>,
    pub jobs: Vec<Job>,
    pub globs: Vec<Glob>,
    pub tool_folder: Option<PathBuf>,
    pub tools: Vec<Tool>,
    pub tool_mistakes: Vec<ToolMistake>,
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
            declined: setup::declined(&root, &mut found),
        };
        read.tool_mistakes = found.only_in_tools()?;
        let is_mistaken = |name: &str| read.tool_mistakes.iter().any(|told| told.tool == name);
        read.tools.retain(|tool| !is_mistaken(&tool.name));
        Ok(read)
    }
}

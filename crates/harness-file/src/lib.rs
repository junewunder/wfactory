#![deny(clippy::print_stdout, clippy::print_stderr)]

mod check;
mod format;
mod guard;
mod job;
mod mended;
mod mistake;
mod open_value;
mod runs;
mod table;
mod tool;

use std::path::PathBuf;

use toml::de::DeTable;

pub use crate::check::Check;
pub use crate::format::NEWEST_FORMAT;
pub use crate::guard::{Guard, GuardAnswer, GuardedCommand, Instead};
pub use crate::job::Job;
pub use crate::mistake::{FILE, Mistake, Mistakes};
pub use crate::runs::{Command, Runs};
pub use crate::tool::{Tool, ToolMistake};

use crate::format::Format;
use crate::mended::Mended;
use crate::mistake::Found;
use crate::table::Table;

const KEYS: &[&str] = &[
    format::KEY,
    check::KEY,
    job::KEY,
    tool::FOLDER,
    tool::KEY,
    guard::GUIDES,
    guard::KEY,
];

#[derive(Debug, Clone, Default)]
pub struct HarnessFile {
    pub checks: Vec<Check>,
    pub jobs: Vec<Job>,
    pub tool_folder: Option<PathBuf>,
    pub tools: Vec<Tool>,
    pub tool_mistakes: Vec<ToolMistake>,
    pub guards: Vec<Guard>,
    pub guard_mistakes: Vec<Mistake>,
    pub guides_switched_on_line: Option<usize>,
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
        let mut read = HarnessFile {
            checks: check::read(&root, &mut found),
            jobs: job::read(&root, &mut found),
            tool_folder: tool::read_folder(&root, &mut found),
            tools: tool::read(&root, &mended.text, &mut found),
            tool_mistakes: Vec::new(),
            guards: guard::read(&root, &mut found),
            guard_mistakes: Vec::new(),
            guides_switched_on_line: guard::read_guides(&root, &mut found),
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

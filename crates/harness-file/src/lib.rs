#![deny(clippy::print_stdout, clippy::print_stderr)]

mod check;
mod format;
mod glob;
mod job;
mod mended;
mod mistake;
mod open_value;
mod ready;
mod runs;
mod table;

use toml::de::DeTable;

pub use crate::check::Check;
pub use crate::format::NEWEST_FORMAT;
pub use crate::glob::Glob;
pub use crate::job::Job;
pub use crate::mistake::{FILE, Mistake, Mistakes};
pub use crate::ready::{Ready, Remedy, ToldBy};
pub use crate::runs::{Command, Runs};

use crate::format::Format;
use crate::mended::Mended;
use crate::mistake::Found;
use crate::ready::Shared;
use crate::table::Table;

const KEYS: &[&str] = &[format::KEY, check::KEY, job::KEY, ready::KEY];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HarnessFile {
    pub checks: Vec<Check>,
    pub jobs: Vec<Job>,
    pub globs: Vec<Glob>,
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
        let read = HarnessFile {
            checks: check::read(&root, &shared, &mut globs, &mut found),
            jobs: job::read(&root, &mut found),
            globs,
        };
        found.or(read)
    }
}

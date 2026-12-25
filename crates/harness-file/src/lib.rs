#![deny(clippy::print_stdout, clippy::print_stderr)]

mod check;
mod format;
mod job;
mod mistake;
mod open_value;
mod runs;
mod table;

use toml::de::DeTable;

pub use crate::check::Check;
pub use crate::format::NEWEST_FORMAT;
pub use crate::job::Job;
pub use crate::mistake::{FILE, Mistake, Mistakes};
pub use crate::runs::{Command, Runs};

use crate::format::Format;
use crate::mistake::Found;
use crate::table::Table;

const KEYS: &[&str] = &[format::KEY, check::KEY, job::KEY];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HarnessFile {
    pub checks: Vec<Check>,
    pub jobs: Vec<Job>,
}

impl HarnessFile {
    pub fn parse(text: &str) -> Result<HarnessFile, Mistakes> {
        let (root, unreadable) = DeTable::parse_recoverable(text);
        let root = Table::root(root.get_ref());
        let mut found = Found::new(text, &unreadable);
        if let Format::Newer(mistake) = format::read(&root, &mut found) {
            return Err(Mistakes(vec![mistake]));
        }
        if !found.has_unreadable_header() {
            root.allow_only(KEYS, &mut found);
        }
        let read = HarnessFile {
            checks: check::read(&root, &mut found),
            jobs: job::read(&root, &mut found),
        };
        found.or(read)
    }
}

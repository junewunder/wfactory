use crate::glob::{self, Glob};
use crate::mistake::Found;
use crate::ready::{self, Ready, Shared};
use crate::runs::{self, Runs};
use crate::table::Table;

pub(crate) const KEY: &str = "check";
const FOR: &str = "for";
const NOT_FOR: &str = "not_for";
pub(crate) const OWN_KEYS: &[&str] = &[FOR, NOT_FOR, ready::KEY];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub line: usize,
    pub runs: Runs,
    pub only_for: Vec<String>,
    pub not_for: Vec<String>,
    pub ready: Option<Ready>,
}

pub(crate) fn read(
    root: &Table<'_>,
    shared: &Shared<'_>,
    globs: &mut Vec<Glob>,
    found: &mut Found<'_>,
) -> Vec<Check> {
    let tables = root.named_tables(KEY, found);
    let read = tables.iter().filter_map(|table| {
        table.allow_only(&[runs::KEYS, OWN_KEYS].concat(), found);
        let runs = Runs::read(table, found);
        let mut patterns = |key: &str| {
            let read = table.entry(key).map(|entry| glob::read(entry, found));
            let read = read.unwrap_or_default();
            let patterns = read.iter().map(|glob| glob.pattern.clone()).collect();
            globs.extend(read);
            patterns
        };
        let (only_for, not_for) = (patterns(FOR), patterns(NOT_FOR));
        let ready = shared.of_check(table, found);
        Some(Check {
            name: table.name.to_owned(),
            line: found.line_at(table.at),
            runs: runs?,
            only_for,
            not_for,
            ready,
        })
    });
    read.collect()
}

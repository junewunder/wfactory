use crate::mistake::Found;
use crate::runs::{self, Runs};
use crate::table::Table;

pub(crate) const KEY: &str = "job";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub name: String,
    pub runs: Runs,
}

pub(crate) fn read(root: &Table<'_>, found: &mut Found<'_>) -> Vec<Job> {
    let tables = root.named_tables(KEY, found);
    let read = tables.iter().filter_map(|table| {
        table.allow_only(runs::KEYS, found);
        Some(Job {
            name: table.name.to_owned(),
            runs: Runs::read(table, found)?,
        })
    });
    read.collect()
}

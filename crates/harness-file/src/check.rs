use crate::mistake::Found;
use crate::runs::Runs;
use crate::table::Table;

pub(crate) const KEY: &str = "check";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub line: usize,
    pub runs: Runs,
}

pub(crate) fn read(root: &Table<'_>, found: &mut Found<'_>) -> Vec<Check> {
    let tables = root.named_tables(KEY, found);
    let read = tables.iter().filter_map(|table| {
        Some(Check {
            name: table.name.to_owned(),
            line: found.line_at(table.at),
            runs: Runs::read(table, found)?,
        })
    });
    read.collect()
}

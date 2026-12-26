use crate::mistake::Found;
use crate::runs;
use crate::table::Table;

pub(crate) const KEY: &str = "setup";
pub(crate) const DECLINED: &str = "declined";
const WRITE_SETUP: &str = "start a table with [setup]";
const WRITE_DECLINED: &str = "write a list of the commands not to propose again, such as declined = [\"npm run lint in web\"]";

pub(crate) fn declined(root: &Table<'_>, found: &mut Found<'_>) -> Vec<String> {
    let Some(entry) = root.entry(KEY) else {
        return Vec::new();
    };
    let Some(table) = entry.table() else {
        found.add(entry.at, &entry.path, "this is not a table", WRITE_SETUP);
        return Vec::new();
    };
    table.allow_only(&[DECLINED], found);
    table
        .entry(DECLINED)
        .and_then(|entry| runs::texts(entry, WRITE_DECLINED, found))
        .unwrap_or_default()
}

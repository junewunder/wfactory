use toml::de::DeInteger;

use crate::mistake::{Found, Mistake};
use crate::table::Table;

pub(crate) const KEY: &str = "format";
pub const NEWEST_FORMAT: u64 = 1;

pub(crate) enum Format {
    Newer(Mistake),
    Known,
}

pub(crate) fn read(root: &Table<'_>, found: &mut Found<'_>) -> Format {
    let fix = format!("write {KEY} = {NEWEST_FORMAT} on the first line, above every table");
    let Some(entry) = root.entry(KEY) else {
        root.is_missing(KEY, &fix, found);
        return Format::Known;
    };
    match entry.value.as_integer().map(number) {
        Some(Some(NEWEST_FORMAT)) => {}
        Some(Some(newer)) if newer > NEWEST_FORMAT => {
            return Format::Newer(found.mistake(
                entry.at,
                &entry.path,
                format!("a newer wf wrote this file: this one reads up to {KEY} = {NEWEST_FORMAT}"),
                "install the newer wf",
            ));
        }
        _ => found.add(
            entry.at,
            &entry.path,
            "this is no format that wf has had",
            fix,
        ),
    }
    Format::Known
}

fn number(written: &DeInteger<'_>) -> Option<u64> {
    let digits = written.as_str();
    let is_past_any_number = || digits.chars().all(|digit| digit.is_digit(written.radix()));
    u64::from_str_radix(digits, written.radix())
        .ok()
        .or_else(|| is_past_any_number().then_some(u64::MAX))
}

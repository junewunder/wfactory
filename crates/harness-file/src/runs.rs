use std::collections::BTreeMap;

use jiff::SignedDuration;
use toml::de::DeValue;

use crate::mistake::Found;
use crate::table::{Entry, Table};
use crate::targets::{self, Targets};

pub(crate) const COMMAND: &str = "command";
const TIME: &str = "time";
const MEMORY: &str = "memory";
const SLOTS: &str = "slots";
const ENV: &str = "env";
pub(crate) const KEYS: &[&str] = &[COMMAND, TIME, MEMORY, SLOTS, ENV, targets::KEY];

const WRITE_COMMAND: &str = "write command = [\"make\", \"test\"], or one text for sh -c such as command = \"make lint && make test\"";
const WRITE_TIME: &str =
    "write a number with its unit, such as time = \"90s\", \"10m\" or \"1h 30m\"";
const WRITE_MEMORY: &str =
    "write a whole number with K, M, G or T, such as memory = \"512M\" or \"2G\"";
const WRITE_SLOTS: &str = "write a list of names, such as slots = [\"heavy\"], each 1 to 40 of a-z, 0-9 and - with a letter first";
const WRITE_ENV: &str = "write env = { NAME = \"value\" }";
const LONGEST_SLOT_NAME: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Runs {
    pub command: Command,
    pub time_limit: SignedDuration,
    pub memory_max: Option<u64>,
    pub slots: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub targets: Option<Targets>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Words(Vec<String>),
    Shell(String),
}

impl Command {
    pub(crate) fn record(&self, entry: &Entry<'_>, found: &mut Found<'_>) {
        found.references.commands.push(crate::CommandAt {
            key: entry.path.clone(),
            line: found.line_at(entry.at),
            command: self.clone(),
        });
    }

    pub fn words(&self) -> Vec<String> {
        match self {
            Command::Words(words) => words.clone(),
            Command::Shell(line) => vec!["sh".to_owned(), "-c".to_owned(), line.clone()],
        }
    }
}

impl Runs {
    pub(crate) fn read(table: &Table<'_>, found: &mut Found<'_>) -> Option<Runs> {
        let command = needed(table, COMMAND, WRITE_COMMAND, found, command_to_run);
        let time_limit = needed(table, TIME, WRITE_TIME, found, time_limit);
        let memory_max = table
            .entry(MEMORY)
            .and_then(|entry| memory_max(entry, found));
        let slots = table.entry(SLOTS).map(|entry| slots(entry, found));
        let env = table.entry(ENV).map(|entry| env(entry, found));
        let targets = targets::read(table, command.as_ref(), found);
        Some(Runs {
            command: command?,
            time_limit: time_limit?,
            memory_max,
            slots: slots.unwrap_or_default(),
            env: env.unwrap_or_default(),
            targets,
        })
    }
}

pub(crate) fn read_command(table: &Table<'_>, found: &mut Found<'_>) -> Option<Command> {
    table.is_misspelt(COMMAND, found);
    needed(table, COMMAND, WRITE_COMMAND, found, command_to_run)
}

pub(crate) fn needed<T>(
    table: &Table<'_>,
    key: &str,
    fix: &str,
    found: &mut Found<'_>,
    read: impl FnOnce(&Entry<'_>, &mut Found<'_>) -> Option<T>,
) -> Option<T> {
    let Some(entry) = table.entry(key) else {
        table.is_missing(key, fix, found);
        return None;
    };
    read(entry, found)
}

pub(crate) fn command_to_run(entry: &Entry<'_>, found: &mut Found<'_>) -> Option<Command> {
    command(entry, WRITE_COMMAND, found)
}

pub(crate) fn command(entry: &Entry<'_>, fix: &str, found: &mut Found<'_>) -> Option<Command> {
    let command = match entry.value {
        DeValue::String(line) => Command::Shell(line.to_string()),
        _ => Command::Words(texts(entry, fix, found)?),
    };
    let is_empty = match &command {
        Command::Shell(line) => line.trim().is_empty(),
        Command::Words(words) => words
            .first()
            .is_none_or(|program| program.trim().is_empty()),
    };
    if is_empty {
        found.add(entry.at, &entry.path, "this names no program to run", fix);
        return None;
    }
    command.record(entry, found);
    Some(command)
}

fn time_limit(entry: &Entry<'_>, found: &mut Found<'_>) -> Option<SignedDuration> {
    let number = match entry.value {
        DeValue::Integer(number) => Some(number.as_str()),
        DeValue::Float(number) => Some(number.as_str()),
        DeValue::String(text) if text.trim().parse::<f64>().is_ok() => Some(text.trim()),
        _ => None,
    };
    let wrong = if let Some(number) = number {
        format!("{number} has no unit")
    } else {
        let limit = entry.value.as_str().map(str::parse::<SignedDuration>);
        match limit {
            Some(Ok(limit)) if limit.is_positive() => return Some(limit),
            Some(Ok(_)) => "a time limit is longer than nothing".to_owned(),
            Some(Err(_)) | None => "this is not a length of time".to_owned(),
        }
    };
    found.add(entry.at, &entry.path, wrong, WRITE_TIME);
    None
}

fn memory_max(entry: &Entry<'_>, found: &mut Found<'_>) -> Option<u64> {
    let bytes = entry.value.as_str().and_then(bytes);
    if bytes.is_none() {
        found.add(
            entry.at,
            &entry.path,
            "this is not an amount of memory",
            WRITE_MEMORY,
        );
    }
    bytes
}

fn bytes(text: &str) -> Option<u64> {
    let unit = text.chars().last()?;
    let power = "KMGT".find(unit)? + 1;
    let number: u64 = text.strip_suffix(unit)?.parse().ok()?;
    let bytes = number.checked_mul(1 << (10 * power))?;
    (bytes > 0).then_some(bytes)
}

fn slots(entry: &Entry<'_>, found: &mut Found<'_>) -> Vec<String> {
    let slots = texts(entry, WRITE_SLOTS, found).unwrap_or_default();
    for slot in slots.iter().filter(|slot| !is_slot_name(slot)) {
        found.add(
            entry.at,
            &entry.path,
            format!("{slot:?} is not the name of a slot"),
            WRITE_SLOTS,
        );
    }
    slots
}

fn is_slot_name(name: &str) -> bool {
    name.len() <= LONGEST_SLOT_NAME
        && name.starts_with(|first: char| first.is_ascii_lowercase())
        && name
            .chars()
            .all(|it| it.is_ascii_lowercase() || it.is_ascii_digit() || it == '-')
}

fn env(entry: &Entry<'_>, found: &mut Found<'_>) -> BTreeMap<String, String> {
    let Some(table) = entry.table() else {
        found.add(entry.at, &entry.path, "this is not a table", WRITE_ENV);
        return BTreeMap::new();
    };
    let mut env = BTreeMap::new();
    for variable in table.entries() {
        if !is_variable_name(variable.name) {
            found.add(
                variable.at,
                &variable.path,
                "this is not the name of a variable",
                "use letters, digits and _, with no digit first",
            );
        }
        if let Some(value) = variable.value.as_str() {
            env.insert(variable.name.to_owned(), value.to_owned());
        } else {
            found.add(
                variable.at,
                &variable.path,
                "a variable holds text",
                "put the value in \"quotes\"",
            );
        }
    }
    env
}

fn is_variable_name(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_alphabetic() || first == '_')
        && name
            .chars()
            .all(|it| it.is_ascii_alphanumeric() || it == '_')
}

pub(crate) fn texts(entry: &Entry<'_>, fix: &str, found: &mut Found<'_>) -> Option<Vec<String>> {
    let items = items(entry, fix, found)?;
    Some(items.into_iter().map(|(_, text)| text).collect())
}

pub(crate) fn items(
    entry: &Entry<'_>,
    fix: &str,
    found: &mut Found<'_>,
) -> Option<Vec<(usize, String)>> {
    let Some(list) = entry.value.as_array() else {
        found.add(entry.at, &entry.path, "this is not a list of texts", fix);
        return None;
    };
    let mut items = Vec::new();
    for item in list.iter() {
        match item.get_ref().as_str() {
            Some(text) => items.push((item.span().start, text.to_owned())),
            None => found.add(
                item.span().start,
                &entry.path,
                "the list holds something that is not text",
                "put each item in \"quotes\"",
            ),
        }
    }
    (items.len() == list.len()).then_some(items)
}

use std::collections::BTreeMap;

use crate::mistake::Found;
use crate::runs::{needed, texts};
use crate::table::{Entry, Table, is_one_word};
use crate::{check, job};

pub(crate) const KEY: &str = "guard";
pub(crate) const GUIDES: &str = "guides";
const NAME: &str = "name";
const COMMANDS: &str = "commands";
const ANSWER: &str = "answer";
const REASON: &str = "reason";
const INSTEAD: &str = "instead";
const STOPS: &str = "stops";
const LETS_THROUGH: &str = "lets_through";
const KEYS: &[&str] = &[NAME, COMMANDS, ANSWER, REASON, INSTEAD, STOPS, LETS_THROUGH];

const WRITE_GUARD: &str = "write [[guard]] on a line of its own above the keys of each guard";
const WRITE_NAME: &str =
    "write one word that the log calls it by, such as name = \"no-pkill-by-pattern\"";
const WRITE_COMMANDS: &str = "write each command as its program and the arguments it is about, such as commands = [\"pkill -f\"]";
const WRITE_ANSWER: &str = "write answer = \"refuse\" or answer = \"warn\"";
const WRITE_REASON: &str = "say what goes wrong when the command runs, such as reason = \"It ends processes of other people too.\"";
const WRITE_INSTEAD: &str = "say what to do in place of the command, as instead = \"some text\", instead = { check = \"NAME\" } or instead = { job = \"NAME\" }";
const WRITE_EXAMPLES: &str = "write a list of whole commands, such as [\"cd x && pkill -f node\"]";
const WRITE_GUIDES: &str = "write guides = true, or take the line out";
const ONLY_A_SHELL_READS: &[char] = &[
    '"', '\'', '\\', '`', '$', '|', '&', ';', '<', '>', '(', ')', '*', '?',
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guard {
    pub name: String,
    pub commands: Vec<GuardedCommand>,
    pub answer: GuardAnswer,
    pub reason: String,
    pub instead: Instead,
    pub stops: Vec<String>,
    pub lets_through: Vec<String>,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardedCommand {
    pub program: String,
    pub arguments: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardAnswer {
    Refuse,
    Warn,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Instead {
    Text(String),
    Check(String),
    Job(String),
}

pub(crate) fn read(root: &Table<'_>, found: &mut Found<'_>) -> Vec<Guard> {
    let mut named = BTreeMap::new();
    let mut guards = Vec::new();
    for table in root.listed_tables(KEY, WRITE_GUARD, found) {
        table.allow_only(KEYS, found);
        let line = found.line_at(table.at);
        let name = needed(&table, NAME, WRITE_NAME, found, one_word);
        if let Some((name, entry)) = name.as_ref().zip(table.entry(NAME)) {
            let first = *named.entry(name.to_lowercase()).or_insert(line);
            if first != line {
                found.add(
                    entry.at,
                    &entry.path,
                    format!("the guard on line {first} has this name"),
                    "rename one of the two",
                );
            }
        }
        let commands = needed(&table, COMMANDS, WRITE_COMMANDS, found, commands);
        let answer = needed(&table, ANSWER, WRITE_ANSWER, found, answer);
        let reason = needed(&table, REASON, WRITE_REASON, found, reason);
        let instead = needed(&table, INSTEAD, WRITE_INSTEAD, found, |entry, found| {
            let advice = instead(entry, root, found)?;
            if let (Some(guard), Instead::Text(text)) = (&name, &advice) {
                found.references.advice.push(crate::AdviceAt {
                    guard: guard.clone(),
                    line: found.line_at(entry.at),
                    text: text.clone(),
                });
            }
            Some(advice)
        });
        let stops = examples(&table, STOPS, found);
        let lets_through = examples(&table, LETS_THROUGH, found);
        let whole = || {
            Some(Guard {
                name: name?,
                commands: commands?,
                answer: answer?,
                reason: reason?,
                instead: instead?,
                stops: stops?,
                lets_through: lets_through?,
                line,
            })
        };
        guards.extend(whole());
    }
    guards
}

pub(crate) fn read_guides(root: &Table<'_>, found: &mut Found<'_>) -> Option<usize> {
    let entry = root.entry(GUIDES)?;
    let switched = entry.value.as_bool();
    if switched.is_none() {
        found.add(
            entry.at,
            &entry.path,
            "this is neither true nor false",
            WRITE_GUIDES,
        );
    }
    (switched == Some(true)).then(|| found.line_at(entry.at))
}

fn some_text(entry: &Entry<'_>) -> Option<String> {
    let text = entry.value.as_str().map(str::trim);
    text.filter(|text| !text.is_empty()).map(str::to_owned)
}

fn one_word(entry: &Entry<'_>, found: &mut Found<'_>) -> Option<String> {
    let word = some_text(entry).filter(|name| is_one_word(name));
    if word.is_none() {
        found.add(entry.at, &entry.path, "a name is one word", WRITE_NAME);
    }
    word
}

fn reason(entry: &Entry<'_>, found: &mut Found<'_>) -> Option<String> {
    let reason = some_text(entry);
    if reason.is_none() {
        found.add(entry.at, &entry.path, "this gives no reason", WRITE_REASON);
    }
    reason
}

fn answer(entry: &Entry<'_>, found: &mut Found<'_>) -> Option<GuardAnswer> {
    match entry.value.as_str() {
        Some("refuse") => Some(GuardAnswer::Refuse),
        Some("warn") => Some(GuardAnswer::Warn),
        _ => {
            found.add(
                entry.at,
                &entry.path,
                "this is no answer of a guard",
                WRITE_ANSWER,
            );
            None
        }
    }
}

fn examples(table: &Table<'_>, key: &str, found: &mut Found<'_>) -> Option<Vec<String>> {
    match table.entry(key) {
        Some(entry) => texts(entry, WRITE_EXAMPLES, found),
        None => Some(Vec::new()),
    }
}

fn commands(entry: &Entry<'_>, found: &mut Found<'_>) -> Option<Vec<GuardedCommand>> {
    let mut written = texts(entry, WRITE_COMMANDS, found)?;
    if written.is_empty() {
        written.push(String::new());
    }
    let commands: Result<Vec<GuardedCommand>, String> =
        written.iter().map(|text| guarded(text)).collect();
    commands
        .map_err(|wrong| found.add(entry.at, &entry.path, wrong, WRITE_COMMANDS))
        .ok()
}

fn guarded(text: &str) -> Result<GuardedCommand, String> {
    let mut words = text.split_whitespace().map(str::to_owned);
    let Some(program) = words.next() else {
        return Err(String::from("this names no command"));
    };
    if text.contains(ONLY_A_SHELL_READS) {
        return Err(format!(
            "{text:?} is shell text, and a guard compares a program and whole arguments"
        ));
    }
    if program.contains('/') {
        return Err(format!(
            "{program:?} is a path, and a guard knows a program by its name in any folder"
        ));
    }
    Ok(GuardedCommand {
        program,
        arguments: words.collect(),
    })
}

fn instead(entry: &Entry<'_>, root: &Table<'_>, found: &mut Found<'_>) -> Option<Instead> {
    let Some(table) = entry.table() else {
        let text = some_text(entry);
        if text.is_none() {
            found.add(
                entry.at,
                &entry.path,
                "this names nothing to do",
                WRITE_INSTEAD,
            );
        }
        return text.map(Instead::Text);
    };
    table.allow_only(&[check::KEY, job::KEY], found);
    match (table.entry(check::KEY), table.entry(job::KEY)) {
        (Some(name), None) => named_in_the_file(check::KEY, name, root, found).map(Instead::Check),
        (None, Some(name)) => named_in_the_file(job::KEY, name, root, found).map(Instead::Job),
        (None, None) if !table.entries().is_empty() => None,
        _ => {
            found.add(
                entry.at,
                &entry.path,
                "this names not exactly one check or job",
                WRITE_INSTEAD,
            );
            None
        }
    }
}

fn named_in_the_file(
    kind: &str,
    entry: &Entry<'_>,
    root: &Table<'_>,
    found: &mut Found<'_>,
) -> Option<String> {
    let all = root.entry(kind).and_then(Entry::table);
    let there: Vec<&str> = all
        .iter()
        .flat_map(|all| all.entries().iter().map(|entry| entry.name))
        .collect();
    let name = entry.value.as_str().unwrap_or_default();
    if there.contains(&name) {
        return Some(name.to_owned());
    }
    let fix = if there.is_empty() {
        format!("declare it in a table that starts with [{kind}.NAME], or say in text what to do")
    } else {
        format!("name one of {}", there.join(", "))
    };
    found.add(
        entry.at,
        &entry.path,
        format!("this file has no {kind} named {name:?}"),
        fix,
    );
    None
}

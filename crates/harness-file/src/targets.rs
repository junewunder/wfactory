use std::path::Path;

use globset::GlobBuilder;
use toml::de::DeValue;

use crate::mistake::Found;
use crate::runs::{COMMAND, Command, command_to_run, needed};
use crate::table::{Entry, Table};

pub(crate) const KEY: &str = "targets";
const TARGET_PLACE: &str = "{target}";

const WRITE_TARGETS: &str = "write a glob of folders or files from the top of the checkout, such as targets = \"packages/*\", or a command that prints one target per line, such as targets = { command = [\"ls\", \"packages\"] }";
const WRITE_THE_PLACE: &str = "write \"{target}\" where the target belongs, such as command = [\"npm\", \"test\", \"-w\", \"{target}\"], or take targets out";
const GIVE_IT_TO_THE_SCRIPT: &str = "give it to the script as an argument, such as command = [\"sh\", \"-c\", \"cd \\\"$1\\\" && make test\", \"sh\", \"{target}\"]";
const SHELLS: &[&str] = &["sh", "bash", "dash", "zsh", "ksh", "ash", "fish"];
const ENDS_THE_OPTIONS: &[&str] = &["-", "--"];
const LONG_OPTIONS_WITH_A_VALUE: &[&str] = &["--rcfile", "--init-file"];
const ONLY_IN_A_SCRIPT: &[char] = &[
    ';', '&', '|', '$', '`', '(', ')', '<', '>', '"', '\'', '\\', '{', '}',
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Targets {
    Matching(String),
    PrintedBy(Command),
}

pub(crate) fn read(
    table: &Table<'_>,
    command: Option<&Command>,
    found: &mut Found<'_>,
) -> Option<Targets> {
    let has_a_place = command.map(|command| has_a_place(table, command, found));
    let Some(entry) = table.entry(KEY) else {
        if has_a_place == Some(true) {
            let fix = format!(
                "the command holds {TARGET_PLACE}, so say which there are: {WRITE_TARGETS}"
            );
            table.is_missing(KEY, &fix, found);
        }
        return None;
    };
    if has_a_place == Some(false) {
        found.add(
            entry.at,
            &entry.path,
            format!("the command has no {TARGET_PLACE} to put one of these in"),
            WRITE_THE_PLACE,
        );
    }
    match entry.value {
        DeValue::String(pattern) => matching(entry, pattern, found),
        _ => printed(entry, found),
    }
}

fn has_a_place(table: &Table<'_>, command: &Command, found: &mut Found<'_>) -> bool {
    let (has_one, wrong) = match command {
        Command::Shell(line) => {
            let has_one = line.contains(TARGET_PLACE);
            (has_one, has_one.then_some(IN_A_SCRIPT))
        }
        Command::Words(words) => {
            let mut places = (0..words.len()).filter(|at| words[*at].contains(TARGET_PLACE));
            let has_one = places.clone().next().is_some();
            (has_one, places.find_map(|at| wrong_at(words, at)))
        }
    };
    if let (Some((wrong, fix)), Some(entry)) = (wrong, table.entry(COMMAND)) {
        found.add(entry.at, &entry.path, wrong, fix);
    }
    has_one
}

const IN_A_SCRIPT: (&str, &str) = (
    "{target} inside a script is not one argument: the characters of a name would be read as part of the script",
    GIVE_IT_TO_THE_SCRIPT,
);
const AS_THE_PROGRAM: (&str, &str) = (
    "{target} stands where the program belongs",
    "name the program first, such as command = [\"sh\", \"{target}\"]",
);

fn wrong_at(words: &[String], at: usize) -> Option<(&'static str, &'static str)> {
    let around = words[at].replace(TARGET_PLACE, "");
    let is_code = around.contains(|it: char| it.is_whitespace() || ONLY_IN_A_SCRIPT.contains(&it));
    if is_code || is_the_script_of_a_shell(&words[..at]) {
        Some(IN_A_SCRIPT)
    } else {
        (at == 0).then_some(AS_THE_PROGRAM)
    }
}

fn is_the_script_of_a_shell(before: &[String]) -> bool {
    let is_a_shell = |word: &String| {
        let name = Path::new(word).file_name();
        name.is_some_and(|name| SHELLS.iter().any(|shell| name == *shell))
    };
    let Some(shell) = before.iter().position(is_a_shell) else {
        return false;
    };
    let mut takes_a_script = false;
    let mut words = before[shell + 1..].iter().peekable();
    while let Some(word) = words.next() {
        if ENDS_THE_OPTIONS.contains(&word.as_str()) {
            return takes_a_script && words.next().is_none();
        }
        let is_an_option = |word: &str| word.starts_with(['-', '+']);
        if !is_an_option(word) {
            return false;
        }
        let is_long = word.starts_with("--");
        takes_a_script |= word.starts_with('-') && !is_long && word.contains('c');
        let takes_a_value = match is_long {
            true => LONG_OPTIONS_WITH_A_VALUE.contains(&word.as_str()),
            false => word.contains(['o', 'O']),
        };
        if takes_a_value {
            words.next_if(|value| !is_an_option(value));
        }
    }
    takes_a_script
}

fn matching(entry: &Entry<'_>, pattern: &str, found: &mut Found<'_>) -> Option<Targets> {
    let leaves_the_checkout = pattern
        .split('/')
        .any(|part| matches!(part, "" | "." | ".."));
    let wrong = if pattern.trim().is_empty() {
        Some("this names no folder or file".to_owned())
    } else if leaves_the_checkout {
        Some("this matches no path as git lists it from the top of the checkout, such as packages/api".to_owned())
    } else {
        let glob = GlobBuilder::new(pattern).literal_separator(true).build();
        glob.err()
            .map(|error| format!("this is not a glob, {}", error.kind()))
    };
    if let Some(wrong) = wrong {
        found.add(entry.at, &entry.path, wrong, WRITE_TARGETS);
        return None;
    }
    found.references.target_globs.push(crate::Glob {
        pattern: pattern.to_owned(),
        key: entry.path.clone(),
        line: found.line_at(entry.at),
    });
    Some(Targets::Matching(pattern.to_owned()))
}

fn printed(entry: &Entry<'_>, found: &mut Found<'_>) -> Option<Targets> {
    let Some(table) = entry.table() else {
        found.add(
            entry.at,
            &entry.path,
            "this is neither a glob nor a command",
            WRITE_TARGETS,
        );
        return None;
    };
    table.allow_only(&[COMMAND], found);
    needed(&table, COMMAND, WRITE_TARGETS, found, command_to_run).map(Targets::PrintedBy)
}

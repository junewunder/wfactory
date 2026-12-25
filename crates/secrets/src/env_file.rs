use std::sync::LazyLock;

use regex::Regex;

use crate::assignment::names_a_secret;
use crate::quotes::Quote;
use crate::shape::{Holds, passwords_in_urls, pattern};

pub(crate) const SHORTEST_NAMED_A_SECRET: usize = 6;
const SHORTEST_OTHER: usize = 8;
const ORDINARY_WORDS: [&str; 15] = [
    "changeme",
    "database",
    "develop",
    "development",
    "disabled",
    "enabled",
    "example",
    "localhost",
    "password",
    "postgres",
    "postgresql",
    "production",
    "secret",
    "staging",
    "warning",
];

static ASSIGNED: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?m)^[ \t]*(?:export[ \t]+)?([A-Za-z_][A-Za-z0-9_.-]*)[ \t]*[=:][ \t]*")
});
static COMMENT: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?:^|\s)#.*$"));
static ADDRESS: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^[A-Za-z][A-Za-z0-9+.-]*://[^/?#@]*/?$"));
static PATH: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(?:~|\.{1,2})?/[^+=]*$"));

pub(crate) fn says_something_ordinary(value: &str) -> bool {
    ORDINARY_WORDS.contains(&value.to_ascii_lowercase().as_str())
}

fn is_to_be_hidden(name: &str, value: &str) -> bool {
    if says_something_ordinary(value) {
        return false;
    }
    let chars = value.chars().count();
    if names_a_secret(name) {
        return chars >= SHORTEST_NAMED_A_SECRET;
    }
    chars >= SHORTEST_OTHER
        && value.chars().any(char::is_alphabetic)
        && !ADDRESS.is_match(value)
        && !PATH.is_match(value)
}

fn unescaped(value: &str) -> String {
    let mut read = String::new();
    let mut chars = value.chars();
    while let Some(char) = chars.next() {
        if char != '\\' {
            read.push(char);
            continue;
        }
        match chars.next() {
            Some('n') => read.push('\n'),
            Some('r') => read.push('\r'),
            Some('t') => read.push('\t'),
            Some(escaped) => read.push(escaped),
            None => read.push('\\'),
        }
    }
    read
}

fn readings(text: &str, at: usize) -> (Vec<String>, usize) {
    let rest = &text[at..];
    if let Some(inside) = rest.strip_prefix('\'')
        && let Some(end) = inside.find('\'')
    {
        return (vec![inside[..end].to_owned()], at + end + 2);
    }
    let double = Quote {
        mark: b'"',
        backslashes: 0,
    };
    if rest.starts_with('"')
        && let Some(end) = double.closes(text, at + 1)
    {
        let written = &text[at + 1..end];
        return (vec![unescaped(written), written.to_owned()], end + 1);
    }
    let line = rest.lines().next().unwrap_or_default();
    let without_comment = COMMENT.replace(line, "").trim_end().to_owned();
    (vec![without_comment], at + line.len())
}

pub(crate) fn values_to_hide(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(assigned) = ASSIGNED.captures_at(text, at) {
        let value_at = assigned[0].len() + assigned.get(0).map_or(at, |whole| whole.start());
        let (values, end) = readings(text, value_at);
        for value in values {
            found.extend(
                passwords_in_urls(&value, Holds::MaybeACommand)
                    .map(|password| value[password].to_owned())
                    .filter(|password| {
                        password.chars().count() >= SHORTEST_NAMED_A_SECRET
                            && !says_something_ordinary(password)
                    }),
            );
            if is_to_be_hidden(&assigned[1], &value) {
                found.push(value);
            }
        }
        at = end;
    }
    found
}

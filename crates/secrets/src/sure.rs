use std::collections::BTreeSet;
use std::fmt;
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use crate::env_file::{SHORTEST_NAMED_A_SECRET, says_something_ordinary};
use crate::shape::{Holds, passwords_in_urls, pattern, private_keys_in, tokens_in};
use crate::{assignment, authorization};

const FEWEST_DIFFERENT_IN_A_TOKEN: usize = 8;
const FEWEST_DIFFERENT_IN_A_PASSWORD: usize = 4;
const SHORTEST_RANDOM_RUN: usize = 12;
const LONGEST_LINE_READ_FOR_NAMES: usize = 4096;
const KEYS_THAT_ARE_SECRET: [&str; 9] = [
    "api", "secret", "access", "private", "auth", "encrypt", "signing", "client", "master",
];
const HOSTS_FOR_TRYING: [&str; 6] = [
    "localhost",
    "127.0.0.1",
    "example",
    "example.com",
    "example.org",
    "test",
];

static MAY_NAME_A_SECRET: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)token|key|secret|password|authorization|bearer|://"));
static RUN: LazyLock<Regex> = LazyLock::new(|| pattern(r"[A-Za-z0-9]+"));
static DIGITS: LazyLock<Regex> = LazyLock::new(|| pattern(r"[0-9]+"));
static KEY_LINE: LazyLock<Regex> = LazyLock::new(|| pattern(r"[A-Za-z0-9+/=]{16,}"));
static ONE_WORD: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[A-Za-z0-9+/=_.~!@#%^&*$-]+$"));
static HOST: LazyLock<Regex> = LazyLock::new(|| pattern(r"^@([A-Za-z0-9.-]*)"));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Token,
    PrivateKey,
    PasswordInAUrl,
    AuthorizationHeader,
    AssignedValue,
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Kind::Token => "a token",
            Kind::PrivateKey => "a private key",
            Kind::PasswordInAUrl => "a password in a URL",
            Kind::AuthorizationHeader => "the secret of an authorization header",
            Kind::AssignedValue => "a value given to the name of a secret",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sure {
    pub kind: Kind,
    pub lines_before: usize,
    pub at: Range<usize>,
}

pub fn sure_secrets_in(text: &str) -> Vec<Sure> {
    let mut found: Vec<(Kind, Range<usize>)> = Vec::new();
    let keys = private_keys_in(text)
        .filter(|at| {
            KEY_LINE
                .find_iter(&text[at.clone()])
                .any(|line| different(line.as_str()) >= FEWEST_DIFFERENT_IN_A_TOKEN)
        })
        .map(|at| (Kind::PrivateKey, at));
    let tokens = tokens_in(text)
        .filter(|at| different(&text[at.clone()]) >= FEWEST_DIFFERENT_IN_A_TOKEN)
        .map(|at| (Kind::Token, at));
    for (kind, at) in keys.chain(tokens).chain(in_each_line(text)) {
        let is_told = found
            .iter()
            .any(|(_, told)| at.start < told.end && told.start < at.end);
        if !is_told {
            found.push((kind, at));
        }
    }
    found.sort_by_key(|(_, at)| at.start);
    let mut read_to = 0;
    let mut lines_before = 0;
    found
        .into_iter()
        .map(|(kind, at)| {
            lines_before += text[read_to..at.start].matches('\n').count();
            read_to = at.start;
            Sure {
                kind,
                lines_before,
                at,
            }
        })
        .collect()
}

fn in_each_line(text: &str) -> impl Iterator<Item = (Kind, Range<usize>)> {
    let mut starts_at = 0;
    text.split_inclusive('\n').flat_map(move |line| {
        let from = starts_at;
        starts_at += line.len();
        let line = line.trim_end();
        let is_read = line.len() <= LONGEST_LINE_READ_FOR_NAMES && MAY_NAME_A_SECRET.is_match(line);
        let found = if is_read { in_a_line(line) } else { Vec::new() };
        found
            .into_iter()
            .map(move |(kind, at)| (kind, from + at.start..from + at.end))
    })
}

fn in_a_line(line: &str) -> Vec<(Kind, Range<usize>)> {
    let in_urls = passwords_in_urls(line, Holds::MaybeACommand)
        .filter(|at| is_a_real_password(line, at))
        .map(|at| (Kind::PasswordInAUrl, at));
    let in_headers = authorization::secrets_in(line)
        .into_iter()
        .filter(|at| holds_a_random_run(&line[at.clone()]))
        .map(|at| (Kind::AuthorizationHeader, at));
    let assigned = assignment::named_in(line)
        .into_iter()
        .filter(|named| is_named_for_a_secret(&line[named.name.clone()]))
        .map(|named| named.value)
        .filter(|at| {
            let value = line[at.clone()].trim_matches(['"', '\'', '`', '\\', ',', ';']);
            ONE_WORD.is_match(value) && holds_a_random_run(value)
        })
        .map(|at| (Kind::AssignedValue, at));
    in_urls.chain(in_headers).chain(assigned).collect()
}

fn different(text: &str) -> usize {
    text.chars().collect::<BTreeSet<char>>().len()
}

fn holds_a_random_run(text: &str) -> bool {
    RUN.find_iter(text).any(|run| {
        let run = run.as_str();
        run.len() >= SHORTEST_RANDOM_RUN
            && run.bytes().any(|byte| byte.is_ascii_alphabetic())
            && DIGITS.find_iter(run).nth(1).is_some()
            && different(run) >= FEWEST_DIFFERENT_IN_A_TOKEN
    })
}

fn is_named_for_a_secret(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    !name.ends_with("key") || KEYS_THAT_ARE_SECRET.iter().any(|kind| name.contains(kind))
}

fn is_a_real_password(line: &str, at: &Range<usize>) -> bool {
    let password = &line[at.clone()];
    let host = HOST
        .captures(&line[at.end..])
        .map_or_else(String::new, |host| host[1].to_ascii_lowercase());
    let is_for_trying = HOSTS_FOR_TRYING.iter().any(|known| {
        host.strip_suffix(known)
            .is_some_and(|before| before.is_empty() || before.ends_with('.'))
    });
    !is_for_trying
        && password.chars().count() >= SHORTEST_NAMED_A_SECRET
        && different(password) >= FEWEST_DIFFERENT_IN_A_PASSWORD
        && !says_something_ordinary(password)
}

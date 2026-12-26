use std::collections::BTreeSet;

use toml::de::{DeTable, DeValue, Error};

use crate::open_value::{self, Entries};
use crate::{check, guard, job, ready, runs, setup, tool};

const ENDS_THE_FILE_FOR_TOML: &[&str] = &[
    "key with no value",
    "missing value for key",
    "unclosed table",
    "unclosed array table",
];
const OF_AN_OPEN_VALUE: &[&str] = &[
    "unclosed array",
    "unclosed inline table",
    "invalid multi-line",
];
const OF_AN_EMPTY_NAME: &str = "unquoted keys cannot be empty";
const OF_A_KEY_IN_LONG_TEXT: &str = "keys cannot be multi-line";
const NAMED_TABLES: [&str; 3] = [check::KEY, job::KEY, tool::KEY];
const GUARD_HEADER: &str = "[[guard]]";
const LIST_END: &str = "]";

pub(crate) enum Part {
    Tool(String),
    GuardOn(usize),
}

pub(crate) struct Unreadable {
    pub(crate) line: usize,
    pub(crate) wrong: String,
}

pub(crate) struct Endless {
    pub(crate) line: usize,
    pub(crate) end: String,
}

pub(crate) struct Mended {
    pub(crate) text: String,
    pub(crate) entries: Entries,
    pub(crate) unreadable: Vec<Unreadable>,
    pub(crate) endless: Vec<Endless>,
}

impl Mended {
    pub(crate) fn new(text: &str) -> Mended {
        let mut mended = Mended {
            text: text.to_owned(),
            entries: Entries::of(text),
            unreadable: Vec::new(),
            endless: Vec::new(),
        };
        let mut emptied = BTreeSet::new();
        loop {
            let (_, errors) = DeTable::parse_recoverable(&mended.text);
            if !mended.mend_first(&errors, &mut emptied) && !mended.end_a_value(&errors) {
                return mended;
            }
        }
    }

    fn mend_first(&mut self, errors: &[Error], emptied: &mut BTreeSet<usize>) -> bool {
        let stops = errors.iter().filter(|error| {
            ends_the_file(error.message())
                || self.is_in_a_broken_header(error)
                || self.is_a_key_over_many_lines(error)
        });
        let first = stops
            .map(|error| (self.line_of(error), error.message()))
            .filter(|(line, _)| !emptied.contains(line))
            .min_by_key(|(line, _)| *line);
        if let Some((line, wrong)) = first {
            self.mend(line, wrong, emptied);
        }
        first.is_some()
    }

    fn mend(&mut self, line: usize, wrong: &str, emptied: &mut BTreeSet<usize>) {
        let is_mended_before = self.unreadable.iter().any(|before| before.line == line);
        let opens_text = wrong.starts_with(OF_A_KEY_IN_LONG_TEXT);
        let as_entry = |written| (!opens_text).then(|| entry(written)).flatten();
        let instead = (!is_mended_before)
            .then(|| self.line(line))
            .and_then(|written| header(written, line).or_else(|| as_entry(written)));
        if !is_mended_before {
            self.unreadable.push(Unreadable {
                line,
                wrong: wrong.to_owned(),
            });
        }
        if instead.is_none() {
            emptied.insert(line);
        }
        self.write(line, &instead.unwrap_or_default());
    }

    fn end_a_value(&mut self, errors: &[Error]) -> bool {
        let is_open = errors.iter().any(|error| {
            let mut open = OF_AN_OPEN_VALUE.iter();
            open.any(|open| error.message().starts_with(open))
        });
        let end = self.entries.missing_end.clone();
        let last = self.text.lines().count();
        let line = self.entries.line_of(last);
        if !is_open || end.is_empty() || self.endless.iter().any(|before| before.line == line) {
            return false;
        }
        let mut below = line + 1..=last;
        let next = below.find(|below| starts_anew(self.line(*below), end == LIST_END));
        let ends_on = next.map_or(last, |next| next - 1);
        let written = self.line(ends_on);
        let is_text = end.starts_with(['"', '\'']);
        let written = if is_text {
            written
        } else {
            open_value::without_comment(written)
        };
        let open_text = if is_text {
            ""
        } else {
            open_value::open_text(written)
        };
        let ended = format!("{written}{open_text}{end}");
        self.write(ends_on, &ended);
        self.endless.push(Endless { line, end });
        true
    }

    fn write(&mut self, line: usize, instead: &str) {
        let lines = self.text.lines().enumerate();
        self.text = lines
            .flat_map(|(index, written)| {
                let written = if index + 1 == line { instead } else { written };
                [written, "\n"]
            })
            .collect();
        self.entries = Entries::of(&self.text);
    }

    pub(crate) fn line(&self, line: usize) -> &str {
        nth_line(&self.text, line)
    }

    fn line_of(&self, error: &Error) -> usize {
        self.line_at(error.span().map_or(0, |span| span.start))
    }

    pub(crate) fn line_at(&self, at: usize) -> usize {
        line_at(&self.text, at)
    }

    pub(crate) fn part_on(&self, line: usize) -> Option<Part> {
        let header = self.header_above(self.entries.line_of(line));
        if guard_header(self.line(header)).is_some() {
            let mut above = self.entries.headers.range(..=header).rev();
            let starts = |line: &&usize| guard_header(self.line(**line)) == Some(StartsOne(true));
            return above.find(starts).copied().map(Part::GuardOn);
        }
        self.tool_on(line).map(Part::Tool)
    }

    fn tool_on(&self, line: usize) -> Option<String> {
        let entry = self.entries.line_of(line);
        let header = self.header_above(entry);
        let mut path = self.line(header).to_owned();
        if entry != header {
            let key = self.line(entry).split('=').next().unwrap_or_default();
            path.push_str(&format!("\n{key} = 0"));
        }
        let (root, _) = DeTable::parse_recoverable(&path);
        let tools = root.get_ref().get(tool::KEY)?.get_ref().as_table()?;
        tools.keys().next().map(|name| name.get_ref().to_string())
    }

    pub(crate) fn may_hide_a_table(&self, line: usize) -> bool {
        let entry = self.entries.line_of(line);
        let mut below = entry + 1..=self.text.lines().count();
        below.any(|below| {
            let written = format!("[{}", self.line(below).trim_start_matches('['));
            self.entries.line_of(below) == entry
                && self.line(below).starts_with('[')
                && (self.line(below).starts_with(GUARD_HEADER)
                    || header_starts().any(|start| written.starts_with(&start)))
        })
    }

    fn is_in_a_broken_header(&self, error: &Error) -> bool {
        let is_nameless = error.message().starts_with(OF_AN_EMPTY_NAME);
        let line = self.line_of(error);
        let has_junk_before = || header_start(self.line(line)).is_some_and(|start| start > 0);
        if self.is_header(line) {
            is_nameless
        } else {
            self.entries.line_of(line) == line && has_junk_before()
        }
    }

    fn is_a_key_over_many_lines(&self, error: &Error) -> bool {
        let Some(key) = error.span() else {
            return false;
        };
        let line = self.line_at(key.start);
        let before = self.text.get(..key.start).unwrap_or_default();
        let is_in_a_value = self.entries.line_of(line) != line
            || before.rsplit('\n').next().unwrap_or_default().contains('=');
        error.message().starts_with(OF_A_KEY_IN_LONG_TEXT)
            && line != self.line_at(key.end)
            && !is_in_a_value
    }

    pub(crate) fn is_header(&self, line: usize) -> bool {
        self.entries.headers.contains(&line)
    }

    pub(crate) fn header_above(&self, line: usize) -> usize {
        let above = self.entries.headers.range(..=line).next_back();
        above.copied().unwrap_or(0)
    }
}

#[derive(PartialEq, Eq)]
struct StartsOne(bool);

fn guard_header(written: &str) -> Option<StartsOne> {
    if !written.starts_with('[') {
        return None;
    }
    let (root, _) = DeTable::parse_recoverable(written);
    let starts_one = match root.get_ref().get(guard::KEY)?.get_ref() {
        DeValue::Table(of_one) => of_one.is_empty(),
        guards => guards.is_array(),
    };
    Some(StartsOne(starts_one))
}

fn ends_the_file(wrong: &str) -> bool {
    let mut ends = ENDS_THE_FILE_FOR_TOML.iter();
    ends.any(|end| wrong.starts_with(end))
}

pub(crate) fn line_at(text: &str, at: usize) -> usize {
    let before = text.get(..at).unwrap_or(text);
    let last = text.lines().count().max(1);
    (before.matches('\n').count() + 1).min(last)
}

pub(crate) fn nth_line(text: &str, line: usize) -> &str {
    let index = line.checked_sub(1);
    index
        .and_then(|index| text.lines().nth(index))
        .unwrap_or_default()
        .trim()
}

fn header_starts() -> impl Iterator<Item = String> {
    let named = NAMED_TABLES.map(|kind| format!("[{kind}."));
    let of_all_checks = [format!("[{}]", ready::KEY), format!("[{}=", ready::KEY)];
    named.into_iter().chain(of_all_checks)
}

fn header_start(written: &str) -> Option<usize> {
    let written = open_value::without_comment(written);
    let starts = header_starts().filter_map(|start| written.find(&start));
    let start = starts.min();
    start.filter(|start| !written[..*start].trim_start_matches('=').contains('='))
}

fn header(written: &str, line: usize) -> Option<String> {
    let written = open_value::without_comment(written);
    let written = &written[header_start(written).unwrap_or(0)..];
    let is_in_a_name = |it: char| is_in_a_bare_key(it) || it == '.' || it == ' ';
    let is_an_entry = |name: &str| split_key(name).is_some_and(|(_, rest)| rest.starts_with('='));
    let lacks_its_start = written
        .split_once(']')
        .is_some_and(|(name, _)| !name.is_empty() && name.chars().all(is_in_a_name));
    if (header_start(written) != Some(0) && is_an_entry(written.trim_start_matches('[')))
        || (lacks_its_start && written.contains('='))
        || !(lacks_its_start || written.starts_with('['))
    {
        return None;
    }
    let name = written.trim_matches(['[', ']', ' ', '\t']);
    if name == guard::KEY {
        return Some(GUARD_HEADER.to_owned());
    }
    let in_quotes = name
        .split_once('.')
        .filter(|(_, name)| name.chars().all(|it| is_in_a_bare_key(it) || it == ' '))
        .map(|(kind, name)| format!("[{kind}.\"{name}\"]"));
    let first_word = name.split([' ', '\t', ']', '=']).next().unwrap_or_default();
    let read_as = [
        Some(format!("[{name}]")),
        in_quotes,
        Some(format!("[{first_word}]")),
    ];
    let mut read_as = read_as.into_iter().flatten();
    let named = read_as.find(|header| names_a_table_of_the_file(header));
    Some(named.unwrap_or_else(|| format!("[unnamed-{line}]")))
}

fn names_a_table_of_the_file(header: &str) -> bool {
    let (root, errors) = DeTable::parse_recoverable(header);
    let is_named = |kind: &str| {
        let tables = root.get_ref().get(kind).map(|table| table.get_ref());
        tables
            .and_then(DeValue::as_table)
            .is_some_and(|tables| tables.keys().any(|name| !name.get_ref().is_empty()))
    };
    let is_whole = !errors.iter().any(|error| ends_the_file(error.message()));
    let is_of_all_checks = || {
        let ready = root.get_ref().get(ready::KEY);
        ready.is_some_and(|ready| ready.get_ref().as_table().is_some())
    };
    is_whole && (NAMED_TABLES.into_iter().any(is_named) || is_of_all_checks())
}

fn entry(written: &str) -> Option<String> {
    let (key, rest) = split_key(open_value::without_comment(written))?;
    let is_in_no_key = |it: char| it.is_whitespace() || it == '"' || it == '\'';
    let after_a_broken_key = rest
        .split_once('=')
        .filter(|(key, _)| !key.trim_end().contains(is_in_no_key))
        .map(|(_, value)| value);
    let value = rest.strip_prefix(':').or(after_a_broken_key);
    let value = value.unwrap_or(rest).trim_start();
    (!value.is_empty()).then(|| format!("{key} = {value}"))
}

fn split_key(written: &str) -> Option<(&str, &str)> {
    let end = if let Some(quoted) = written.strip_prefix('"') {
        quoted.find('"')? + 2
    } else {
        let past = written.find(|it: char| !(is_in_a_bare_key(it) || it == '.'));
        past.unwrap_or(written.len())
    };
    let (key, rest) = written.split_at(end);
    (!key.is_empty()).then(|| (key, rest.trim_start()))
}

fn starts_anew(written: &str, is_in_a_list: bool) -> bool {
    let starts_a_table = written.strip_prefix('[').is_some_and(|name| {
        let kind = split_key(name.trim_start_matches(['[', ' '])).map(|(name, _)| name);
        let kind = kind.and_then(|name| name.split('.').next());
        let is_known = |kind| {
            [guard::KEY, ready::KEY, setup::KEY].contains(&kind) || NAMED_TABLES.contains(&kind)
        };
        is_in_a_list || kind.is_some_and(is_known)
    });
    let starts_an_entry = split_key(written).is_some_and(|(key, rest)| {
        let mut known = [runs::KEYS, check::OWN_KEYS, ready::KEYS].into_iter();
        let is_known = known.any(|keys| keys.contains(&key));
        (rest.starts_with('=') && (is_in_a_list || is_known)) || (rest.starts_with(':') && is_known)
    });
    starts_a_table || starts_an_entry
}

fn is_in_a_bare_key(it: char) -> bool {
    it.is_alphanumeric() || it == '-' || it == '_'
}

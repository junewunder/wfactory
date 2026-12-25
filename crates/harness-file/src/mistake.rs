use std::collections::BTreeSet;

use crate::open_value;

pub const FILE: &str = "wf.toml";
const GIVEN_TWICE: &str = "duplicate key";
const OF_AN_OPEN_LIST: [&str; 3] = [
    "missing comma between array elements",
    "in array",
    "unclosed array",
];
const AS_TOML: &str = "write each line as key = value, with text in \"quotes\" and a list in [\"square\", \"brackets\"]";
const AS_HEADER: &str = "write [check.NAME] or [job.NAME] on a line of its own";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{FILE}:{line}: {}{wrong}; {fix}", before_the_rest(.key))]
pub struct Mistake {
    pub line: usize,
    pub key: String,
    pub wrong: String,
    pub fix: String,
}

fn before_the_rest(key: &str) -> String {
    if key.is_empty() {
        String::new()
    } else {
        format!("{key}: ")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{}", one_on_each_line(.0))]
pub struct Mistakes(pub Vec<Mistake>);

fn one_on_each_line(mistakes: &[Mistake]) -> String {
    let lines = mistakes.iter().map(Mistake::to_string);
    lines.collect::<Vec<_>>().join("\n")
}

pub(crate) struct Found<'t> {
    text: &'t str,
    mistakes: Vec<Mistake>,
    entry_lines: Vec<usize>,
    unreadable: BTreeSet<usize>,
    may_lack_what_was_written: bool,
    has_unreadable_header: bool,
}

impl<'t> Found<'t> {
    pub(crate) fn new(text: &'t str, unreadable: &[toml::de::Error]) -> Found<'t> {
        let mut found = Found {
            text,
            mistakes: Vec::new(),
            entry_lines: open_value::entry_lines(text),
            unreadable: BTreeSet::new(),
            may_lack_what_was_written: false,
            has_unreadable_header: false,
        };
        let mut second_copy = None;
        let mut has_open_list = false;
        for error in unreadable {
            let at = error.span().map_or(0, |span| span.start);
            let line = found.line_at(at);
            let is_new = found.unreadable.insert(line);
            let is_given_twice = error.message() == GIVEN_TWICE;
            found.may_lack_what_was_written |= !is_given_twice;
            let header = found.header_above(line);
            found.has_unreadable_header |= !is_given_twice && header == line;
            if !is_new || has_open_list || (is_given_twice && second_copy == Some(header)) {
                continue;
            }
            let entry = found.entry_line(line);
            let (line, entry, wrong, fix) = if is_given_twice {
                if header == line {
                    second_copy = Some(line);
                }
                (line, entry, "this is given twice", "keep one of the two")
            } else if let Some(opened) = found.open_list(error.message(), at, line) {
                has_open_list = true;
                (opened, opened, "this list has no end", "close it with ]")
            } else if header == line {
                (line, entry, error.message(), AS_HEADER)
            } else {
                (line, entry, error.message(), AS_TOML)
            };
            found.mistakes.push(Mistake {
                line,
                key: found.key_on(entry),
                wrong: wrong.replace('\n', ", "),
                fix: fix.to_owned(),
            });
        }
        found
    }

    pub(crate) fn has_unreadable_header(&self) -> bool {
        self.has_unreadable_header
    }

    fn line(&self, line: usize) -> &'t str {
        let index = line.checked_sub(1);
        index
            .and_then(|index| self.text.lines().nth(index))
            .unwrap_or_default()
            .trim()
    }

    fn entry_line(&self, line: usize) -> usize {
        let index = line.checked_sub(1);
        let entry = index.and_then(|index| self.entry_lines.get(index));
        entry.copied().unwrap_or(line)
    }

    fn is_header(&self, line: usize) -> bool {
        let written = self.line(line).split('#').next().unwrap_or_default();
        let lacks_its_start = written.contains(']') && !written.contains(['[', '=']);
        self.entry_line(line) == line && (written.starts_with('[') || lacks_its_start)
    }

    fn header_above(&self, line: usize) -> usize {
        let mut above = (1..=line).rev();
        above.find(|line| self.is_header(*line)).unwrap_or(0)
    }

    fn keys_written_on(&self, line: usize) -> Vec<&'t str> {
        let written = self.line(line);
        let mut before_equals: Vec<&str> = written.split('=').collect();
        before_equals.pop();
        if self.unreadable.contains(&line) {
            before_equals.extend(written.split([' ', '\t', '=', ':', '#']).next());
        } else {
            before_equals.truncate(1);
        }
        let is_in_no_key = |it: char| !(it.is_alphanumeric() || it == '-' || it == '_');
        let keys = before_equals.iter().filter_map(|before| {
            let mut words = before.rsplit(is_in_no_key);
            words.find(|word| !word.is_empty())
        });
        keys.collect()
    }

    fn lost_a_key(&self, table_at: usize, is_key: impl Fn(&str) -> bool) -> bool {
        let first = self.line_at(table_at);
        let is_own_header = |line: usize| line == first && table_at > 0;
        let mut lines = (first..=self.entry_lines.len())
            .take_while(|line| is_own_header(*line) || !self.is_header(*line));
        self.may_lack_what_was_written
            && lines.any(|line| self.keys_written_on(line).into_iter().any(&is_key))
    }

    fn open_list(&self, message: &str, at: usize, line: usize) -> Option<usize> {
        if !OF_AN_OPEN_LIST.iter().any(|said| message.contains(said)) {
            return None;
        }
        let rest = self.text.get(at..)?;
        let starts_an_item = rest.starts_with(['"', '\'']);
        let is_past_the_list = self.line(line).starts_with('[') || self.line(line).contains('=');
        let nearest = if rest.trim().is_empty() {
            line
        } else if is_past_the_list && !starts_an_item {
            line - 1
        } else {
            return None;
        };
        let mut above = (1..=nearest).rev();
        let nearest_entry = above.find(|line| self.line(*line).contains('='))?;
        let (_, value) = self.line(nearest_entry).split_once('=')?;
        value.trim_start().starts_with('[').then_some(nearest_entry)
    }

    fn key_on(&self, line: usize) -> String {
        let written = self.line(line);
        let header = self.header_above(line);
        let table = self.line(header).trim_start_matches('[');
        let table = table.split([']', '#']).next().unwrap_or_default().trim();
        let key = written.split(['=', ':', '#']).next().unwrap_or_default();
        let key = if written.contains('=') {
            key
        } else {
            key.split_whitespace().next().unwrap_or_default()
        };
        if header == line || key.is_empty() {
            table.to_owned()
        } else if table.is_empty() {
            key.trim().to_owned()
        } else {
            format!("{table}.{}", key.trim())
        }
    }

    pub(crate) fn line_at(&self, at: usize) -> usize {
        let before = self.text.get(..at).unwrap_or(self.text);
        let last = self.text.lines().count().max(1);
        (before.matches('\n').count() + 1).min(last)
    }

    pub(crate) fn mistake(
        &self,
        at: usize,
        key: &str,
        wrong: impl Into<String>,
        fix: impl Into<String>,
    ) -> Mistake {
        Mistake {
            line: self.line_at(at),
            key: key.to_owned(),
            wrong: wrong.into(),
            fix: fix.into(),
        }
    }

    pub(crate) fn add(
        &mut self,
        at: usize,
        key: &str,
        wrong: impl Into<String>,
        fix: impl Into<String>,
    ) {
        let mistake = self.mistake(at, key, wrong, fix);
        if !self.unreadable.contains(&mistake.line) {
            self.mistakes.push(mistake);
        }
    }

    pub(crate) fn add_missing(
        &mut self,
        table_at: usize,
        key: &str,
        fix: &str,
        is_key: impl Fn(&str) -> bool,
    ) {
        if !self.lost_a_key(table_at, is_key) {
            let missing = self.mistake(table_at, key, "this is missing", fix);
            self.mistakes.push(missing);
        }
    }

    pub(crate) fn or<T>(mut self, read: T) -> Result<T, Mistakes> {
        if self.mistakes.is_empty() {
            return Ok(read);
        }
        self.mistakes.sort_by_key(|mistake| mistake.line);
        Err(Mistakes(self.mistakes))
    }
}

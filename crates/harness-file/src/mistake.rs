use std::collections::BTreeSet;

pub const FILE: &str = "wf.toml";
const GIVEN_TWICE: &str = "duplicate key";
const OF_AN_OPEN_LIST: [&str; 3] = [
    "missing comma between array elements",
    "in array",
    "unclosed array",
];
const AS_TOML: &str = "write each line as key = value, with text in \"quotes\" and a list in [\"square\", \"brackets\"]";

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
    unreadable: BTreeSet<usize>,
    may_lack_what_was_written: bool,
}

impl<'t> Found<'t> {
    pub(crate) fn new(text: &'t str, unreadable: &[toml::de::Error]) -> Found<'t> {
        let mut found = Found {
            text,
            mistakes: Vec::new(),
            unreadable: BTreeSet::new(),
            may_lack_what_was_written: false,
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
            if !is_new || has_open_list || (is_given_twice && second_copy == Some(header)) {
                continue;
            }
            let (line, wrong, fix) = if is_given_twice {
                if header == line {
                    second_copy = Some(line);
                }
                (line, "this is given twice", "keep one of the two")
            } else if let Some(opened) = found.open_list(error.message(), at, line) {
                has_open_list = true;
                (opened, "this list has no end", "close it with ]")
            } else {
                (line, error.message(), AS_TOML)
            };
            found.mistakes.push(Mistake {
                line,
                key: found.key_on(line),
                wrong: wrong.replace('\n', ", "),
                fix: fix.to_owned(),
            });
        }
        found
    }

    pub(crate) fn has_unreadable_header(&self) -> bool {
        self.unreadable
            .iter()
            .any(|line| self.may_lack_what_was_written && self.header_above(*line) == *line)
    }

    fn line(&self, line: usize) -> &'t str {
        let index = line.checked_sub(1);
        index
            .and_then(|index| self.text.lines().nth(index))
            .unwrap_or_default()
            .trim()
    }

    fn header_above(&self, line: usize) -> usize {
        let mut above = (1..=line).rev();
        above
            .find(|line| self.line(*line).starts_with('['))
            .unwrap_or(0)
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
        let table = self.line(header).split('#').next().unwrap_or_default();
        let table = table.trim_matches(|it: char| it.is_whitespace() || it == '[' || it == ']');
        let key = written.split(['=', ':', '#']).next().unwrap_or_default();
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

    pub(crate) fn add_missing(&mut self, at: usize, key: &str, fix: &str) {
        if !self.may_lack_what_was_written {
            self.add(at, key, "this is missing", fix);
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

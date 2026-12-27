use std::collections::BTreeSet;

use crate::mended::{self, Mended, Part};
use crate::open_value;
use crate::tool::ToolMistake;

pub const FILE: &str = "wf.toml";
const GIVEN_TWICE: &str = "duplicate key";
const AS_TOML: &str = "write each line as key = value, with text in \"quotes\" and a list in [\"square\", \"brackets\"]";
const AS_HEADER: &str =
    "write [check.NAME], [job.NAME], [tool.NAME], [ready] or [[guard]] on a line of its own";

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
    pub(crate) references: crate::References,
    text: &'t str,
    mended: &'t Mended,
    mistakes: Vec<Mistake>,
    unreadable: BTreeSet<usize>,
}

#[derive(Default)]
pub(crate) struct Apart {
    pub(crate) tools: Vec<ToolMistake>,
    pub(crate) guards: Vec<Mistake>,
    pub(crate) guards_on: BTreeSet<usize>,
}

impl<'t> Found<'t> {
    pub(crate) fn new(
        text: &'t str,
        mended: &'t Mended,
        unreadable: &[toml::de::Error],
    ) -> Found<'t> {
        let mut found = Found {
            references: crate::References::default(),
            text,
            mended,
            mistakes: Vec::new(),
            unreadable: BTreeSet::new(),
        };
        for unreadable in &mended.unreadable {
            found.add_unreadable(unreadable.line, &unreadable.wrong);
        }
        let mut second_copy = None;
        for error in unreadable {
            let line = found.line_at(error.span().map_or(0, |span| span.start));
            if error.message() != GIVEN_TWICE {
                found.add_unreadable(line, error.message());
                continue;
            }
            let header = mended.header_above(line);
            let is_in_second_copy = second_copy == Some(header);
            if header == line {
                second_copy = Some(line);
            }
            if found.unreadable.insert(line) && !is_in_second_copy {
                found.push(line, line, "this is given twice", "keep one of the two");
            }
        }
        for endless in &mended.endless {
            let is_new = found.unreadable.insert(endless.line);
            let is_read_as_an_entry = mended
                .unreadable
                .iter()
                .any(|unreadable| unreadable.line == endless.line);
            if is_new || !is_read_as_an_entry {
                let wrong = match endless.end.chars().next() {
                    Some(']') => "this list has no end",
                    Some('}') => "this table has no end",
                    _ => "this text has no end",
                };
                let fix = format!("close it with {}", endless.end);
                found.push(endless.line, endless.line, wrong, &fix);
            }
        }
        found
    }

    fn add_unreadable(&mut self, line: usize, wrong: &str) {
        let fix = if self.mended.is_header(line) {
            AS_HEADER
        } else {
            AS_TOML
        };
        if self.unreadable.insert(line) {
            let entry = self.mended.entries.line_of(line);
            self.push(line, entry, &wrong.replace('\n', ", "), fix);
        }
    }

    fn push(&mut self, line: usize, entry: usize, wrong: &str, fix: &str) {
        self.mistakes.push(Mistake {
            line,
            key: self.key_on(entry),
            wrong: wrong.to_owned(),
            fix: fix.to_owned(),
        });
    }

    fn line(&self, line: usize) -> &'t str {
        mended::nth_line(self.text, line)
    }

    fn keys_written_on(&self, line: usize) -> Vec<&'t str> {
        let written = open_value::without_comment(self.line(line));
        let mut before_equals: Vec<&str> = written.split('=').collect();
        before_equals.pop();
        if !self.unreadable.contains(&line) {
            before_equals.truncate(1);
        } else if !self.mended.is_header(line) {
            before_equals.extend(written.split([' ', '\t', '=', ':']).next());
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
        let mut lines = (first..=self.text.lines().count())
            .take_while(|line| is_own_header(*line) || !self.mended.is_header(*line));
        !self.unreadable.is_empty()
            && lines.any(|line| self.keys_written_on(line).into_iter().any(&is_key))
    }

    fn key_on(&self, line: usize) -> String {
        let written = self.line(line);
        let header = self.mended.header_above(line);
        let table = self
            .line(header)
            .trim_start_matches(['[', ']', '{', '}', '=', ':', '-', ' ']);
        let table = table
            .split([']', '#', '='])
            .next()
            .unwrap_or_default()
            .trim();
        let key = written.split(['=', ':', '#']).next().unwrap_or_default();
        let key = if written.contains('=') {
            key
        } else {
            key.split_whitespace().next().unwrap_or_default()
        };
        if header == line || !key.contains(char::is_alphanumeric) {
            table.to_owned()
        } else if table.is_empty() {
            key.trim().to_owned()
        } else {
            format!("{table}.{}", key.trim())
        }
    }

    pub(crate) fn lost_a_header(&self) -> bool {
        let mut unreadable = self.unreadable.iter();
        unreadable.any(|line| self.mended.is_header(*line) && self.mended.part_on(*line).is_none())
    }

    pub(crate) fn line_at(&self, at: usize) -> usize {
        self.mended.line_at(at)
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

    pub(crate) fn only_in_tools_and_guards(mut self) -> Result<Apart, Mistakes> {
        self.mistakes.sort_by_key(|mistake| mistake.line);
        let mut apart = Apart::default();
        for mistake in &self.mistakes {
            match self.part_of(mistake) {
                Some(Part::Tool(tool)) => apart.tools.push(ToolMistake {
                    tool,
                    mistake: mistake.clone(),
                }),
                Some(Part::GuardOn(line)) => {
                    apart.guards.push(mistake.clone());
                    apart.guards_on.insert(line);
                }
                None => return Err(Mistakes(self.mistakes)),
            }
        }
        Ok(apart)
    }

    fn part_of(&self, mistake: &Mistake) -> Option<Part> {
        let is_unreadable = self.unreadable.contains(&mistake.line);
        if is_unreadable && self.mended.may_hide_a_table(mistake.line) {
            return None;
        }
        self.mended.part_on(mistake.line)
    }
}

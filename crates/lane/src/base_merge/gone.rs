use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Serialize;

use crate::git::{Git, ToolError, failed};

const SHORTEST_NAME: usize = 3;
const NONE_FOUND: i32 = 1;
const DECLARES: [&str; 18] = [
    "class",
    "const",
    "def",
    "enum",
    "fn",
    "fun",
    "func",
    "function",
    "interface",
    "macro_rules",
    "mod",
    "module",
    "proc",
    "static",
    "struct",
    "sub",
    "trait",
    "type",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Base,
    Branch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GoneName {
    pub name: String,
    pub taken_out_by: Side,
    pub was_in: String,
}

pub(super) struct Parted<'a> {
    pub git: &'a Git<'a>,
    pub root: &'a Path,
    pub from: &'a str,
    pub branch: &'a str,
    pub base: &'a str,
}

#[derive(Default)]
struct Changes {
    removed: BTreeMap<String, String>,
    declarations_removed: BTreeMap<String, String>,
    added: BTreeMap<String, BTreeSet<String>>,
    declarations_added: BTreeSet<String>,
}

fn words(line: &str) -> impl Iterator<Item = &str> {
    line.split(|c: char| !(c == '_' || c.is_alphanumeric()))
        .filter(|word| !word.is_empty())
}

fn is_a_name(word: &str) -> bool {
    word.chars().count() >= SHORTEST_NAME && !word.starts_with(|c: char| c.is_ascii_digit())
}

fn names(line: &str) -> impl Iterator<Item = &str> {
    words(line).filter(|word| is_a_name(word))
}

fn declared(line: &str) -> impl Iterator<Item = &str> {
    words(line)
        .zip(words(line).skip(1))
        .filter(|(before, name)| DECLARES.contains(before) && is_a_name(name))
        .map(|(_, name)| name)
}

fn lines_of(range: &str) -> usize {
    range
        .split_once(',')
        .map_or(Some(1), |(_, count)| count.parse().ok())
        .unwrap_or(0)
}

fn hunk(line: &str) -> Option<(usize, usize)> {
    let mut ranges = line.strip_prefix("@@ -")?.split(' ');
    let removed = lines_of(ranges.next()?);
    let added = lines_of(ranges.next()?.strip_prefix('+')?);
    Some((removed, added))
}

impl Changes {
    fn read(diff: &str, skips: &dyn Fn(&str) -> bool) -> Changes {
        let mut changes = Changes::default();
        let (mut old, mut new) = (String::new(), String::new());
        let (mut removed, mut added) = (0, 0);
        for line in diff.split('\n') {
            if removed > 0
                && let Some(text) = line.strip_prefix('-')
            {
                removed -= 1;
                if !skips(&old) {
                    changes.takes_out(&old, text);
                }
            } else if added > 0
                && let Some(text) = line.strip_prefix('+')
            {
                added -= 1;
                if !skips(&new) {
                    changes.puts_in(&new, text);
                }
            } else if let Some(path) = line.strip_prefix("--- a/") {
                path.trim_end_matches('\t').clone_into(&mut old);
            } else if let Some(path) = line.strip_prefix("+++ b/") {
                path.trim_end_matches('\t').clone_into(&mut new);
            } else if let Some(counts) = hunk(line) {
                (removed, added) = counts;
            }
        }
        changes
    }

    fn takes_out(&mut self, file: &str, line: &str) {
        let first = |map: &mut BTreeMap<String, String>, name: &str| {
            map.entry(name.to_owned())
                .or_insert_with(|| file.to_owned());
        };
        names(line).for_each(|name| first(&mut self.removed, name));
        declared(line).for_each(|name| first(&mut self.declarations_removed, name));
    }

    fn puts_in(&mut self, file: &str, line: &str) {
        for name in names(line) {
            let files = self.added.entry(name.to_owned()).or_default();
            files.insert(file.to_owned());
        }
        self.declarations_added
            .extend(declared(line).map(str::to_owned));
    }

    fn may_have_taken_out(&self, name: &str) -> bool {
        let declared_no_more =
            self.declarations_removed.contains_key(name) && !self.declarations_added.contains(name);
        self.removed.contains_key(name) && (declared_no_more || !self.added.contains_key(name))
    }
}

impl Parted<'_> {
    fn changes_by(&self, side: &str, skips: &dyn Fn(&str) -> bool) -> Result<Changes, ToolError> {
        let args = [
            "-c",
            "core.quotePath=false",
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--find-renames",
            "--unified=0",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            self.from,
            side,
        ];
        Ok(Changes::read(&self.git.run(self.root, &args)?, skips))
    }

    fn still_there(
        &self,
        names: &[&str],
        side: &str,
        changes: &Changes,
    ) -> Result<BTreeSet<String>, ToolError> {
        let mut args = vec![
            "grep",
            "-h",
            "-I",
            "-w",
            "-F",
            "--no-color",
            "--no-line-number",
            "--no-column",
        ];
        args.extend(names.iter().flat_map(|name| ["-e", name]));
        args.push(side);
        let ran = self.git.ran(self.root, &args)?;
        if !matches!(ran.code, Some(0 | NONE_FOUND)) {
            return Err(failed(self.root, &args, &ran));
        }
        let mut mentioned = BTreeSet::new();
        let mut declares = BTreeSet::new();
        for line in ran.stdout.lines() {
            mentioned.extend(self::names(line));
            declares.extend(declared(line));
        }
        Ok(names
            .iter()
            .filter(|name| {
                if changes.declarations_removed.contains_key(**name) {
                    declares.contains(**name)
                } else {
                    mentioned.contains(**name)
                }
            })
            .map(|name| (*name).to_owned())
            .collect())
    }

    pub fn names_gone_yet_newly_used(
        &self,
        skips: &dyn Fn(&str) -> bool,
    ) -> Result<BTreeMap<String, Vec<GoneName>>, ToolError> {
        let by_base = self.changes_by(self.base, skips)?;
        let by_branch = self.changes_by(self.branch, skips)?;
        let mut found: BTreeMap<String, Vec<GoneName>> = BTreeMap::new();
        for (side, commit, taking, using) in [
            (Side::Base, self.base, &by_base, &by_branch),
            (Side::Branch, self.branch, &by_branch, &by_base),
        ] {
            let suspects: Vec<&str> = using
                .added
                .keys()
                .map(String::as_str)
                .filter(|name| {
                    taking.may_have_taken_out(name) && !using.declarations_added.contains(*name)
                })
                .collect();
            if suspects.is_empty() {
                continue;
            }
            let still_there = self.still_there(&suspects, commit, taking)?;
            for name in suspects {
                let was_in = taking
                    .declarations_removed
                    .get(name)
                    .or_else(|| taking.removed.get(name));
                let (Some(was_in), Some(files), false) =
                    (was_in, using.added.get(name), still_there.contains(name))
                else {
                    continue;
                };
                for file in files {
                    found.entry(file.clone()).or_default().push(GoneName {
                        name: name.to_owned(),
                        taken_out_by: side,
                        was_in: was_in.clone(),
                    });
                }
            }
        }
        Ok(found)
    }
}

pub(super) fn is_used_in(name: &str, text: &str) -> bool {
    words(text).any(|word| word == name)
}

#[cfg(test)]
mod tests {
    use super::Changes;

    #[test]
    fn a_line_that_looks_like_a_header_is_read_as_the_text_it_is() {
        let diff = "diff --git a/q.sql b/q.sql\n--- a/q.sql\n+++ b/q.sql\n@@ -3 +3 @@ select\n--- a/lamps_of\n+++ b/lanterns_of\n@@ -9,0 +10 @@\n+call kindle_all\n";
        let changes = Changes::read(diff, &|_| false);
        assert_eq!(changes.removed["lamps_of"], "q.sql");
        assert!(changes.added["lanterns_of"].contains("q.sql"));
        assert!(changes.added["kindle_all"].contains("q.sql"));
        assert!(!changes.added.contains_key("select"));
    }
}

use std::path::{Path, PathBuf};

use super::{BYTES_THAT_TELL_A_BINARY, Place, Text};
use crate::git::path_of;

pub const AS_THIS_READS_IT: [&str; 14] = [
    "--patch",
    "--text",
    "--unified=0",
    "--inter-hunk-context=0",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--no-renames",
    "--no-relative",
    "--ita-visible-in-index",
    "--submodule=short",
    "--ignore-submodules=dirty",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];
pub const MARKS_A_COMMIT: &str = "--format=%x00%H%n%B%n%x00";
const MARK: u8 = 0;
const MOST_BYTES_AT_ONCE: usize = 64 * 1024;
const COMBINES: [&[u8]; 2] = [b"diff --cc ", b"diff --combined "];
const OPENS_A_FILE: &[u8] = b"diff --git ";
const IS_NEW: &[u8] = b"new file mode ";
const IS_NOT_SHOWN: &[u8] = b"Binary files ";

enum At {
    BetweenHunks,
    InAMessage {
        line: usize,
    },
    InAHunk {
        left_of_each_old: Vec<usize>,
        left_of_the_new: usize,
        line: usize,
    },
}

pub struct AddedLines<'a> {
    take: &'a mut dyn FnMut(Text),
    is_wanted: &'a dyn Fn(&Path) -> bool,
    is_sent: &'a dyn Fn(&str) -> bool,
    at: At,
    commit: Option<String>,
    path: Option<PathBuf>,
    path_if_new: Option<PathBuf>,
    bytes_of_the_file: usize,
    is_binary: bool,
    is_new_and_empty_so_far: bool,
    first_line: usize,
    text: String,
    pub commits: usize,
    pub not_shown: Vec<(String, PathBuf)>,
}

impl<'a> AddedLines<'a> {
    pub fn of(
        take: &'a mut dyn FnMut(Text),
        is_wanted: &'a dyn Fn(&Path) -> bool,
        is_sent: &'a dyn Fn(&str) -> bool,
    ) -> AddedLines<'a> {
        AddedLines {
            take,
            is_wanted,
            is_sent,
            at: At::BetweenHunks,
            commit: None,
            path: None,
            path_if_new: None,
            bytes_of_the_file: 0,
            is_binary: false,
            is_new_and_empty_so_far: false,
            first_line: 1,
            text: String::new(),
            commits: 0,
            not_shown: Vec::new(),
        }
    }

    pub fn in_commit(mut self, commit: Option<&str>) -> AddedLines<'a> {
        self.commit = commit.map(str::to_owned);
        self
    }

    fn enters(&mut self, path: Option<PathBuf>) {
        self.tell_a_new_and_empty_one();
        self.path = path;
        self.bytes_of_the_file = 0;
        self.is_binary = false;
    }

    pub fn line(&mut self, line: &[u8]) {
        match &mut self.at {
            At::InAMessage { line: number } => {
                let nth = *number;
                *number += 1;
                if line.first() == Some(&MARK) {
                    self.tell();
                    self.at = At::BetweenHunks;
                } else {
                    self.keep(nth, line);
                }
            }
            At::InAHunk {
                left_of_each_old,
                left_of_the_new,
                line: number,
            } => {
                let columns = left_of_each_old.len().min(line.len());
                let (marks, text) = line.split_at(columns);
                if marks.first() == Some(&b'\\') {
                    return;
                }
                let is_removed = marks.contains(&b'-');
                let is_in_old = if is_removed { b'-' } else { b' ' };
                for (mark, left) in marks.iter().zip(left_of_each_old.iter_mut()) {
                    if *mark == is_in_old {
                        *left = left.saturating_sub(1);
                    }
                }
                let nth = *number;
                if !is_removed {
                    *number += 1;
                    *left_of_the_new = left_of_the_new.saturating_sub(1);
                }
                let is_over =
                    *left_of_the_new == 0 && left_of_each_old.iter().all(|left| *left == 0);
                if marks.iter().all(|mark| *mark == b'+') {
                    self.keep_of_a_file(nth, text);
                } else {
                    self.tell();
                }
                if is_over {
                    self.tell();
                    self.at = At::BetweenHunks;
                }
            }
            At::BetweenHunks => self.between_hunks(line),
        }
    }

    fn between_hunks(&mut self, line: &[u8]) {
        if let Some(commit) = line.strip_prefix(&[MARK]) {
            self.enters(None);
            self.commit = Some(String::from_utf8_lossy(commit).into_owned());
            self.commits += 1;
            self.at = At::InAMessage { line: 1 };
        } else if line.starts_with(b"diff ") {
            let combined = COMBINES.iter().find_map(|opens| line.strip_prefix(*opens));
            self.enters(combined.map(|path| path_of(unquoted(path))));
            self.path_if_new = line.strip_prefix(OPENS_A_FILE).and_then(path_on_both_sides);
        } else if line.starts_with(IS_NEW) {
            self.is_new_and_empty_so_far = true;
            let named = self.path_if_new.take();
            self.path = self.path.take().or(named);
        } else if line.starts_with(IS_NOT_SHOWN) {
            self.is_new_and_empty_so_far = false;
            if let (Some(commit), Some(path)) = (&self.commit, &self.path) {
                self.not_shown.push((commit.clone(), path.clone()));
            }
        } else if let Some(path) = line.strip_prefix(b"+++ ") {
            self.is_new_and_empty_so_far = false;
            self.enters(path_named(path));
        } else if line.starts_with(b"@@") {
            self.is_new_and_empty_so_far = false;
            self.at = hunk(&String::from_utf8_lossy(line)).unwrap_or(At::BetweenHunks);
        }
    }

    fn keep_of_a_file(&mut self, nth: usize, line: &[u8]) {
        if self.is_binary {
            return;
        }
        let looked_at = BYTES_THAT_TELL_A_BINARY.saturating_sub(self.bytes_of_the_file);
        self.bytes_of_the_file += line.len();
        if line.iter().take(looked_at).any(|byte| *byte == 0) {
            self.is_binary = true;
            self.text.clear();
            self.tells(String::new(), false);
        } else {
            self.keep(nth, line);
        }
    }

    fn keep(&mut self, nth: usize, line: &[u8]) {
        if self.text.len() > MOST_BYTES_AT_ONCE {
            self.tell();
        }
        if self.text.is_empty() {
            self.first_line = nth;
        }
        self.text.push_str(&String::from_utf8_lossy(line));
        self.text.push('\n');
    }

    fn tell_a_new_and_empty_one(&mut self) {
        if std::mem::take(&mut self.is_new_and_empty_so_far) {
            self.first_line = 1;
            self.tells(String::new(), true);
        }
    }

    pub fn tell(&mut self) {
        self.tell_a_new_and_empty_one();
        if self.text.is_empty() {
            return;
        }
        let text = std::mem::take(&mut self.text);
        self.tells(text, false);
    }

    fn tells(&mut self, text: String, is_only_its_path: bool) {
        if self
            .commit
            .as_deref()
            .is_some_and(|commit| !(self.is_sent)(commit))
        {
            return;
        }
        let place = match (&self.at, &self.path) {
            (At::InAMessage { .. }, _) => Place::MessageOfACommit(self.commit.clone()),
            (_, Some(path)) if (self.is_wanted)(path) => Place::File {
                path: path.clone(),
                commit: self.commit.clone(),
            },
            _ => return,
        };
        (self.take)(Text {
            place,
            first_line: self.first_line,
            text,
            is_only_its_path,
        });
    }
}

fn path_on_both_sides(written: &[u8]) -> Option<PathBuf> {
    let (one, other) = written.split_at_checked(written.len() / 2)?;
    let path = unquoted(one).strip_prefix(b"a/")?;
    let is_the_same = unquoted(other.strip_prefix(b" ")?).strip_prefix(b"b/")? == path;
    is_the_same.then(|| path_of(path))
}

fn path_named(written: &[u8]) -> Option<PathBuf> {
    let written = written.strip_suffix(b"\t").unwrap_or(written);
    unquoted(written).strip_prefix(b"b/").map(path_of)
}

fn unquoted(written: &[u8]) -> &[u8] {
    written
        .strip_prefix(b"\"")
        .and_then(|inside| inside.strip_suffix(b"\""))
        .unwrap_or(written)
}

fn hunk(header: &str) -> Option<At> {
    let mut words = header.split(' ');
    let sides = words.next()?.len();
    let mut ranges = words.take(sides).map(|range| {
        let range = range.get(1..)?;
        let (from, lines) = range.split_once(',').unwrap_or((range, "1"));
        Some((from.parse::<usize>().ok()?, lines.parse::<usize>().ok()?))
    });
    let mut left_of_each_old = Vec::new();
    for _ in 1..sides {
        left_of_each_old.push(ranges.next()??.1);
    }
    let (line, left_of_the_new) = ranges.next()??;
    Some(At::InAHunk {
        left_of_each_old,
        left_of_the_new,
        line,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(diff: &str) -> Vec<(String, usize, String)> {
        let mut told = Vec::new();
        let mut take = |text: Text| told.push((text.place.to_string(), text.first_line, text.text));
        let mut lines = AddedLines::of(&mut take, &|_| true, &|_| true);
        for line in diff.lines() {
            lines.line(line.as_bytes());
        }
        lines.tell();
        told
    }

    #[test]
    fn an_added_line_that_looks_like_a_header_is_read_as_a_line() {
        let diff = "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -3 +3,3 @@ fn a\n--- b/old\n+++ b/c\n+@@ -1 +1 @@\n+x\n@@ -9,0 +12 @@\n+y\n";
        assert_eq!(
            told(diff),
            [
                (
                    String::from("a"),
                    3,
                    String::from("++ b/c\n@@ -1 +1 @@\nx\n")
                ),
                (String::from("a"), 12, String::from("y\n")),
            ]
        );
    }

    #[test]
    fn a_new_and_empty_file_is_told_with_its_commit_and_one_whose_mode_changed_is_not() {
        let diff = "\0abcdef0123456789\nx\n\0\n\ndiff --git a/b c b/b c\nnew file mode 100644\nindex 0000000..e69de29\ndiff --git a/d b/d\nold mode 100644\nnew mode 100755\ndiff --git a/e b/e\nnew file mode 100644\nindex 0000000..587be6b\n--- /dev/null\n+++ b/e\n@@ -0,0 +1 @@\n+x\n\0bcdef01234567890\ny\n\0\n\ndiff --git a/f b/f\nnew file mode 100644\nindex 0000000..e69de29\n";
        let files: Vec<_> = told(diff)
            .into_iter()
            .filter(|(place, ..)| !place.starts_with("the message"))
            .collect();
        assert_eq!(
            files,
            [
                (String::from("b c in commit abcdef0123"), 1, String::new()),
                (
                    String::from("e in commit abcdef0123"),
                    1,
                    String::from("x\n")
                ),
                (String::from("f in commit bcdef01234"), 1, String::new()),
            ]
        );
    }

    #[test]
    fn of_a_merge_only_the_lines_no_parent_has_are_told() {
        let diff = "\0abcdef0123456789\nMerge\n\n\0\n\ndiff --cc a\nindex 1,2..3\n--- a/a\n+++ b/a\n@@@ -1,1 -1,1 +1,3 @@@\n- one\n -two\n++both\n+ theirs\n++last\n";
        assert_eq!(
            told(diff),
            [
                (
                    String::from("the message of commit abcdef0123"),
                    1,
                    String::from("Merge\n\n")
                ),
                (
                    String::from("a in commit abcdef0123"),
                    1,
                    String::from("both\n")
                ),
                (
                    String::from("a in commit abcdef0123"),
                    3,
                    String::from("last\n")
                ),
            ]
        );
    }
}

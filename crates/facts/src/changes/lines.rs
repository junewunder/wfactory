use std::collections::HashMap;
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::rework::Text;

const DELETED_BY_CODEX: &str = "delete";
const TELLS_OF_A_PATCH: &[u8] = b"structuredPatch";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Lines {
    #[default]
    Unknown,
    Whole(Vec<Option<Text>>),
    Patched(Vec<Hunk>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    starts: Option<Starts>,
    lines: Vec<(Side, Option<Text>)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Starts {
    old: usize,
    new: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Both,
    Old,
    New,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Line {
    text: Text,
    at: Option<usize>,
    before: Option<Text>,
    after: Option<Text>,
}

#[derive(Debug, Clone)]
struct Owned<O> {
    owner: O,
    line: Line,
}

#[derive(Debug)]
pub struct File<O> {
    owned: Vec<Owned<O>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Told {
    tool_use_result: Patch,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Patch {
    structured_patch: Vec<PatchedAt>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PatchedAt {
    old_start: usize,
    new_start: usize,
    lines: Vec<String>,
}

fn texts(text: &str) -> Vec<Option<Text>> {
    text.lines().map(|line| Text::of(line.as_bytes())).collect()
}

fn signed(line: &str) -> Option<(Side, Option<Text>)> {
    let (side, text) = match line.as_bytes().split_first() {
        None => (Side::Both, &[][..]),
        Some((b' ', text)) => (Side::Both, text),
        Some((b'-', text)) => (Side::Old, text),
        Some((b'+', text)) => (Side::New, text),
        Some(_) => return None,
    };
    Some((side, Text::of(text)))
}

pub fn patch_told_in(line: &[u8]) -> Option<Lines> {
    let may_tell = line
        .windows(TELLS_OF_A_PATCH.len())
        .any(|part| part == TELLS_OF_A_PATCH);
    if !may_tell {
        return None;
    }
    let told: Told = serde_json::from_slice(line).ok()?;
    let hunks = told.tool_use_result.structured_patch;
    (!hunks.is_empty()).then(|| {
        Lines::Patched(
            hunks
                .into_iter()
                .map(|hunk| Hunk {
                    starts: Some(Starts {
                        old: hunk.old_start,
                        new: hunk.new_start,
                    }),
                    lines: hunk.lines.iter().filter_map(|line| signed(line)).collect(),
                })
                .collect(),
        )
    })
}

fn starts_in(header: &str) -> Option<Starts> {
    let mut words = header.split(' ').skip(1);
    let mut start = |sign: char| -> Option<usize> {
        let range = words.next()?.strip_prefix(sign)?;
        range.split(',').next()?.parse().ok()
    };
    Some(Starts {
        old: start('-')?,
        new: start('+')?,
    })
}

fn hunks_of_a_diff(diff: &str) -> Vec<Hunk> {
    let mut hunks: Vec<Hunk> = Vec::new();
    for line in diff.lines() {
        if line.starts_with("@@") {
            hunks.push(Hunk {
                starts: starts_in(line),
                lines: Vec::new(),
            });
        } else if let Some(line) = signed(line) {
            if hunks.is_empty() {
                hunks.push(Hunk {
                    starts: None,
                    lines: Vec::new(),
                });
            }
            if let Some(hunk) = hunks.last_mut() {
                hunk.lines.push(line);
            }
        }
    }
    hunks
}

fn replaces(edit: &Value) -> Option<Hunk> {
    let old = texts(edit["old_string"].as_str()?);
    let new = texts(edit["new_string"].as_str()?);
    let equal_at_the_start = old.iter().zip(&new).take_while(|(old, new)| old == new);
    let start = equal_at_the_start.count();
    let ends = old[start..].iter().rev().zip(new[start..].iter().rev());
    let end = ends.take_while(|(old, new)| old == new).count();
    let on = |side: Side, lines: &[Option<Text>]| -> Vec<_> {
        lines.iter().map(|text| (side, *text)).collect()
    };
    Some(Hunk {
        starts: None,
        lines: [
            on(Side::Both, &old[..start]),
            on(Side::Old, &old[start..old.len() - end]),
            on(Side::New, &new[start..new.len() - end]),
            on(Side::Both, &old[old.len() - end..]),
        ]
        .concat(),
    })
}

impl Lines {
    pub fn asked_for(input: &Value, file: &Path) -> Lines {
        let by_codex = &input["changes"][file.to_string_lossy().as_ref()];
        if by_codex["type"] == DELETED_BY_CODEX {
            return Lines::Whole(Vec::new());
        }
        let whole = input["content"].as_str().or(by_codex["content"].as_str());
        if let Some(whole) = whole {
            return Lines::Whole(texts(whole));
        }
        let hunks = if let Some(diff) = by_codex["unified_diff"].as_str() {
            hunks_of_a_diff(diff)
        } else if let Some(edits) = input["edits"].as_array() {
            edits.iter().filter_map(replaces).collect()
        } else {
            replaces(input).into_iter().collect()
        };
        match hunks.is_empty() {
            true => Lines::Unknown,
            false => Lines::Patched(hunks),
        }
    }
}

fn with_neighbours(lines: &[Option<Text>], start: Option<usize>) -> Vec<Line> {
    let mut found = Vec::new();
    let mut before = None;
    for (nth, text) in lines.iter().enumerate() {
        let Some(text) = *text else { continue };
        found.push(Line {
            text,
            at: start.map(|start| start + nth),
            before,
            after: lines[nth + 1..].iter().copied().flatten().next(),
        });
        before = Some(text);
    }
    found
}

impl Hunk {
    fn on(&self, side: Side) -> Vec<Line> {
        let texts: Vec<Option<Text>> = self
            .lines
            .iter()
            .filter(|(of, _)| *of == Side::Both || *of == side)
            .map(|(_, text)| *text)
            .collect();
        let start = self.starts.map(|starts| match side {
            Side::New => starts.new,
            Side::Old | Side::Both => starts.old,
        });
        with_neighbours(&texts, start)
    }

    fn how_many(&self, side: Side) -> usize {
        let of = |(of, _): &&(Side, Option<Text>)| *of == Side::Both || *of == side;
        self.lines.iter().filter(of).count()
    }

    fn removed_and_kept(&self) -> (Vec<Line>, Vec<Line>, Vec<(Line, Line)>) {
        let mut new_with: HashMap<Text, Vec<Line>> = HashMap::new();
        for line in self.on(Side::New).into_iter().rev() {
            new_with.entry(line.text).or_default().push(line);
        }
        let mut removed = Vec::new();
        let mut kept = Vec::new();
        for line in self.on(Side::Old) {
            match new_with.get_mut(&line.text).and_then(Vec::pop) {
                Some(now) => kept.push((line, now)),
                None => removed.push(line),
            }
        }
        (removed, new_with.into_values().flatten().collect(), kept)
    }
}

impl Line {
    fn is_what_was_removed(&self, removed: &Line) -> bool {
        if self.text != removed.text {
            return false;
        }
        let was_named_by_its_text_alone =
            removed.at.is_none() && removed.before.is_none() && removed.after.is_none();
        if was_named_by_its_text_alone || (self.at.is_some() && self.at == removed.at) {
            return true;
        }
        let sides = [(self.before, removed.before), (self.after, removed.after)];
        let known: Vec<bool> = sides
            .iter()
            .filter_map(|(one, other)| Some(one.as_ref()? == other.as_ref()?))
            .collect();
        !known.is_empty() && known.iter().all(|is_equal| *is_equal)
    }
}

impl<O> Default for File<O> {
    fn default() -> File<O> {
        File { owned: Vec::new() }
    }
}

impl<O: Copy + PartialEq> File<O> {
    pub fn texts(&self) -> impl Iterator<Item = Text> {
        self.owned.iter().map(|owned| owned.line.text)
    }

    pub fn forget(&mut self, is_forgotten: impl Fn(O) -> bool) {
        self.owned.retain(|owned| !is_forgotten(owned.owner));
    }

    fn place_of(&self, line: &Line) -> Option<usize> {
        let same_number = |owned: &Owned<O>| owned.line.at.is_some() && owned.line.at == line.at;
        let fits = |owned: &Owned<O>| owned.line.is_what_was_removed(line);
        let exact = self.owned.iter();
        exact
            .clone()
            .position(|owned| same_number(owned) && fits(owned))
            .or_else(|| exact.clone().position(fits))
    }

    pub fn edited(&mut self, by: O, lines: &Lines) -> Vec<O> {
        let gone = match lines {
            Lines::Unknown => {
                self.lose_the_numbers();
                Vec::new()
            }
            Lines::Whole(texts) => self.written_whole(by, texts),
            Lines::Patched(hunks) => self.patched(by, hunks),
        };
        gone.into_iter().filter(|owner| *owner != by).collect()
    }

    fn lose_the_numbers(&mut self) {
        for owned in &mut self.owned {
            owned.line.at = None;
        }
    }

    fn written_whole(&mut self, by: O, texts: &[Option<Text>]) -> Vec<O> {
        let mut now: HashMap<Text, Vec<Line>> = HashMap::new();
        for line in with_neighbours(texts, Some(1)).into_iter().rev() {
            now.entry(line.text).or_default().push(line);
        }
        let mut gone = Vec::new();
        self.owned
            .retain_mut(|owned| match now.get_mut(&owned.line.text) {
                Some(there) => {
                    if let Some(line) = there.pop() {
                        owned.line = line;
                    }
                    true
                }
                None => {
                    gone.push(owned.owner);
                    false
                }
            });
        let new = now.into_values().flatten();
        self.owned.extend(new.map(|line| Owned { owner: by, line }));
        gone
    }

    fn patched(&mut self, by: O, hunks: &[Hunk]) -> Vec<O> {
        let mut gone = Vec::new();
        let mut moved = Vec::new();
        let mut added = Vec::new();
        for hunk in hunks {
            let (removed, new, kept) = hunk.removed_and_kept();
            for line in &removed {
                if let Some(place) = self.place_of(line) {
                    gone.push(self.owned.swap_remove(place).owner);
                }
            }
            for (was, now) in kept {
                if let Some(place) = self.place_of(&was) {
                    let owned = self.owned.swap_remove(place);
                    moved.push(Owned { line: now, ..owned });
                }
            }
            added.extend(new);
        }
        self.renumber(hunks);
        self.owned.extend(moved);
        let added = added.into_iter();
        self.owned
            .extend(added.map(|line| Owned { owner: by, line }));
        gone
    }

    fn renumber(&mut self, hunks: &[Hunk]) {
        let all_are_numbered = hunks.iter().all(|hunk| hunk.starts.is_some());
        if !all_are_numbered {
            self.lose_the_numbers();
            return;
        }
        for owned in &mut self.owned {
            let Some(at) = owned.line.at else { continue };
            let mut now = Some(at);
            for hunk in hunks {
                let Some(starts) = hunk.starts else { continue };
                let (old, new) = (hunk.how_many(Side::Old), hunk.how_many(Side::New));
                if starts.old + old <= at {
                    now = now.map(|now| now + new - old);
                } else if starts.old <= at {
                    now = None;
                }
            }
            owned.line.at = now;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::{Value, json};

    use super::{File, Lines, patch_told_in};

    fn edit(old: &str, new: &str) -> Lines {
        let input = json!({"file_path": "a.rs", "old_string": old, "new_string": new});
        Lines::asked_for(&input, Path::new("a.rs"))
    }

    fn write(content: &str) -> Lines {
        Lines::asked_for(&json!({ "content": content }), Path::new("a.rs"))
    }

    fn patch(old_start: usize, new_start: usize, lines: &[&str]) -> Lines {
        let hunk = json!({"oldStart": old_start, "newStart": new_start, "lines": lines});
        let line = json!({"toolUseResult": {"structuredPatch": [hunk]}});
        patch_told_in(line.to_string().as_bytes()).unwrap()
    }

    fn by_codex(change: &Value) -> Lines {
        Lines::asked_for(&json!({"changes": {"a.rs": change}}), Path::new("a.rs"))
    }

    fn whose_lines_went(edits: &[(char, Lines)]) -> Vec<char> {
        let mut file = File::default();
        let mut went = Vec::new();
        for (by, lines) in edits {
            went.extend(file.edited(*by, lines));
        }
        went
    }

    #[test]
    fn a_line_belongs_to_its_last_writer_until_another_replaces_it() {
        let wrote = write("one\ntwo\nthree\n");
        for (what, then, went) in [
            ("replaced", edit("two", "2"), &['a'][..]),
            ("beside it", edit("three", "three\nfour"), &[]),
            ("only indented", edit("two", "    two"), &[]),
            ("written over", write("one\nthree\n"), &['a']),
            ("written as it was", write("one\ntwo\nthree\nfour\n"), &[]),
            (
                "patched",
                patch(1, 1, &[" one", "-two", "+2", " three"]),
                &['a'],
            ),
            ("unknown", Lines::Unknown, &[]),
            (
                "by codex",
                by_codex(&json!({"type": "update", "unified_diff": "@@ -2 +2 @@\n-two\n+2\n"})),
                &['a'],
            ),
            (
                "deleted by codex",
                by_codex(&json!({"type": "delete", "content": "one\ntwo\nthree\n"})),
                &['a', 'a', 'a'],
            ),
        ] {
            assert_eq!(
                whose_lines_went(&[('a', wrote.clone()), ('b', then)]),
                went,
                "{what}"
            );
        }
    }

    #[test]
    fn an_equal_line_elsewhere_in_the_file_is_not_the_same_line() {
        let wrote = patch(10, 10, &[" fn a() {", "+    Ok(())", " }", " fn b() {"]);
        let elsewhere = patch(50, 50, &[" fn y() {", "-    Ok(())", " }", " fn z() {"]);
        assert!(whose_lines_went(&[('a', wrote), ('b', elsewhere)]).is_empty());
    }

    #[test]
    fn a_line_is_found_again_after_others_were_added_above_it() {
        let wrote = patch(10, 10, &[" ten", "+mine", " eleven"]);
        let above = patch(1, 1, &[" one", "+new", "+newer", " two"]);
        let gone = patch(13, 13, &["-mine"]);
        assert_eq!(
            whose_lines_went(&[('a', wrote), ('b', above), ('b', gone)]),
            ['a']
        );
    }
}

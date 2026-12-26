use std::fmt;
use std::ops::Range;

use regex::{Regex, RegexBuilder};

const OPENS_A_REMARK: char = '#';
const AROUND_A_PATTERN: char = '/';

#[derive(Clone)]
struct Word {
    finds: Regex,
    stands_alone: bool,
}

#[derive(Clone, Default)]
pub struct Words {
    each: Vec<Word>,
    spared: Vec<Word>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadList {
    pub words: Words,
    pub lines_not_read: usize,
}

impl PartialEq for Word {
    fn eq(&self, other: &Word) -> bool {
        self.finds.as_str() == other.finds.as_str() && self.stands_alone == other.stands_alone
    }
}

impl Eq for Word {}

impl PartialEq for Words {
    fn eq(&self, other: &Words) -> bool {
        self.each == other.each && self.spared == other.spared
    }
}

impl Eq for Words {}

impl fmt::Debug for Words {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Words({} words)", self.each.len())
    }
}

impl Word {
    fn as_written(text: &str) -> Option<Word> {
        Word::of(&regex::escape(text), true)
    }

    fn of(pattern: &str, stands_alone: bool) -> Option<Word> {
        let finds = RegexBuilder::new(pattern)
            .case_insensitive(stands_alone)
            .build()
            .ok()?;
        Some(Word {
            finds,
            stands_alone,
        })
    }

    fn found_in(&self, text: &str, found: &mut Vec<Range<usize>>) {
        let mut from = 0;
        while let Some(at) = self.finds.find_at(text, from) {
            let is_found = !at.is_empty() && (!self.stands_alone || is_alone(text, &at.range()));
            if is_found {
                found.push(at.range());
            }
            let first = text[at.start()..].chars().next();
            from = if is_found {
                at.end()
            } else {
                at.start() + first.map_or(1, char::len_utf8)
            };
            if from > text.len() {
                return;
            }
        }
    }
}

fn is_alone(text: &str, at: &Range<usize>) -> bool {
    let goes_on = |one: Option<char>, other: Option<char>| {
        one.is_some_and(char::is_alphanumeric) && other.is_some_and(char::is_alphanumeric)
    };
    let word = &text[at.clone()];
    !goes_on(text[..at.start].chars().next_back(), word.chars().next())
        && !goes_on(word.chars().next_back(), text[at.end..].chars().next())
}

impl Words {
    pub fn listed_in(text: &str) -> ReadList {
        let mut read = ReadList::default();
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with(OPENS_A_REMARK) {
                continue;
            }
            let pattern = line
                .strip_prefix(AROUND_A_PATTERN)
                .and_then(|rest| rest.strip_suffix(AROUND_A_PATTERN))
                .filter(|pattern| !pattern.is_empty());
            let word = match pattern {
                Some(pattern) => Word::of(pattern, false),
                None => Word::as_written(line),
            };
            match word {
                Some(word) => read.words.adds(word),
                None => read.lines_not_read += 1,
            }
        }
        read
    }

    pub fn as_written(word: &str) -> Words {
        Words {
            each: Word::as_written(word).into_iter().collect(),
            spared: Vec::new(),
        }
    }

    fn adds(&mut self, word: Word) {
        if !self.each.contains(&word) {
            self.each.push(word);
        }
    }

    pub fn and(mut self, others: Words) -> Words {
        for word in others.each {
            self.adds(word);
        }
        self.spared.extend(others.spared);
        self
    }

    pub fn sparing(mut self, text: &str) -> Words {
        self.spared.extend(Word::as_written(text));
        self
    }

    pub fn sparing_the_repository(mut self, owner: &str, name: &str) -> Words {
        let (owner, name) = (regex::escape(owner), regex::escape(name));
        for address in [
            format!(r"(?i){owner}[^\p{{L}}\p{{N}}\s]{name}"),
            format!(r"(?i)github\.com[/:]{owner}"),
        ] {
            self.spared
                .extend(Word::of(&address, false).map(|word| Word {
                    stands_alone: true,
                    ..word
                }));
        }
        self
    }

    pub fn is_empty(&self) -> bool {
        self.each.is_empty()
    }

    pub fn len(&self) -> usize {
        self.each.len()
    }

    pub fn found_in(&self, text: &str) -> Vec<Range<usize>> {
        let mut found = Vec::new();
        for word in &self.each {
            word.found_in(text, &mut found);
        }
        if found.is_empty() {
            return found;
        }
        let mut spared = Vec::new();
        for word in &self.spared {
            word.found_in(text, &mut spared);
        }
        found.retain(|found| {
            !spared
                .iter()
                .any(|spared| spared.start <= found.start && found.end <= spared.end)
        });
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found<'t>(words: &Words, text: &'t str) -> Vec<&'t str> {
        let found = words.found_in(text);
        found.into_iter().map(|at| &text[at]).collect()
    }

    #[test]
    fn a_word_is_found_alone_in_any_case_and_never_inside_a_longer_one() {
        let words = Words::listed_in("ann\n").words;
        for text in ["ann", "Ann's", "x/ann/y", "by_ann", "ann-1", "announce ann"] {
            assert_eq!(found(&words, text).len(), 1, "{text}");
        }
        for text in ["announce", "Joann", "ann2", "annann", "éann"] {
            assert_eq!(found(&words, text), [""; 0], "{text}");
        }
        assert_eq!(found(&words, "ann ANN,ann").len(), 3);
    }

    #[test]
    fn a_line_between_slashes_is_a_pattern_and_one_that_cannot_be_read_is_counted() {
        let read = Words::listed_in("# people\n\n a.b \n/desk-[0-9]+/\n/(/\na.b\n");
        assert_eq!((read.words.len(), read.lines_not_read), (2, 1));
        assert_eq!(found(&read.words, "axb a.b"), ["a.b"]);
        assert_eq!(found(&read.words, "on desk-42x"), ["desk-42"]);
    }

    #[test]
    fn a_pattern_that_can_match_nothing_ends_and_finds_only_what_has_letters() {
        let words = Words::listed_in("/é*/").words;
        assert_eq!(found(&words, "aéé b"), ["éé"]);
    }

    #[test]
    fn a_word_in_the_repositorys_own_address_is_spared_there_alone() {
        let words = Words::listed_in("ann")
            .words
            .sparing_the_repository("ann", "tools");
        for text in [
            "https://github.com/ann/tools/issues/3",
            "git@github.com:Ann/tools.git",
            "ann/tools#3",
            "wf/github-ann-tools-3",
            "https://github.com/ann",
        ] {
            assert_eq!(found(&words, text), [""; 0], "{text}");
        }
        for text in ["ann wrote tools", "ann/toolshed", "ann tools", "joe/ann"] {
            assert_eq!(found(&words, text), ["ann"], "{text}");
        }
    }

    #[test]
    fn what_is_shown_of_the_words_in_an_error_is_their_number() {
        let words = Words::listed_in("ann\nbert");
        assert!(!format!("{words:?}").contains("ann"), "{words:?}");
    }
}

use std::iter::Peekable;
use std::str::Chars;

const RUNS_MORE: &str = "it runs a command inside another one, with $( ) or backquotes";
const HAS_PARENTHESES: &str = "it has parentheses";
const HAS_A_HERE_DOCUMENT: &str = "it has a here-document";
const HAS_AN_ANSI_QUOTE: &str = "it has a quote that starts with $";
const ENDS_IN_A_QUOTE: &str = "a quote or ${ in it is not closed";
const EXPANDS: [char; 5] = ['*', '?', '[', '{', '$'];
const WORDS_OF_THEIR_OWN: [&str; 4] = ["[", "[[", "{", "}"];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Word {
    pub(super) text: String,
    quoted_from: Option<usize>,
    pub(super) is_expanded: bool,
}

impl Word {
    pub(super) fn given(text: &str) -> Word {
        Word {
            text: text.to_owned(),
            ..Word::default()
        }
    }

    pub(super) fn is_bare(&self) -> bool {
        self.quoted_from.is_none() && !self.is_expanded
    }

    pub(super) fn sets_a_variable(&self) -> Option<(&str, &str)> {
        let (name, value) = super::program::set_variable(&self.text)?;
        self.quoted_from
            .is_none_or(|from| from > name.len())
            .then_some((name, value))
    }

    fn quoted(&mut self) {
        self.quoted_from.get_or_insert(self.text.len());
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Joined {
    #[default]
    InTurn,
    IfItWorked,
    IfItFailed,
    ByAPipe,
    InTheBackground,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Part {
    pub(super) words: Vec<Word>,
    pub(super) before: Joined,
    pub(super) after: Joined,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct ShellLine {
    pub(super) parts: Vec<Part>,
    pub(super) not_read_on: Option<&'static str>,
}

#[derive(Default)]
struct Reading {
    parts: Vec<Part>,
    part: Part,
    word: Option<Word>,
    names_a_file: bool,
}

impl Reading {
    fn word(&mut self) -> &mut Word {
        self.word.get_or_insert_default()
    }

    fn end_word(&mut self) {
        let Some(mut word) = self.word.take() else {
            return;
        };
        if std::mem::take(&mut self.names_a_file) {
            return;
        }
        if WORDS_OF_THEIR_OWN.contains(&word.text.as_str()) {
            word.is_expanded = false;
        }
        self.part.words.push(word);
    }

    fn end_part(&mut self, joined: Joined) {
        self.end_word();
        self.names_a_file = false;
        self.part.after = joined;
        let next = Part {
            before: joined,
            ..Part::default()
        };
        self.parts.push(std::mem::replace(&mut self.part, next));
    }

    fn redirect(&mut self) {
        let is_a_number =
            |word: &Word| word.is_bare() && word.text.chars().all(|digit| digit.is_ascii_digit());
        if self.word.as_ref().is_some_and(is_a_number) {
            self.word = None;
        }
        self.end_word();
        self.names_a_file = true;
    }

    fn dollar(&mut self, rest: &mut Peekable<Chars<'_>>) -> Result<(), &'static str> {
        let word = self.word();
        word.is_expanded = true;
        word.text.push('$');
        if rest.peek() == Some(&'(') {
            return Err(RUNS_MORE);
        }
        if rest.next_if_eq(&'{').is_some() {
            word.text.push('{');
            loop {
                match rest.next().ok_or(ENDS_IN_A_QUOTE)? {
                    '`' | '(' => return Err(RUNS_MORE),
                    '}' => break,
                    inside => word.text.push(inside),
                }
            }
            word.text.push('}');
        }
        Ok(())
    }

    fn single_quote(&mut self, rest: &mut Peekable<Chars<'_>>) -> Result<(), &'static str> {
        let word = self.word();
        word.quoted();
        loop {
            match rest.next().ok_or(ENDS_IN_A_QUOTE)? {
                '\'' => return Ok(()),
                inside => word.text.push(inside),
            }
        }
    }

    fn double_quote(&mut self, rest: &mut Peekable<Chars<'_>>) -> Result<(), &'static str> {
        self.word().quoted();
        loop {
            match rest.next().ok_or(ENDS_IN_A_QUOTE)? {
                '"' => return Ok(()),
                '`' => return Err(RUNS_MORE),
                '$' => self.dollar(rest)?,
                '\\' => match rest.next().ok_or(ENDS_IN_A_QUOTE)? {
                    '\n' => {}
                    escaped @ ('$' | '`' | '"' | '\\') => self.word().text.push(escaped),
                    kept => self.word().text.extend(['\\', kept]),
                },
                inside => self.word().text.push(inside),
            }
        }
    }

    fn read(&mut self, rest: &mut Peekable<Chars<'_>>) -> Result<(), &'static str> {
        while let Some(next) = rest.next() {
            match next {
                ' ' | '\t' => self.end_word(),
                '\n' | ';' => self.end_part(Joined::InTurn),
                '#' if self.word.is_none() => {
                    while rest.next_if(|&skipped| skipped != '\n').is_some() {}
                }
                '|' if rest.next_if_eq(&'|').is_some() => self.end_part(Joined::IfItFailed),
                '|' => {
                    rest.next_if_eq(&'&');
                    self.end_part(Joined::ByAPipe);
                }
                '&' if rest.next_if_eq(&'&').is_some() => self.end_part(Joined::IfItWorked),
                '&' if rest.peek() == Some(&'>') => {}
                '&' => self.end_part(Joined::InTheBackground),
                '<' if rest.next_if_eq(&'<').is_some() => {
                    self.redirect();
                    return Err(HAS_A_HERE_DOCUMENT);
                }
                '<' | '>' => {
                    self.redirect();
                    rest.next_if(|&more| matches!(more, '>' | '&' | '|'));
                }
                '(' | ')' => {
                    self.word = None;
                    self.part.words.clear();
                    return Err(HAS_PARENTHESES);
                }
                '`' => return Err(RUNS_MORE),
                '\'' => self.single_quote(rest)?,
                '"' => self.double_quote(rest)?,
                '$' if matches!(rest.peek(), Some('\'' | '"')) => return Err(HAS_AN_ANSI_QUOTE),
                '$' => self.dollar(rest)?,
                '\\' => match rest.next() {
                    Some('\n') | None => {}
                    Some(escaped) => {
                        self.word().quoted();
                        self.word().text.push(escaped);
                    }
                },
                plain => {
                    let starts = self.word.is_none();
                    let word = self.word();
                    word.is_expanded |= EXPANDS.contains(&plain) || (starts && plain == '~');
                    word.text.push(plain);
                }
            }
        }
        Ok(())
    }
}

impl ShellLine {
    pub(super) fn of(line: &str) -> ShellLine {
        let mut reading = Reading::default();
        let read = reading.read(&mut line.chars().peekable());
        if read.is_err() {
            reading.word = None;
        }
        reading.end_part(Joined::InTurn);
        ShellLine {
            parts: reading.parts,
            not_read_on: read.err(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Joined, ShellLine};

    fn words(line: &str) -> Vec<Vec<String>> {
        let read = ShellLine::of(line);
        assert_eq!(read.not_read_on, None, "{line}");
        let parts = read.parts.into_iter();
        parts
            .map(|part| part.words.into_iter().map(|word| word.text).collect())
            .filter(|words: &Vec<String>| !words.is_empty())
            .collect()
    }

    #[test]
    fn a_line_is_read_as_the_shell_splits_it() {
        for (line, parts) in [
            ("a b&&c", &[&["a", "b"][..], &["c"]][..]),
            (
                "a|b||c;d&e\nf",
                &[&["a"], &["b"], &["c"], &["d"], &["e"], &["f"]],
            ),
            (
                "a 'b && c' \"d;$E\" f\\ g",
                &[&["a", "b && c", "d;$E", "f g"]],
            ),
            ("a 2>&1 >out b <in &>log c", &[&["a", "b", "c"]]),
            ("a # b; c\nd#e", &[&["a"], &["d#e"]]),
            ("a ${B:-c d} \"\"", &[&["a", "${B:-c d}", ""]]),
            ("a \\\n b", &[&["a", "b"]]),
        ] {
            assert_eq!(words(line), parts, "{line}");
        }
    }

    #[test]
    fn a_line_that_cannot_be_read_on_keeps_what_came_before_and_says_why() {
        for (line, kept, why) in [
            ("a; b $(c)", 2, "$( )"),
            ("a; b \"`c`\"", 2, "$( )"),
            ("a; b() { c; }", 1, "parentheses"),
            ("a; b <<END\nc\nEND", 2, "here-document"),
            ("a; 'b", 1, "not closed"),
        ] {
            let read = ShellLine::of(line);
            let parts = read.parts.iter().filter(|part| !part.words.is_empty());
            assert_eq!(parts.count(), kept, "{line}");
            assert!(read.not_read_on.unwrap().contains(why), "{line}");
        }
    }

    #[test]
    fn a_part_knows_how_it_is_joined_to_the_next() {
        let read = ShellLine::of("a && b | c");
        let joined: Vec<(Joined, Joined)> = read
            .parts
            .iter()
            .map(|part| (part.before, part.after))
            .collect();
        assert_eq!(
            joined,
            [
                (Joined::InTurn, Joined::IfItWorked),
                (Joined::IfItWorked, Joined::ByAPipe),
                (Joined::ByAPipe, Joined::InTurn),
            ]
        );
    }
}

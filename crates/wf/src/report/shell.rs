use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;

mod as_a_job;
mod escapes;
mod exit;
mod files_run;
pub mod git;
mod loops;
mod options;
mod places;
mod printed;
mod public;
mod readers;
mod reading;
mod scope;
mod sure;
mod through;
mod well_known;
mod written;

pub(crate) use as_a_job::{AsAJob, Typed, read_as_a_job};
pub use escapes::with_escapes_undone;
pub(crate) use exit::{ToldByAPipe, told_by_pipes};
pub use exit::{ToldByExit, may_have_given_the_failure, told_by_exit};
pub(crate) use files_run::{FilesRun, ScriptRun, Scripts, UpTo};
pub use loops::{Asks, Called, GoesOn, Loop};
pub use places::{Placed, is_complete, placed, words_that_run};
pub(crate) use public::normal;
pub use public::{PublicCommand, PublicShell};
pub use readers::{command_only_reads, only_reads};
pub use reading::{
    OutputFile, Place, RanIn, Reading, Unread, WHERE_THE_CHECKOUT_BEGINS, WhyUnread,
    WrittenInAFile, everything_ran, everything_ran_from,
    everything_ran_in_the_past_through_scripts_the_call_wrote,
    everything_ran_in_the_past_with_folders_as_named, everything_ran_with_folders_as_named,
    in_the_checkout_around, read_command, texts_written_in_the_past,
};
pub(crate) use reading::{Sight, ran_here, read_through, was_there};
use scope::Item;
pub use scope::{Ran, Scope, Set, Variables, assigned_by, program_named};
pub use through::UV_TAKES_A_VALUE;
pub(crate) use through::{FILLED_IN_LATER, Flags, commands_find_runs, flags, typed};
pub use well_known::is_well_known;
pub(crate) use written::written_in_order;
pub use written::{
    FilesWritten, RanAndWrote, WrittenAround, everything_ran_with_the_files_it_wrote,
    files_written, files_written_around,
};

const ENDS_A_PATH_INSIDE_A_WORD: &[char] = &[
    ' ', '\t', '\n', '"', '\'', '`', ';', '|', '&', '<', '>', '(', ')', '{', '}', '=', ':', ',',
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Word(Word),
    Separator(Joint),
    Paren(Paren),
    Pipe,
    Redirect { op: String, takes_target: bool },
    Heredoc(usize),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Joint {
    #[default]
    Sequence,
    And,
    Or,
    Background,
    Group,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Paren {
    Opens,
    Closes,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Word {
    text: String,
    quoted: bool,
    is_data: bool,
    is_pattern: bool,
    live: String,
    array: Option<Vec<Word>>,
    substitutions: Vec<String>,
    variables: Vec<VariableUse>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct VariableUse {
    name: String,
    item: Item,
    at: Range<usize>,
    in_double_quotes: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Simple {
    words: Vec<Word>,
    heredoc: Option<Word>,
    here_string: Option<Word>,
    is_fed_by_a_pipe: bool,
    redirects: Vec<(String, Option<Word>)>,
    subshells: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pipeline {
    pub text: String,
    pub commands: Vec<Simple>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineScript {
    pub interpreter: String,
    pub code: String,
}

struct Pending {
    delimiter: String,
    is_filled_in: bool,
    strip_tabs: bool,
    slot: usize,
}

struct Lexer {
    chars: Vec<char>,
    at: usize,
    tokens: Vec<Token>,
    bodies: Vec<Word>,
    word: Option<Word>,
    pending: Vec<Pending>,
    data_since_paren: Option<usize>,
    in_arithmetic: Option<Arithmetic>,
    is_arithmetic_at: HashMap<usize, bool>,
    in_a_test: bool,
    cases: Vec<CasePart>,
    is_cut_off: bool,
    only_finds_its_end: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Arithmetic {
    Throughout,
    SinceParen(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CasePart {
    Subject { words: usize },
    Pattern,
    Body,
}

impl Lexer {
    fn new(chars: Vec<char>, at: usize) -> Lexer {
        Lexer {
            chars,
            at,
            tokens: Vec::new(),
            bodies: Vec::new(),
            word: None,
            pending: Vec::new(),
            data_since_paren: None,
            in_arithmetic: None,
            is_arithmetic_at: HashMap::new(),
            in_a_test: false,
            cases: Vec::new(),
            is_cut_off: false,
            only_finds_its_end: false,
        }
    }

    fn lend_to_one_that_finds_its_end(
        &mut self,
        at: usize,
        in_arithmetic: Option<Arithmetic>,
    ) -> Lexer {
        Lexer {
            only_finds_its_end: true,
            in_arithmetic,
            is_arithmetic_at: std::mem::take(&mut self.is_arithmetic_at),
            ..Lexer::new(std::mem::take(&mut self.chars), at)
        }
    }

    fn take_back_from(&mut self, inside: &mut Lexer) {
        self.chars = std::mem::take(&mut inside.chars);
        self.is_arithmetic_at = std::mem::take(&mut inside.is_arithmetic_at);
    }

    fn peek(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.at + ahead).copied()
    }

    fn word(&mut self) -> &mut Word {
        self.word.get_or_insert_with(Word::default)
    }

    fn end_word(&mut self) {
        if let Some(mut word) = self.word.take() {
            word.is_data |= self.in_a_test || self.data_since_paren.is_some();
            if !word.quoted {
                match word.text.as_str() {
                    TEST_OPENS => self.in_a_test |= self.may_open_a_test(),
                    TEST_CLOSES => self.in_a_test = false,
                    _ => {}
                }
            }
            self.follow_a_case(&mut word);
            self.tokens.push(Token::Word(word));
        }
    }

    fn may_open_a_test(&self) -> bool {
        self.data_since_paren.is_none() && !self.is_in_a_pattern() && self.begins_a_command()
    }

    fn follow_a_case(&mut self, word: &mut Word) {
        let text = if word.quoted { "" } else { word.text.as_str() };
        let next = match self.cases.last() {
            Some(CasePart::Subject { words: 1 }) if text == "in" => Some(CasePart::Pattern),
            Some(CasePart::Subject { words }) => Some(CasePart::Subject { words: words + 1 }),
            Some(CasePart::Pattern) if text != "esac" => {
                word.is_pattern = true;
                return;
            }
            Some(CasePart::Pattern) => None,
            Some(CasePart::Body) if text == "esac" && self.begins_a_command() => None,
            _ if text == "case" && !word.is_data && self.begins_a_command() => {
                self.cases.push(CasePart::Subject { words: 0 });
                return;
            }
            _ => return,
        };
        self.cases.pop();
        self.cases.extend(next);
    }

    fn ends_a_case_head(&self, word: &Word) -> bool {
        self.cases.last() == Some(&CasePart::Subject { words: 1 })
            && !word.quoted
            && word.text == "in"
    }

    fn begins_a_command(&self) -> bool {
        self.tokens
            .iter()
            .rev()
            .find(|token| {
                !matches!(token, Token::Word(word) if is_keyword(word) || word.text == TIME_FLAG)
            })
            .is_none_or(|token| {
                matches!(token, Token::Separator(_) | Token::Paren(_) | Token::Pipe)
            })
    }

    fn is_in_a_pattern(&self) -> bool {
        self.cases.last() == Some(&CasePart::Pattern)
    }

    fn array_ahead(&mut self) -> Vec<Word> {
        let mut inside = self.lend_to_one_that_finds_its_end(self.at + 1, None);
        inside.scan_to_closing_paren();
        inside.end_word();
        self.take_back_from(&mut inside);
        inside
            .tokens
            .into_iter()
            .filter_map(|token| match token {
                Token::Word(word) => Some(word),
                _ => None,
            })
            .collect()
    }

    fn open_paren(&mut self, already_open: usize) {
        let opens_an_array = self.word.as_ref().is_some_and(opens_an_array);
        let opens_a_glob =
            self.word.as_ref().is_some_and(ends_as_a_glob) && !self.begins_a_command();
        let names_a_function = self.word.is_some() && self.closes_at_once();
        if opens_an_array && !self.only_finds_its_end {
            let items = self.array_ahead();
            self.word().array = Some(items);
        }
        if (opens_an_array || opens_a_glob || names_a_function)
            && let Some(word) = &mut self.word
        {
            word.is_data |= !is_assignment(word);
        }
        self.end_word();
        let opens_arithmetic = !opens_an_array && !opens_a_glob && self.opens_arithmetic();
        if opens_arithmetic {
            self.in_arithmetic
                .get_or_insert(Arithmetic::SinceParen(already_open));
        }
        if opens_an_array || opens_a_glob || opens_arithmetic {
            self.data_since_paren.get_or_insert(already_open);
        }
    }

    fn closes_at_once(&self) -> bool {
        self.chars
            .iter()
            .skip(self.at + 1)
            .find(|c| !matches!(c, ' ' | '\t'))
            == Some(&')')
    }

    fn opens_arithmetic(&mut self) -> bool {
        let follows_a_redirect = self
            .at
            .checked_sub(1)
            .is_some_and(|before| matches!(self.chars[before], '<' | '>' | '='));
        !follows_a_redirect && self.is_arithmetic_at(self.at)
    }

    fn is_arithmetic_at(&mut self, at: usize) -> bool {
        if self.chars.get(at..at + 2) != Some(&['(', '(']) {
            return false;
        }
        if let Some(known) = self.is_arithmetic_at.get(&at) {
            return *known;
        }
        let mut inside = self.lend_to_one_that_finds_its_end(at + 2, Some(Arithmetic::Throughout));
        let is_closed = inside.scan_to_closing_paren();
        let closes_twice = is_closed && inside.peek(0) == Some(')');
        self.take_back_from(&mut inside);
        self.is_arithmetic_at.insert(at, closes_twice);
        closes_twice
    }

    fn close_paren(&mut self, still_open: usize) {
        self.end_word();
        if self.data_since_paren == Some(still_open) {
            self.data_since_paren = None;
        }
        if self.in_arithmetic == Some(Arithmetic::SinceParen(still_open)) {
            self.in_arithmetic = None;
        }
    }

    fn take_until(&mut self, close: char) -> String {
        let mut text = String::new();
        while let Some(c) = self.peek(0) {
            self.at += 1;
            if c == close {
                return text;
            }
            text.push(c);
        }
        self.is_cut_off = true;
        text
    }

    fn take_double_quoted(&mut self) {
        self.at += 1;
        self.word().quoted = true;
        while let Some(c) = self.peek(0) {
            match c {
                '"' => {
                    self.at += 1;
                    return;
                }
                '\\' => {
                    self.at += 1;
                    let next = self.peek(0);
                    if !matches!(next, Some('"' | '\\' | '$' | '`')) {
                        self.word().text.push('\\');
                    }
                    if let Some(next) = next {
                        self.at += 1;
                        self.word().text.push(next);
                    }
                }
                '`' => self.take_backticks(),
                '$' => self.take_dollar(true),
                c => {
                    self.at += 1;
                    self.word().text.push(c);
                }
            }
        }
        self.is_cut_off = true;
    }

    fn take_dollar_quoted(&mut self) {
        let start = self.at + 2;
        let mut end = start;
        while let Some(c) = self.chars.get(end).filter(|c| **c != '\'') {
            end += if *c == '\\' { 2 } else { 1 };
        }
        self.is_cut_off |= end >= self.chars.len();
        end = end.min(self.chars.len());
        let text = escapes::decoded(&self.chars[start..end], true);
        self.at = (end + 1).min(self.chars.len());
        let word = self.word();
        word.text.push_str(&text);
        word.quoted = true;
    }

    fn take_backticks(&mut self) {
        self.at += 1;
        let script = self.take_until('`');
        let word = self.word();
        word.text.push('`');
        word.text.push_str(&script);
        word.text.push('`');
        word.substitutions.push(script);
    }

    fn take_dollar(&mut self, in_double_quotes: bool) {
        if self.peek(1) == Some('(') {
            self.take_substitution();
            return;
        }
        let braced = self.peek(1) == Some('{');
        let before_name = if braced { 2 } else { 1 };
        let name: String = self
            .chars
            .iter()
            .skip(self.at + before_name)
            .take_while(|c| c.is_ascii_alphanumeric() || **c == '_')
            .collect();
        let (item, subscript) = self.subscript(before_name + name.len(), braced);
        let after_name = before_name + name.len() + subscript;
        let closed = !braced || self.peek(after_name) == Some('}');
        if !is_variable_name(&name) || !closed {
            let is_filled_in = self
                .peek(1)
                .is_some_and(|next| next.is_ascii_digit() || "{@*#?$!-".contains(next));
            self.at += 1;
            let word = self.word();
            word.text.push('$');
            if is_filled_in {
                word.live.push('$');
            }
            return;
        }
        let end = self.at + after_name + usize::from(braced);
        let written: String = self.chars[self.at..end].iter().collect();
        self.at = end;
        let word = self.word();
        let start = word.text.len();
        word.text.push_str(&written);
        word.variables.push(VariableUse {
            name,
            item,
            at: start..word.text.len(),
            in_double_quotes,
        });
    }

    fn is_at_a_home_folder(&self) -> bool {
        let begins_here = self.word.as_ref().is_none_or(|word| {
            let begins_a_value = assigned_by(&word.text).is_some_and(|(_, value)| value.is_empty());
            !word.quoted && (word.text.is_empty() || begins_a_value)
        });
        let is_the_persons_own = self
            .peek(1)
            .is_none_or(|next| next.is_whitespace() || "/;&|<>()".contains(next));
        begins_here && is_the_persons_own
    }

    fn subscript(&self, ahead: usize, braced: bool) -> (Item, usize) {
        let written: String = self
            .chars
            .iter()
            .skip(self.at + ahead)
            .take_while(|c| **c != '}')
            .collect();
        let item = written
            .strip_prefix('[')
            .filter(|_| braced)
            .and_then(|rest| rest.strip_suffix(']'))
            .and_then(Item::at);
        match item {
            Some(item) => (item, written.chars().count()),
            None => (Item::Nth(0), 0),
        }
    }

    fn take_substitution(&mut self) {
        let start = self.at + 2;
        let is_arithmetic = self.is_arithmetic_at(self.at + 1);
        let in_arithmetic = is_arithmetic.then_some(Arithmetic::Throughout);
        let mut inside = self.lend_to_one_that_finds_its_end(start, in_arithmetic);
        let closed = inside.scan_to_closing_paren();
        self.take_back_from(&mut inside);
        self.at = inside.at;
        self.is_cut_off |= inside.is_cut_off || !closed;
        let script_end = if closed { self.at - 1 } else { self.at };
        let script: String = self.chars[start..script_end].iter().collect();
        let word = self.word();
        word.text.push_str("$(");
        word.text.push_str(&script);
        if closed {
            word.text.push(')');
            if !is_arithmetic {
                word.substitutions.push(script);
            }
        }
    }

    fn take_delimiter(&mut self) -> (String, bool) {
        while matches!(self.peek(0), Some(' ' | '\t')) {
            self.at += 1;
        }
        let mut delimiter = String::new();
        let mut is_quoted = false;
        while let Some(c) = self.peek(0) {
            match c {
                '\'' | '"' => {
                    self.at += 1;
                    is_quoted = true;
                    delimiter.push_str(&self.take_until(c));
                }
                '\\' => {
                    self.at += 1;
                    is_quoted = true;
                }
                c if c.is_whitespace() || matches!(c, ';' | '&' | '|' | '<' | '>' | ')') => break,
                c => {
                    self.at += 1;
                    delimiter.push(c);
                }
            }
        }
        (delimiter, is_quoted)
    }

    fn body_filled_in_by_the_shell(&mut self, body: &str) -> Word {
        let mut inside = Lexer::new(body.chars().collect(), 0);
        while let Some(c) = inside.peek(0) {
            match c {
                '\\' => {
                    let escaped = inside.chars.iter().skip(inside.at).take(2);
                    let escaped: String = escaped.collect();
                    inside.at += 2;
                    inside.word().text.push_str(&escaped);
                }
                '`' => inside.take_backticks(),
                '$' => inside.take_dollar(true),
                c => {
                    inside.at += 1;
                    inside.word().text.push(c);
                }
            }
        }
        self.is_cut_off |= inside.is_cut_off;
        inside.word.unwrap_or_default()
    }

    fn read_bodies(&mut self) {
        for pending in std::mem::take(&mut self.pending) {
            let mut body = Vec::new();
            loop {
                if self.at >= self.chars.len() {
                    self.is_cut_off = true;
                    break;
                }
                let start = self.at;
                while self.peek(0).is_some_and(|c| c != '\n') {
                    self.at += 1;
                }
                let line: String = self.chars[start..self.at].iter().collect();
                if self.peek(0) == Some('\n') {
                    self.at += 1;
                }
                let line = if pending.strip_tabs {
                    line.trim_start_matches('\t').to_owned()
                } else {
                    line
                };
                if line == pending.delimiter {
                    break;
                }
                body.push(line);
            }
            let text = body.join("\n");
            let body = if pending.is_filled_in && !self.only_finds_its_end {
                self.body_filled_in_by_the_shell(&text)
            } else {
                Word {
                    text,
                    ..Word::default()
                }
            };
            if let Some(slot) = self.bodies.get_mut(pending.slot) {
                *slot = body;
            }
        }
    }

    fn redirect(&mut self, fd: String) {
        let mut op = fd;
        let first = self.peek(0).unwrap_or('>');
        op.push(first);
        self.at += 1;
        if first == '<' && self.peek(0) == Some('<') {
            self.at += 1;
            if self.peek(0) == Some('<') {
                self.at += 1;
                self.tokens.push(Token::Redirect {
                    op: String::from("<<<"),
                    takes_target: true,
                });
                return;
            }
            let strip_tabs = self.peek(0) == Some('-');
            if strip_tabs {
                self.at += 1;
            }
            let (delimiter, is_quoted) = self.take_delimiter();
            let slot = self.bodies.len();
            self.bodies.push(Word::default());
            self.pending.push(Pending {
                delimiter,
                is_filled_in: !is_quoted,
                strip_tabs,
                slot,
            });
            self.tokens.push(Token::Heredoc(slot));
            return;
        }
        if matches!(self.peek(0), Some('>' | '|')) && first == '>' {
            op.push('>');
            self.at += 1;
        }
        if self.peek(0) == Some('&') {
            op.push('&');
            self.at += 1;
            let mut target = String::new();
            while let Some(c) = self.peek(0).filter(|c| c.is_ascii_digit() || *c == '-') {
                target.push(c);
                self.at += 1;
            }
            if !target.is_empty() {
                op.push_str(&target);
                self.tokens.push(Token::Redirect {
                    op,
                    takes_target: false,
                });
                return;
            }
        }
        self.tokens.push(Token::Redirect {
            op,
            takes_target: true,
        });
    }

    fn scan_all(&mut self) {
        while self.scan_to_closing_paren() {
            self.end_word();
            self.tokens.push(Token::Paren(Paren::Closes));
        }
        self.end_word();
        self.read_bodies();
    }

    fn scan_to_closing_paren(&mut self) -> bool {
        let mut open = 0;
        while let Some(c) = self.peek(0) {
            match c {
                '\n' => {
                    self.end_word();
                    self.at += 1;
                    self.tokens.push(Token::Separator(Joint::Sequence));
                    self.read_bodies();
                }
                ' ' | '\t' | '\r' => {
                    self.end_word();
                    self.at += 1;
                }
                '\\' => {
                    self.at += 1;
                    match self.peek(0) {
                        Some('\n') => self.at += 1,
                        Some(next) => {
                            self.at += 1;
                            self.word().text.push(next);
                        }
                        None => {}
                    }
                }
                '"' => self.take_double_quoted(),
                '\'' => {
                    self.at += 1;
                    let text = self.take_until('\'');
                    let word = self.word();
                    word.text.push_str(&text);
                    word.quoted = true;
                }
                '`' => self.take_backticks(),
                '$' if self.peek(1) == Some('\'') => self.take_dollar_quoted(),
                '$' => self.take_dollar(false),
                '~' if self.is_at_a_home_folder() => {
                    self.at += 1;
                    let word = self.word();
                    let start = word.text.len();
                    word.text.push(c);
                    word.variables.push(VariableUse {
                        name: scope::HOME.to_owned(),
                        item: Item::Nth(0),
                        at: start..word.text.len(),
                        in_double_quotes: true,
                    });
                }
                '#' if self.word.is_none() => {
                    while self.peek(0).is_some_and(|c| c != '\n') {
                        self.at += 1;
                    }
                }
                '(' if self
                    .word
                    .as_ref()
                    .is_some_and(|word| self.ends_a_case_head(word)) =>
                {
                    self.end_word();
                }
                '(' | ')' if self.is_in_a_pattern() => {
                    if c == '(' && self.word.is_some() {
                        self.at += 1;
                        let choices = self.take_until(')');
                        self.word().text.push_str(&format!("({choices})"));
                        continue;
                    }
                    self.end_word();
                    if !self.is_in_a_pattern() {
                        continue;
                    }
                    self.at += 1;
                    self.tokens.push(Token::Separator(Joint::Group));
                    if c == ')' {
                        self.cases.pop();
                        self.cases.push(CasePart::Body);
                    }
                }
                ')' if open == 0 => {
                    self.at += 1;
                    return true;
                }
                ';' | '(' | ')' => {
                    match c {
                        '(' => {
                            self.open_paren(open);
                            open += 1;
                        }
                        ')' => {
                            open -= 1;
                            self.close_paren(open);
                        }
                        _ => {
                            self.end_word();
                            self.in_a_test = false;
                            if self.cases.last() == Some(&CasePart::Body)
                                && matches!(self.peek(1), Some(';' | '&'))
                            {
                                self.at += 1;
                                self.cases.pop();
                                self.cases.push(CasePart::Pattern);
                            }
                        }
                    }
                    self.at += 1;
                    self.tokens.push(match c {
                        '(' => Token::Paren(Paren::Opens),
                        ')' => Token::Paren(Paren::Closes),
                        _ => Token::Separator(Joint::Sequence),
                    });
                }
                '&' if self.peek(1) == Some('>') => {
                    self.end_word();
                    self.at += 1;
                    self.redirect(String::from("&"));
                }
                '&' => {
                    self.end_word();
                    let and = self.peek(1) == Some('&');
                    self.at += if and { 2 } else { 1 };
                    self.tokens.push(Token::Separator(if and {
                        Joint::And
                    } else {
                        Joint::Background
                    }));
                }
                '|' if self.peek(1) == Some('|') => {
                    self.end_word();
                    self.at += 2;
                    self.tokens.push(Token::Separator(Joint::Or));
                }
                '|' => {
                    self.end_word();
                    self.at += if self.peek(1) == Some('&') { 2 } else { 1 };
                    self.tokens.push(Token::Pipe);
                }
                '<' if self.in_arithmetic.is_some() && self.peek(1) == Some('<') => {
                    self.at += 2;
                    self.word().text.push_str("<<");
                }
                '<' | '>' => {
                    let fd = match &self.word {
                        Some(word)
                            if !word.quoted
                                && !word.text.is_empty()
                                && word.text.chars().all(|c| c.is_ascii_digit()) =>
                        {
                            self.word.take().map(|word| word.text).unwrap_or_default()
                        }
                        _ => {
                            self.end_word();
                            String::new()
                        }
                    };
                    self.redirect(fd);
                }
                c => {
                    self.at += 1;
                    let word = self.word();
                    if "*?[{".contains(c) || (c == '~' && word.text.is_empty()) {
                        word.live.push(c);
                    }
                    word.text.push(c);
                }
            }
        }
        self.is_cut_off |= open > 0;
        false
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Part {
    pipeline: Pipeline,
    redirects_alone: Vec<Simple>,
    piped: bool,
    follows: Joint,
    then: Joint,
    background_at_depth: Option<usize>,
    subshells: Vec<usize>,
    input_of_piped_subshell: Option<Box<Simple>>,
}

#[derive(Default)]
struct Parts {
    parts: Vec<Part>,
    follows: Joint,
    grouped: bool,
    subshells_open: Vec<usize>,
    subshells_seen: usize,
    closed_piped_subshell: Option<usize>,
    is_cut_off: bool,
}

impl Parts {
    fn end_one(&mut self, commands: &mut Vec<Simple>, text: &mut Vec<String>, then: Joint) {
        if let Some(first) = self.closed_piped_subshell.take()
            && let Some(part) = self.parts.get_mut(first)
            && let Some(redirects) = commands.first()
        {
            part.input_of_piped_subshell = Some(Box::new(redirects.clone()));
        }
        let piped = commands.len() > 1;
        let (taken, mut redirects_alone): (Vec<Simple>, Vec<Simple>) = std::mem::take(commands)
            .into_iter()
            .partition(|simple| !simple.words.is_empty());
        redirects_alone.retain(|simple| !simple.redirects.is_empty());
        self.grouped |= then == Joint::Group;
        if !taken.is_empty() || !redirects_alone.is_empty() {
            self.parts.push(Part {
                pipeline: Pipeline {
                    text: text.join(" "),
                    commands: taken,
                },
                redirects_alone,
                piped,
                follows: std::mem::replace(&mut self.follows, then),
                then,
                background_at_depth: None,
                subshells: self.subshells_open.clone(),
                input_of_piped_subshell: None,
            });
        } else {
            let goes_on_in_the_next_line = matches!(self.follows, Joint::And | Joint::Or)
                && matches!(then, Joint::Sequence | Joint::Background);
            if then != Joint::Group && !goes_on_in_the_next_line {
                self.follows = then;
            }
            if let Some(last) = self.parts.last_mut() {
                last.then = last.then.max(then);
            }
        }
        if then == Joint::Background
            && let Some(last) = self.parts.last_mut()
        {
            last.background_at_depth = Some(self.subshells_open.len());
        }
        text.clear();
        commands.push(Simple::default());
    }
}

pub fn pipelines(command: &str) -> Vec<Pipeline> {
    parts(command)
        .parts
        .into_iter()
        .map(|part| part.pipeline)
        .filter(|pipeline| !pipeline.commands.is_empty())
        .collect()
}

pub(crate) fn words_at_any_depth(command: &str) -> Vec<String> {
    let mut found = Vec::new();
    add_words_at_any_depth(command, &mut found);
    found
}

fn add_words_at_any_depth(command: &str, found: &mut Vec<String>) {
    let mut lexer = Lexer::new(command.chars().collect(), 0);
    lexer.scan_all();
    let words = lexer.tokens.into_iter().filter_map(|token| match token {
        Token::Word(word) => Some(word),
        _ => None,
    });
    for word in words.chain(lexer.bodies) {
        if found.contains(&word.text) {
            continue;
        }
        found.push(word.text.clone());
        for inside in &word.substitutions {
            add_words_at_any_depth(inside, found);
        }
        if word.text != command {
            add_words_at_any_depth(&word.text, found);
        }
        for piece in word.text.split(ENDS_A_PATH_INSIDE_A_WORD) {
            if !piece.is_empty() && !found.iter().any(|known| known == piece) {
                found.push(piece.to_owned());
            }
        }
    }
}

fn parts(command: &str) -> Parts {
    let mut lexer = Lexer::new(command.chars().collect(), 0);
    lexer.scan_all();
    let Lexer {
        tokens,
        bodies,
        is_cut_off,
        ..
    } = lexer;
    let mut found = Parts {
        is_cut_off,
        ..Parts::default()
    };
    let mut commands = vec![Simple::default()];
    let mut piped_subshells = Vec::new();
    let mut text: Vec<String> = Vec::new();
    let mut tokens = tokens.into_iter().peekable();
    while let Some(token) = tokens.next() {
        let Some(simple) = commands.last_mut() else {
            continue;
        };
        match token {
            Token::Word(word) => {
                text.push(shown(&word));
                simple.subshells.clone_from(&found.subshells_open);
                simple.words.push(word);
            }
            Token::Paren(paren) => {
                let piped = simple.is_fed_by_a_pipe && simple.words.is_empty();
                found.end_one(&mut commands, &mut text, Joint::Group);
                match paren {
                    Paren::Opens => {
                        if piped {
                            piped_subshells.push((found.subshells_seen, found.parts.len()));
                        }
                        found.subshells_open.push(found.subshells_seen);
                        found.subshells_seen += 1;
                    }
                    Paren::Closes => {
                        if let Some(closed) = found.subshells_open.pop()
                            && let Some((_, first)) =
                                piped_subshells.pop_if(|(id, _)| *id == closed)
                        {
                            found.closed_piped_subshell = Some(first);
                        }
                        found.follows = Joint::Group;
                    }
                }
            }
            Token::Separator(then) => found.end_one(&mut commands, &mut text, then),
            Token::Pipe => {
                text.push(String::from("|"));
                commands.push(Simple {
                    is_fed_by_a_pipe: true,
                    ..Simple::default()
                });
            }
            Token::Heredoc(slot) => {
                text.push(String::from("<<EOF"));
                simple.heredoc = bodies.get(slot).cloned();
            }
            Token::Redirect { op, takes_target } => {
                let target = if takes_target {
                    match tokens.peek() {
                        Some(Token::Word(_)) => match tokens.next() {
                            Some(Token::Word(word)) => Some(word),
                            _ => None,
                        },
                        _ => None,
                    }
                } else {
                    None
                };
                text.push(match &target {
                    Some(word) => format!("{op}{}", shown(word)),
                    None => op.clone(),
                });
                simple.subshells.clone_from(&found.subshells_open);
                if op == "<<<" {
                    simple.here_string = target;
                } else {
                    simple.redirects.push((op, target));
                }
            }
        }
    }
    found.end_one(&mut commands, &mut text, Joint::Sequence);
    found
}

fn shown(word: &Word) -> String {
    if word.quoted && word.text.chars().any(|c| c.is_whitespace() || c == '\'') {
        format!("{:?}", word.text)
    } else if word.quoted {
        format!("'{}'", word.text)
    } else {
        word.text.clone()
    }
}

fn is_variable_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.starts_with(|c: char| c.is_ascii_digit())
}

fn is_assignment(word: &Word) -> bool {
    word.text
        .split_once('=')
        .is_some_and(|(name, _)| is_variable_name(name))
}

fn comes_before_the_program(word: &Word) -> bool {
    is_keyword(word) || assigned_by(&word.text).is_some()
}

fn opens_an_array(word: &Word) -> bool {
    !word.quoted && word.text.ends_with('=') && assigned_by(&word.text).is_some()
}

fn ends_as_a_glob(word: &Word) -> bool {
    word.text.ends_with(['?', '*', '+', '@', '!'])
}

fn is_keyword(word: &Word) -> bool {
    !word.quoted && LEADING_KEYWORDS.contains(&word.text.as_str())
}

fn program_of(word: &Word) -> String {
    program_named(&word.text)
}

fn is_subcommand(word: &Word) -> bool {
    !word.quoted
        && word.text.starts_with(|c: char| c.is_ascii_lowercase())
        && word
            .text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

pub(super) fn is_number(text: &str) -> bool {
    !text.is_empty()
        && text.starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '+')
        && text
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '-' | '+' | ':'))
        && text.chars().any(|c| c.is_ascii_digit())
}

fn placeholder(word: &Word) -> String {
    let text = &word.text;
    if word.quoted {
        return String::from("<str>");
    }
    if text.starts_with('-') && text.len() > 1 && !is_number(text) {
        return match text.split_once('=') {
            Some((flag, _)) => format!("{flag}=<v>"),
            None => text.clone(),
        };
    }
    if is_number(text) {
        String::from("<n>")
    } else if text.contains(['/', '.', '~', '*', '$']) {
        String::from("<path>")
    } else {
        String::from("<arg>")
    }
}

fn placeholder_without_a_path(word: &Word) -> String {
    let shown = placeholder(word);
    if !shown.starts_with('-') || !shown.contains(['/', '~']) {
        return shown;
    }
    let flag = shown
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
        .unwrap_or(shown.len());
    format!("{}<path>", &shown[..flag])
}

impl Simple {
    fn redirects_input(&self) -> bool {
        self.heredoc.is_some()
            || self.here_string.is_some()
            || self.redirects.iter().any(|(op, _)| op.ends_with('<'))
    }

    fn substitutions_it_runs(&self) -> impl Iterator<Item = &String> {
        self.words
            .iter()
            .chain(&self.here_string)
            .chain(&self.heredoc)
            .flat_map(|word| &word.substitutions)
    }

    fn command_words(&self) -> &[Word] {
        let skip = self
            .words
            .iter()
            .take_while(|word| is_assignment(word))
            .count();
        &self.words[skip..]
    }

    pub fn program_and_arguments(&self) -> Vec<&str> {
        self.command_words()
            .iter()
            .map(|word| word.text.as_str())
            .collect()
    }

    pub fn shape(&self) -> String {
        self.shape_with(placeholder)
    }

    pub fn shape_without_paths(&self) -> String {
        self.shape_with(placeholder_without_a_path)
    }

    fn shape_with(&self, placeholder: fn(&Word) -> String) -> String {
        let words = self.command_words();
        let mut parts: Vec<String> = Vec::new();
        let mut rest = words.iter();
        if let Some(program) = rest.next() {
            parts.push(program_of(program));
        }
        let mut rest = rest.peekable();
        if let Some(sub) = rest.peek()
            && is_subcommand(sub)
        {
            parts.push(sub.text.clone());
            rest.next();
        }
        for word in rest {
            let next = placeholder(word);
            if next.starts_with('<') && parts.last() == Some(&next) {
                continue;
            }
            parts.push(next);
        }
        if self.heredoc.is_some() {
            parts.push(String::from("<<EOF"));
        }
        if self.here_string.is_some() {
            parts.push(String::from("<<<<str>"));
        }
        for (op, target) in &self.redirects {
            parts.push(match target {
                Some(_) => format!("{op}<path>"),
                None => op.clone(),
            });
        }
        parts.join(" ")
    }

    pub fn code_in_its_heredoc(&self) -> Option<&str> {
        self.heredoc.as_ref().map(|body| body.text.as_str())
    }

    pub fn redirects_to(&self) -> impl Iterator<Item = &Path> {
        self.redirects
            .iter()
            .filter(|(op, _)| op.contains('>'))
            .filter_map(|(_, target)| Some(Path::new(target.as_ref()?.text.as_str())))
    }

    pub fn inline_script(&self) -> Option<InlineScript> {
        let (program, args) = self.command_words().split_first()?;
        let args: Vec<&str> = args.iter().map(|word| word.text.as_str()).collect();
        self.code_given_to(&program_of(program), &args)
    }

    fn code_given_to(&self, program: &str, args: &[&str]) -> Option<InlineScript> {
        let (interpreter, code_flags) = interpreter_run_by(program)?;
        let script = |code: String| InlineScript {
            interpreter: interpreter.to_owned(),
            code,
        };
        if let Some(flag) = args.iter().position(|arg| code_flags.contains(arg)) {
            return args.get(flag + 1).map(|code| script((*code).to_owned()));
        }
        interpreter_of_its_input(program, args)?;
        let given = self.heredoc.as_ref().or(self.here_string.as_ref());
        given.map(|word| script(word.text.clone()))
    }
}

fn interpreter_run_by(program: &str) -> Option<(&'static str, &'static [&'static str])> {
    if let Some(version) = program.strip_prefix("python") {
        let is_python = version.chars().all(|c| c.is_ascii_digit() || c == '.');
        return is_python.then_some(("python", &["-c"]));
    }
    Some(match program {
        "node" | "nodejs" => ("node", &["-e", "-p", "--eval", "--print"]),
        "ruby" => ("ruby", &["-e"]),
        "perl" => ("perl", &["-e", "-E"]),
        "php" => ("php", &["-r"]),
        _ => return None,
    })
}

fn interpreter_of_its_input(program: &str, args: &[&str]) -> Option<&'static str> {
    let (interpreter, code_flags) = interpreter_run_by(program)?;
    let is_given_code = args.iter().any(|arg| code_flags.contains(arg));
    let first_operand = args
        .iter()
        .find(|arg| !arg.starts_with('-') || **arg == "-");
    let names_a_file = first_operand.is_some_and(|operand| *operand != "-");
    (!is_given_code && !names_a_file).then_some(interpreter)
}

pub const SEARCHES: [&str; 6] = ["grep", "egrep", "fgrep", "zgrep", "rg", "ag"];
pub(crate) const RIPGREP_FLAGS: Flags = flags(
    "ABCEMTdefgjmrt",
    &[
        "after-context",
        "before-context",
        "color",
        "colors",
        "context",
        "context-separator",
        "dfa-size-limit",
        "encoding",
        "engine",
        "field-context-separator",
        "field-match-separator",
        "file",
        "generate",
        "glob",
        "hostname-bin",
        "hyperlink-format",
        "iglob",
        "ignore-file",
        "max-columns",
        "max-count",
        "max-depth",
        "max-filesize",
        "maxdepth",
        "path-separator",
        "pre",
        "pre-glob",
        "regex-size-limit",
        "regexp",
        "replace",
        "sort",
        "sortr",
        "threads",
        "type",
        "type-add",
        "type-clear",
        "type-not",
    ],
);
pub(crate) const GREP_FLAGS: Flags = flags(
    "ABCDdefm",
    &[
        "after-context",
        "before-context",
        "binary-files",
        "context",
        "devices",
        "directories",
        "exclude",
        "exclude-dir",
        "exclude-from",
        "file",
        "group-separator",
        "include",
        "label",
        "max-count",
        "regexp",
    ],
);
pub(crate) const GIVE_THE_PATTERN: &[&str] = &["e", "f", "file", "regexp"];
pub(crate) const GREP_GOES_INTO_FOLDERS: &[&str] =
    &["R", "dereference-recursive", "r", "recursive"];

const SHORT_SEARCH_FLAGS_TAKING_A_NUMBER: [char; 7] = ['A', 'B', 'C', 'm', 'j', 'M', 'd'];
const LONG_SEARCH_FLAGS_TAKING_A_NUMBER: [&str; 9] = [
    "--after-context",
    "--before-context",
    "--context",
    "--max-count",
    "--threads",
    "--max-columns",
    "--max-depth",
    "--maxdepth",
    "--depth",
];

const SEARCH_FLAGS_TAKING_A_NAME: [&str; 9] = [
    "-g",
    "-t",
    "--glob",
    "--iglob",
    "--type",
    "--type-not",
    "--include",
    "--exclude",
    "--exclude-dir",
];

const ENDS_THE_FLAGS: &str = "--";

fn is_flag(word: &Word) -> bool {
    let gives_its_own_value = word.text.starts_with("--") && word.text.contains('=');
    (!word.quoted || gives_its_own_value) && word.text.starts_with('-') && word.text.len() > 1
}

fn long_flag_is(word: &Word, names: &[&str]) -> bool {
    let name = word.text.split('=').next().unwrap_or_default();
    is_flag(word) && names.contains(&name)
}

fn takes_the_next_number(flag: &Word) -> bool {
    if !is_flag(flag) {
        return false;
    }
    if flag.text.starts_with("--") {
        return LONG_SEARCH_FLAGS_TAKING_A_NUMBER.contains(&flag.text.as_str());
    }
    flag.text
        .ends_with(SHORT_SEARCH_FLAGS_TAKING_A_NUMBER.as_slice())
}

fn takes_the_next_name(flag: &Word) -> bool {
    is_flag(flag) && SEARCH_FLAGS_TAKING_A_NAME.contains(&flag.text.as_str())
}

fn takes_the_next_pattern(flag: &Word) -> bool {
    flag.text == "--regexp"
        || (short_flag_has(flag, 'e') && flag.text.find('e') == Some(flag.text.len() - 1))
}

fn split_where_flags_end(args: &[Word]) -> (&[Word], &[Word]) {
    let mut is_a_flag_value = false;
    let end = args.iter().position(|word| {
        if is_a_flag_value {
            is_a_flag_value = false;
            return false;
        }
        is_a_flag_value = takes_the_next_pattern(word) || takes_the_next_name(word);
        word.text == ENDS_THE_FLAGS
    });
    end.map_or((args, &[]), |end| (&args[..end], &args[end + 1..]))
}

fn search_patterns<'a>(before_the_end: &'a [Word], only_operands: &'a [Word]) -> Vec<&'a Word> {
    let no_operand_is_one = before_the_end.iter().any(|word| {
        short_flag_has(word, 'e')
            || short_flag_has(word, 'f')
            || long_flag_is(word, &["--regexp", "--file", "--files"])
    });
    let mut before: Option<&Word> = None;
    if no_operand_is_one {
        return before_the_end
            .iter()
            .filter(|word| {
                let follows_its_flag = before.is_some_and(takes_the_next_pattern);
                before = Some(word);
                follows_its_flag || long_flag_is(word, &["--regexp"])
            })
            .collect();
    }
    before_the_end
        .iter()
        .find(|word| {
            let is_a_flag_value = before.is_some_and(|flag| {
                takes_the_next_name(flag) || (is_number(&word.text) && takes_the_next_number(flag))
            });
            before = Some(word);
            !is_flag(word) && !is_a_flag_value
        })
        .or_else(|| only_operands.first())
        .into_iter()
        .collect()
}

fn paths_among(program: &str, args: &[Word]) -> Vec<String> {
    if program == git::GIT {
        let words: Vec<String> = args.iter().map(|word| word.text.clone()).collect();
        return git::GitWords::of(&words).paths_named();
    }
    let (may_be_flags, only_operands, patterns) = match program {
        "echo" | "printf" => return Vec::new(),
        _ if SEARCHES.contains(&program) => {
            let (may_be_flags, only_operands) = split_where_flags_end(args);
            let patterns = search_patterns(may_be_flags, only_operands);
            (may_be_flags, only_operands, patterns)
        }
        _ => (args, &[][..], Vec::new()),
    };
    let is_no_pattern =
        |word: &&Word| !patterns.iter().any(|pattern| std::ptr::eq(*pattern, *word));
    let (flags, operands): (Vec<&Word>, Vec<&Word>) = may_be_flags
        .iter()
        .filter(is_no_pattern)
        .partition(|word| is_flag(word));
    flags
        .iter()
        .filter_map(|word| word.text.split_once('=').map(|(_, value)| value))
        .chain(operands.iter().map(|word| word.text.as_str()))
        .chain(
            only_operands
                .iter()
                .filter(is_no_pattern)
                .map(|word| word.text.as_str()),
        )
        .map(str::to_owned)
        .collect()
}

impl Simple {
    fn after_keywords_and_assignments(&self) -> &[Word] {
        if self.is_only_data() {
            return &[];
        }
        let skip = self
            .words
            .iter()
            .take_while(|word| comes_before_the_program(word))
            .count();
        &self.words[skip..]
    }

    pub fn program_and_arguments_after_keywords_and_assignments(&self) -> Vec<&str> {
        self.after_keywords_and_assignments()
            .iter()
            .map(|word| word.text.as_str())
            .collect()
    }

    pub fn is_only_data(&self) -> bool {
        self.words
            .first()
            .is_some_and(|word| word.is_pattern || (word.is_data && word.array.is_none()))
    }

    pub fn only_sets_variables(&self) -> bool {
        self.words
            .iter()
            .all(|word| assigned_by(&word.text).is_some())
    }

    pub fn words_as_data(&self) -> Vec<&str> {
        self.words
            .iter()
            .filter(|_| self.is_only_data())
            .map(|word| word.text.as_str())
            .collect()
    }

    pub fn changes_directory_to(&self) -> Option<String> {
        let (program, args) = self.after_keywords_and_assignments().split_first()?;
        if !matches!(program.text.as_str(), "cd" | "pushd") {
            return None;
        }
        let target = args
            .iter()
            .find(|word| word.text == "-" || !word.text.starts_with('-'));
        Some(target.map_or_else(|| String::from("~"), |word| word.text.clone()))
    }

    pub fn substitutions(&self) -> Vec<Pipeline> {
        self.substitutions_it_runs()
            .flat_map(|command| pipelines(command))
            .collect()
    }
}

pub const SCRIPT_WRITES: [&str; 8] = [
    ".write_text(",
    ".write_bytes(",
    "writeFileSync(",
    "appendFileSync(",
    "File.write(",
    "shutil.copy",
    "os.remove(",
    "unlinkSync(",
];
pub const OPEN_WRITE_MODES: [&str; 10] = ["w", "wb", "wt", "w+", "a", "ab", "a+", "x", "r+", "rb+"];

fn in_work_tree(path: &str, workspace: Option<&Path>) -> bool {
    if path.starts_with("/dev/") || path.starts_with("&") {
        return false;
    }
    if !path.starts_with('/') && !path.starts_with('~') {
        return true;
    }
    workspace.is_none_or(|workspace| Path::new(path).starts_with(workspace))
}

fn script_writes(code: &str) -> bool {
    SCRIPT_WRITES.iter().any(|call| code.contains(call))
        || code.match_indices("open(").any(|(at, _)| {
            let call = &code[at..];
            let end = call.find(')').unwrap_or(call.len());
            OPEN_WRITE_MODES.iter().any(|mode| {
                call[..end].contains(&format!("'{mode}'"))
                    || call[..end].contains(&format!("\"{mode}\""))
            })
        })
}

fn short_flag_has(word: &Word, letter: char) -> bool {
    !word.quoted
        && word.text.starts_with('-')
        && !word.text.starts_with("--")
        && word
            .text
            .chars()
            .skip(1)
            .take_while(|c| c.is_ascii_alphabetic())
            .any(|c| c == letter)
}

impl Simple {
    fn operands(&self) -> Vec<&Word> {
        self.command_words()
            .iter()
            .skip(1)
            .filter(|word| word.quoted || !(word.text.starts_with('-') && word.text.len() > 1))
            .collect()
    }

    pub fn writes_file(&self, workspace: Option<&Path>) -> bool {
        let redirected = self.redirects.iter().any(|(op, target)| {
            op.contains('>')
                && target
                    .as_ref()
                    .is_some_and(|path| in_work_tree(&path.text, workspace))
        });
        if redirected {
            return true;
        }
        let words = self.command_words();
        let Some(program) = words.first().map(program_of) else {
            return false;
        };
        let args = &words[1..];
        if program == "perl" && args.iter().any(|word| short_flag_has(word, 'i')) {
            return true;
        }
        if let Some(script) = self.inline_script() {
            return script_writes(&script.code);
        }
        let operands = self.operands();
        let any_inside =
            |paths: &[&Word]| paths.iter().any(|word| in_work_tree(&word.text, workspace));
        match program.as_str() {
            "tee" | "rm" | "touch" => any_inside(&operands),
            "cp" | "mv" | "install" => {
                operands.len() > 1 && any_inside(&operands[operands.len() - 1..])
            }
            "sed" => args
                .iter()
                .any(|word| short_flag_has(word, 'i') || word.text.starts_with("--in-place")),
            "patch" => true,
            "git" => {
                operands.first().is_some_and(|sub| sub.text == "apply")
                    && !args.iter().any(|word| {
                        matches!(word.text.as_str(), "--check" | "--stat" | "--numstat")
                    })
            }
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmitCommand(Vec<String>);

impl SubmitCommand {
    pub fn as_logged(logged: &str) -> Option<SubmitCommand> {
        let words: Vec<String> = pipelines(logged)
            .into_iter()
            .next()?
            .commands
            .into_iter()
            .next()?
            .command_words()
            .iter()
            .map(|word| word.text.clone())
            .collect();
        (!words.is_empty()).then_some(SubmitCommand(words))
    }

    pub fn runs(&self, pipeline: &Pipeline) -> bool {
        pipeline.commands.first().is_some_and(|simple| {
            let words = simple.command_words();
            words.len() >= self.0.len()
                && words
                    .iter()
                    .zip(&self.0)
                    .all(|(word, said)| &word.text == said)
        })
    }
}

const LEADING_KEYWORDS: [&str; 10] = [
    "do", "then", "else", "elif", "if", "while", "until", "!", "{", "time",
];
const SHELLS: [&str; 4] = ["bash", "sh", "zsh", "dash"];
const TIME_FLAG: &str = "-p";
const TEST_OPENS: &str = "[[";
const TEST_CLOSES: &str = "]]";

fn is_duration(text: &str) -> bool {
    let number = text.strip_suffix(['s', 'm', 'h', 'd']).unwrap_or(text);
    is_number(number)
}

pub fn writes_file(command: &str, workspace: Option<&Path>) -> bool {
    pipelines(command).iter().any(|pipeline| {
        pipeline
            .commands
            .iter()
            .any(|simple| simple.writes_file(workspace))
    })
}

pub fn normalize_code(code: &str, interpreter: &str) -> String {
    let chars: Vec<char> = code.chars().collect();
    let hash_comments = interpreter != "node";
    let slash_comments = matches!(interpreter, "node" | "php");
    let mut out = String::new();
    let mut at = 0;
    let mut space = false;
    let push = |out: &mut String, space: &mut bool, text: &str| {
        if *space && !out.is_empty() {
            out.push(' ');
        }
        *space = false;
        out.push_str(text);
    };
    while let Some(&c) = chars.get(at) {
        let next = chars.get(at + 1).copied();
        if c.is_whitespace() {
            space = true;
            at += 1;
        } else if (hash_comments && c == '#') || (slash_comments && c == '/' && next == Some('/')) {
            while chars.get(at).is_some_and(|c| *c != '\n') {
                at += 1;
            }
            space = true;
        } else if matches!(c, '\'' | '"' | '`') {
            let triple = chars.get(at + 1) == Some(&c) && chars.get(at + 2) == Some(&c);
            at += if triple { 3 } else { 1 };
            loop {
                match chars.get(at) {
                    None => break,
                    Some('\\') => at += 2,
                    Some(found) if *found == c => {
                        if !triple {
                            at += 1;
                            break;
                        }
                        if chars.get(at + 1) == Some(&c) && chars.get(at + 2) == Some(&c) {
                            at += 3;
                            break;
                        }
                        at += 1;
                    }
                    Some(_) => at += 1,
                }
            }
            push(&mut out, &mut space, "<str>");
        } else if c.is_ascii_digit()
            && !out
                .chars()
                .last()
                .is_some_and(|last| !space && (last.is_alphanumeric() || last == '_'))
        {
            while chars
                .get(at)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '_')
            {
                at += 1;
            }
            push(&mut out, &mut space, "<n>");
        } else {
            let mut text = String::new();
            text.push(c);
            push(&mut out, &mut space, &text);
            at += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{normalize_code, pipelines};

    fn shapes(command: &str) -> Vec<String> {
        pipelines(command)
            .iter()
            .map(|pipeline| {
                pipeline
                    .commands
                    .iter()
                    .map(super::Simple::shape)
                    .collect::<Vec<_>>()
                    .join(" | ")
            })
            .collect()
    }

    #[test]
    fn a_command_keeps_its_program_subcommand_and_flags_and_hides_its_arguments() {
        assert_eq!(
            shapes("cargo test -p lane --test run"),
            ["cargo test -p <arg> --test <arg>"]
        );
        assert_eq!(
            shapes("/usr/bin/git log --oneline -5"),
            ["git log --oneline <n>"]
        );
        assert_eq!(
            shapes("cat src/a.rs tests/b.rs"),
            shapes("cat src/other.rs"),
            "a run of paths is one placeholder"
        );
        assert_eq!(
            shapes("git diff --stat=40 HEAD~1"),
            ["git diff --stat=<v> <path>"]
        );
        assert_ne!(shapes("git status"), shapes("git log"));
        assert_eq!(
            shapes("RUST_LOG=debug cargo run"),
            shapes("cargo run"),
            "variables set for one run are not part of its shape"
        );
    }

    #[test]
    fn a_line_splits_at_and_or_and_semicolons_and_keeps_pipes_together() {
        assert_eq!(
            shapes("cd /work && grep -rn 'fn main' src | head -n 20; echo done"),
            [
                "cd <path>",
                "grep -rn <str> <arg> | head -n <n>",
                "echo done"
            ]
        );
        assert_eq!(
            shapes("make 2>&1 > out.log || true"),
            ["make 2>&1 ><path>", "true"]
        );
    }

    #[test]
    fn a_heredoc_body_belongs_to_its_command_and_its_lines_are_not_commands() {
        let found =
            pipelines("python3 - <<'EOF'\nimport json\nprint(json.load(open('x')))\nEOF\nls");
        assert_eq!(found.len(), 2);
        let script = found[0].commands[0].inline_script().unwrap();
        assert_eq!(script.interpreter, "python");
        assert_eq!(script.code, "import json\nprint(json.load(open('x')))");
        assert_eq!(found[1].commands[0].shape(), "ls");
    }

    #[test]
    fn an_interpreter_given_code_inline_is_a_script_and_one_given_a_file_is_not() {
        let script = |command: &str| {
            pipelines(command)
                .first()
                .and_then(|pipeline| pipeline.commands[0].inline_script())
        };
        assert_eq!(script("python -c 'print(1)'").unwrap().code, "print(1)");
        assert_eq!(
            script("node -e \"console.log(2)\"").unwrap().interpreter,
            "node"
        );
        assert_eq!(
            script("python3.12 <<EOF\nprint(3)\nEOF").unwrap().code,
            "print(3)"
        );
        assert!(script("python3 -m unittest -v tests/test_a.py").is_none());
        assert!(script("python3 tool.py <<EOF\nx\nEOF").is_none());
        assert!(script("cat <<EOF\nnot code\nEOF").is_none());
    }

    #[test]
    fn code_differing_only_in_literals_whitespace_and_comments_normalizes_alike() {
        let one = normalize_code(
            "import json\n# look at unit 12\nd = json.load(open('a.json'))\nprint(d['x'][12])",
            "python",
        );
        let two = normalize_code(
            "import json\nd = json.load(open(\"b.json\"))\n\n  print(d[\"y\"][3])",
            "python",
        );
        assert_eq!(one, two);
        assert_eq!(
            one,
            "import json d = json.load(open(<str>)) print(d[<str>][<n>])"
        );
        assert_ne!(one, normalize_code("import csv", "python"));
        assert_eq!(normalize_code("x2 = 2", "python"), "x2 = <n>");
        assert_eq!(
            normalize_code("s = \"\"\"a\nb\"\"\"", "python"),
            "s = <str>"
        );
    }

    #[test]
    fn a_redirect_into_the_work_tree_writes_and_one_to_dev_null_or_a_stream_does_not() {
        let writes = |command: &str| super::writes_file(command, None);
        assert!(writes("cat >src/toy/x.py <<'EOF'\nx = 1\nEOF"));
        assert!(writes("echo hi >> notes.txt"));
        assert!(writes("make &> build.log"));
        assert!(writes("make 2> errors.txt"));
        assert!(!writes("ls missing 2>/dev/null"));
        assert!(!writes("make 2>&1 | tail"));
        assert!(!writes("make > /dev/null"));
        assert!(!writes("make &>/dev/null"));
        assert!(!writes("echo 'a > b.txt'"));
        assert!(!writes("grep -c \">\" src/lib.rs"));
    }

    #[test]
    fn a_redirect_outside_a_known_work_tree_does_not_write_in_it() {
        let work = std::path::Path::new("/w/t1");
        assert!(super::writes_file(
            "cat > /w/t1/src/a.py <<EOF\nx\nEOF",
            Some(work)
        ));
        assert!(!super::writes_file(
            "cat > /tmp/scratch.txt <<EOF\nx\nEOF",
            Some(work)
        ));
        assert!(super::writes_file("echo x > src/a.py", Some(work)));
    }

    #[test]
    fn tee_sed_i_perl_i_cp_mv_rm_and_patches_write() {
        let writes = |command: &str| super::writes_file(command, None);
        assert!(writes("echo x | tee src/a.py"));
        assert!(!writes("make | tee /dev/null"));
        assert!(writes("sed -i 's/a/b/' src/a.py"));
        assert!(writes("sed -E -i.bak 's/a/b/' src/a.py"));
        assert!(writes("sed --in-place 's/a/b/' src/a.py"));
        assert!(!writes("sed -n '1,5p' src/a.py"));
        assert!(!writes("sed 's/i/j/' src/a.py"));
        assert!(writes("perl -pi -e 's/a/b/' src/a.py"));
        assert!(!writes("perl -ne 'print' src/a.py"));
        assert!(writes("cp /tmp/a.py src/a.py"));
        assert!(!writes("cp src/a.py /dev/null"));
        assert!(writes("mv src/a.py src/b.py"));
        assert!(writes("rm -f src/a.py"));
        assert!(writes("git apply fix.patch"));
        assert!(!writes("git apply --check fix.patch"));
        assert!(!writes("git status"));
        assert!(writes("patch -p1 < fix.patch"));
    }

    #[test]
    fn an_inline_script_that_opens_a_file_for_writing_writes() {
        let writes = |command: &str| super::writes_file(command, None);
        assert!(writes(
            "python3 - <<'EOF'\nopen('src/a.py', 'w').write('x')\nEOF"
        ));
        assert!(writes(
            "python3 -c \"open('a', mode=\\\"a\\\").write('x')\""
        ));
        assert!(writes(
            "python3 <<EOF\nfrom pathlib import Path\nPath('a').write_text('x')\nEOF"
        ));
        assert!(writes("node -e \"require('fs').writeFileSync('a', 'x')\""));
        assert!(!writes(
            "python3 - <<'EOF'\nprint(open('src/a.py').read())\nEOF"
        ));
        assert!(!writes(
            "python3 -c \"import json; print(json.load(open('a.json')))\""
        ));
    }

    #[test]
    fn cat_head_tail_and_sed_n_read_their_file_operands() {
        let reads = |command: &str| {
            pipelines(command)
                .iter()
                .flat_map(|pipeline| &pipeline.commands)
                .filter_map(|simple| super::Scope::default().ran(simple))
                .flat_map(|ran| ran.reads())
                .collect::<Vec<_>>()
        };
        assert_eq!(reads("cat a.rs b.rs"), ["a.rs", "b.rs"]);
        assert_eq!(reads("head -n 40 src/lib.rs"), ["src/lib.rs"]);
        assert_eq!(reads("sed -n '10,20p' src/main.rs"), ["src/main.rs"]);
        assert_eq!(reads("sed -i 's/a/b/' src/main.rs"), Vec::<String>::new());
        assert_eq!(reads("cat > out.txt <<EOF\nx\nEOF"), Vec::<String>::new());
        assert_eq!(reads("git log | tail -5"), Vec::<String>::new());
    }

    #[test]
    fn a_command_is_told_with_the_folder_its_shell_is_in() {
        let top = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(top.path().join("a/b")).unwrap();
        let folders = |command: &str| {
            super::everything_ran_from(command, top.path())
                .into_iter()
                .filter(|found| found.ran.program == "here")
                .map(|found| {
                    let folder = found.folder?;
                    let below = folder.strip_prefix(top.path()).unwrap();
                    Some(below.display().to_string())
                })
                .collect::<Vec<_>>()
        };
        for (command, told) in [
            ("here", vec![Some("")]),
            ("cd a && here; cd b; here", vec![Some("a"), Some("a/b")]),
            ("(cd a && here); here", vec![Some("a"), Some("")]),
            ("cd a && here & here", vec![Some("a"), Some("")]),
            ("cd a; cd b && here & here", vec![Some("a/b"), Some("a")]),
            ("(cd a); (here)", vec![Some("")]),
            (
                "cd a; (cd b; (here); here); here",
                vec![Some("a/b"), Some("a/b"), Some("a")],
            ),
            ("bash -c 'cd a && here'; here", vec![Some("a"), Some("")]),
            ("echo $(cd a && here); here", vec![Some("a"), Some("")]),
            ("cd a | cat; here", vec![Some("")]),
            ("at=a; cd $at && here", vec![Some("a")]),
            ("cd \"$UNKNOWN\"; here", vec![None]),
            ("cd a; cd -; here", vec![None]),
            ("env -C a here; here", vec![None, Some("")]),
            ("pushd a; here; popd; here", vec![Some("a"), None]),
        ] {
            let told: Vec<Option<String>> = told
                .into_iter()
                .map(|folder| folder.map(str::to_owned))
                .collect();
            assert_eq!(folders(command), told, "{command}");
        }
    }

    #[test]
    fn what_ran_is_found_behind_keywords_wrappers_shells_and_substitutions() {
        let ran = |command: &str| {
            super::everything_ran(&pipelines(command), super::Variables::new())
                .into_iter()
                .map(|ran| ran.program)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ran("until ! grep -q x a.log; do sleep 5; done"),
            ["grep", "sleep", "done"]
        );
        assert_eq!(ran("timeout -k 5 10m nohup /bin/sleep 5"), ["sleep"]);
        for wrapped in [
            "timeout -s KILL 600 sleep 5",
            "timeout --signal KILL --kill-after 5 10m sleep 5",
            "timeout --signal=KILL 600 sleep 5",
            "timeout -v -sKILL 600 sleep 5",
            "env -i -u HOME A=1 sleep 5",
            "env -C /tmp sleep 5",
            "exec -a other sleep 5",
            "nice -n 10 sleep 5",
        ] {
            assert_eq!(ran(wrapped), ["sleep"], "{wrapped}");
        }
        assert_eq!(ran("timeout -s"), [""; 0]);
        assert_eq!(
            ran("timeout 60 bash -lc 'sleep 5 && tail a.log'"),
            ["bash", "sleep", "tail"]
        );
        assert_eq!(ran("bash <<'EOF'\nsleep 5\nEOF"), ["bash", "sleep"]);
        assert_eq!(
            ran("last=$(tail -1 a.log); echo \"$(head -1 $(ls))\" `pwd`"),
            ["tail", "echo", "head", "ls", "pwd"]
        );
        assert_eq!(ran("git commit -m 'sleep 5'"), ["git"]);
        assert_eq!(ran("echo $HOME '$(' $"), ["echo"]);
        assert_eq!(
            ran("echo \"$(grep -c \"a b)\" \"$(ls)\")\"; pwd"),
            ["echo", "grep", "ls", "pwd"]
        );
        assert_eq!(
            ran("git commit -m \"$(cat <<'EOF'\ndon't :(\nEOF\n)\"; pwd"),
            ["git", "cat", "pwd"]
        );
        for only_text in [
            "git commit -m 'Stop the `sleep 60` loop'",
            "git commit -m \"Stop the \\`sleep 60\\` loop\"",
            "git commit -m 'Stop $(sleep 60)'",
            "git commit -m \"Stop \\$(sleep 60)\"",
            "git commit -m \\`sleep 60\\`",
        ] {
            assert_eq!(ran(only_text), ["git"], "{only_text}");
        }
        assert_eq!(
            ran("git commit -m \"Stop `sleep 60`\""),
            ["git", "sleep"],
            "double quotes leave backticks live"
        );
    }

    #[test]
    fn a_variable_set_earlier_in_the_call_is_put_in_where_the_shell_would() {
        let args = |command: &str| {
            super::everything_ran(&pipelines(command), super::Variables::new())
                .into_iter()
                .flat_map(|ran| ran.args.into_iter().chain(ran.read_from))
                .collect::<Vec<_>>()
        };
        assert_eq!(args("d=/a; f=$d/b; cat \"$f\" ${f}c"), ["/a/b", "/a/bc"]);
        assert_eq!(args("export f=/a; cat < $f"), ["/a"]);
        assert_eq!(args("f=/a bash -c 'cat $f'"), ["-c", "cat $f", "/a"]);
        assert_eq!(args("f=/a; f=/b; cat $f"), ["/b"]);
        assert_eq!(args("f=/a; cat '$f' \\$f \"\\$f\""), ["$f", "$f", "$f"]);
        assert_eq!(
            args("cat $f ${f:-x}; f=/a"),
            ["$f", "${f:-x}"],
            "a variable not set yet stays as written"
        );
        assert_eq!(args("f=/a cat $f; cat $f"), ["$f", "$f"]);
    }

    #[test]
    fn a_variable_is_split_where_sh_would_split_it() {
        for command in [
            "f='a b'; printf '<%s>' $f",
            "f='a b'; printf '<%s>' \"$f\" '$f'",
            "f=' a  b\n\tc '; printf '<%s>' x$f\"y z\"$f",
            "f='a b'; printf '<%s>' \"$f\"$f'c d'",
            "f=; printf '<%s>' x $f \"$f\" ''$f \"\"",
            "f=a; printf '<%s>' $f/b ${f}c \"a b\"",
        ] {
            let ran = super::everything_ran(&pipelines(command), super::Variables::new());
            let words = &ran[0].args_as_sh_splits_them[1..];
            let split: String = words.iter().map(|word| format!("<{word}>")).collect();
            let by_sh = std::process::Command::new("sh")
                .args(["-c", command])
                .output()
                .unwrap();
            assert_eq!(split, String::from_utf8(by_sh.stdout).unwrap(), "{command}");
        }
    }

    #[test]
    fn a_command_names_its_operands_and_flag_values_but_not_a_pattern_or_printed_text() {
        let named = |command: &str| {
            super::Scope::default()
                .ran(&pipelines(command)[0].commands[0])
                .unwrap()
                .paths_named
        };
        assert_eq!(named("ls -t out"), ["out"]);
        assert_eq!(named("tool --in=out x"), ["out", "x"]);
        assert_eq!(named("grep -rn -A 3 FAILED out"), ["3", "out"]);
        assert_eq!(named("grep -rn 463 out"), ["out"]);
        assert_eq!(named("grep -rl \"65\" out"), ["out"]);
        assert_eq!(named("grep -rnA 3 463 out"), ["3", "out"]);
        assert_eq!(named("grep -rn -A3 463 out"), ["out"]);
        assert_eq!(named("rg --max-depth 1 101 out"), ["1", "out"]);
        for one_path in [
            "grep -rne FAILED out",
            "grep -rn -e FAILED -e '-x=y' out",
            "grep --regexp FAILED out",
            "grep --regexp=FAILED out",
            "grep --regexp=\"FAILED\" out",
            "grep --files-with-matches FAILED out",
            "grep --count -- '-x' out",
            "grep -c -- -x out",
            "grep -c \"--\" -x out",
            "grep -- -e out",
            "grep x -- out",
            "grep -e x -- out",
            "grep -e -- out",
            "grep -e -- -- out",
            "git grep -c -- -x out",
            "git grep -- -e out",
            "git grep -- -x -- out",
            "git grep x -- out",
            "git grep -e x -- out",
            "git grep -e -- out",
            "git grep -e -- -- out",
            "rg --files out",
        ] {
            assert_eq!(named(one_path), ["out"], "{one_path}");
        }
        assert_eq!(
            named("grep -rn --include='*.md' FAILED out"),
            ["*.md", "out"]
        );
        assert_eq!(named("rg -t rust FAILED out"), ["rust", "out"]);
        assert_eq!(named("grep -f patterns out"), ["patterns", "out"]);
        for dashed_path in [
            "grep x -- --a=b out",
            "grep -- -x --a=b out",
            "grep -e x -- --a=b out",
            "git grep x -- --a=b out",
            "git grep -- -x --a=b out",
            "git grep -e x -- --a=b out",
            "git log -S x -- --a=b out",
        ] {
            assert_eq!(named(dashed_path), ["--a=b", "out"], "{dashed_path}");
        }
        assert_eq!(named("tool -- --in=out"), ["out"]);
        assert_eq!(named("git commit -m x -- -m out"), ["-m", "out"]);
        assert_eq!(named("rg out"), Vec::<String>::new());
        assert_eq!(named("echo out"), Vec::<String>::new());
        assert_eq!(named("do cat out"), ["out"]);
    }

    #[test]
    fn parentheses_left_open_many_times_are_read_without_starting_over_at_each() {
        for opens in ["((", "a=(", "$((", "(($(", "$(((", "$((($(", "f("] {
            let command = format!("{} git status", opens.repeat(60));
            assert!(!pipelines(&command).is_empty(), "{opens}");
        }
    }

    #[test]
    fn a_substituted_command_is_read_unless_single_quotes_keep_it_as_text() {
        let inside = |command: &str| -> Vec<String> {
            pipelines(command)[0].commands[0]
                .substitutions()
                .into_iter()
                .map(|pipeline| pipeline.text)
                .collect()
        };
        assert_eq!(
            inside("tail $(ls -t out | head -1)"),
            ["ls -t out | head -1"]
        );
        assert_eq!(inside("tail \"$(ls \"out\")\""), ["ls 'out'"]);
        assert_eq!(inside("X=`ls out`"), ["ls out"]);
        assert_eq!(inside("echo '$(ls out)'"), Vec::<String>::new());
        assert_eq!(inside("echo \"\\$(ls out)\""), Vec::<String>::new());
        assert_eq!(inside("echo $((1 + 2)) $("), Vec::<String>::new());
        assert_eq!(
            inside("cat <<EOF\nit's \"$(ls out)\" `pwd`\nEOF"),
            ["ls out", "pwd"]
        );
        for only_text in [
            "cat <<'EOF'\n$(ls out)\nEOF",
            "cat <<\"EOF\"\n`ls out`\nEOF",
            "cat <<\\EOF\n$(ls out)\nEOF",
            "cat <<EOF\n\\$(ls out) \\`ls out\\`\nEOF",
        ] {
            assert_eq!(inside(only_text), Vec::<String>::new(), "{only_text}");
        }
    }
}

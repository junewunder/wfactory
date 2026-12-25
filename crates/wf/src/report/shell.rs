use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

mod exit;
pub mod git;
mod places;
mod public;

pub use exit::{ToldByExit, told_by_exit};
pub use places::{Placed, is_complete, placed, words_that_run};
pub use public::{PublicCommand, PublicShell};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Word(Word),
    Separator(Joint),
    Paren(Paren),
    Pipe,
    Redirect { op: String, takes_target: bool },
    Heredoc(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Joint {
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
    substitutions: Vec<String>,
    variables: Vec<VariableUse>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct VariableUse {
    name: String,
    at: Range<usize>,
    in_double_quotes: bool,
}

pub type Variables = BTreeMap<String, String>;

impl Word {
    fn parts<'a>(&'a self, variables: &'a Variables) -> Vec<WordPart<'a>> {
        let mut parts = Vec::new();
        let mut copied = 0;
        for used in &self.variables {
            if let Some(value) = variables.get(&used.name) {
                parts.push(WordPart::Whole(&self.text[copied..used.at.start]));
                parts.push(if used.in_double_quotes {
                    WordPart::Whole(value)
                } else {
                    WordPart::SplitBySh(value)
                });
                copied = used.at.end;
            }
        }
        parts.push(WordPart::Whole(&self.text[copied..]));
        parts
    }

    fn expanded(&self, variables: &Variables) -> String {
        self.parts(variables)
            .into_iter()
            .map(|(WordPart::Whole(text) | WordPart::SplitBySh(text))| text)
            .collect()
    }

    fn split_by_sh(&self, variables: &Variables) -> Vec<String> {
        let mut words = Vec::new();
        let mut word = self.quoted.then(String::new);
        for part in self.parts(variables) {
            let pieces: Vec<&str> = match part {
                WordPart::Whole(text) => vec![text],
                WordPart::SplitBySh(value) => value.split(SH_SPLITS_AT).collect(),
            };
            for (at, piece) in pieces.into_iter().enumerate() {
                if at > 0 {
                    words.extend(word.take());
                }
                if !piece.is_empty() {
                    word.get_or_insert_default().push_str(piece);
                }
            }
        }
        words.extend(word);
        words
    }
}

const SH_SPLITS_AT: [char; 3] = [' ', '\t', '\n'];

enum WordPart<'a> {
    Whole(&'a str),
    SplitBySh(&'a str),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Simple {
    words: Vec<Word>,
    heredoc: Option<String>,
    here_string: Option<String>,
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
    strip_tabs: bool,
    slot: usize,
}

struct Lexer {
    chars: Vec<char>,
    at: usize,
    tokens: Vec<Token>,
    bodies: Vec<String>,
    word: Option<Word>,
    pending: Vec<Pending>,
    data_since_paren: Option<usize>,
    in_a_test: bool,
    is_cut_off: bool,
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
            in_a_test: false,
            is_cut_off: false,
        }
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
                    TEST_OPENS => self.in_a_test = true,
                    TEST_CLOSES => self.in_a_test = false,
                    _ => {}
                }
            }
            self.tokens.push(Token::Word(word));
        }
    }

    fn open_paren(&mut self, already_open: usize) {
        let follows_a_word = self.word.is_some();
        if let Some(word) = &mut self.word {
            word.is_data |= !is_assignment(word);
        }
        self.end_word();
        if follows_a_word || self.peek(1) == Some('(') {
            self.data_since_paren.get_or_insert(already_open);
        }
    }

    fn close_paren(&mut self, still_open: usize) {
        self.end_word();
        if self.data_since_paren == Some(still_open) {
            self.data_since_paren = None;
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
        self.at += 2;
        self.word().quoted = true;
        while let Some(c) = self.peek(0) {
            self.at += 1;
            match c {
                '\'' => return,
                '\\' => {
                    self.word().text.push('\\');
                    if let Some(escaped) = self.peek(0) {
                        self.at += 1;
                        self.word().text.push(escaped);
                    }
                }
                c => self.word().text.push(c),
            }
        }
        self.is_cut_off = true;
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
        let after_name = before_name + name.len();
        let closed = !braced || self.peek(after_name) == Some('}');
        if !is_variable_name(&name) || !closed {
            self.at += 1;
            self.word().text.push('$');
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
            at: start..word.text.len(),
            in_double_quotes,
        });
    }

    fn take_substitution(&mut self) {
        let start = self.at + 2;
        let mut inside = Lexer::new(std::mem::take(&mut self.chars), start);
        let closed = inside.scan_to_closing_paren();
        self.chars = inside.chars;
        self.at = inside.at;
        self.is_cut_off |= inside.is_cut_off || !closed;
        let script_end = if closed { self.at - 1 } else { self.at };
        let script: String = self.chars[start..script_end].iter().collect();
        let word = self.word();
        word.text.push_str("$(");
        word.text.push_str(&script);
        if closed {
            word.text.push(')');
            if !is_arithmetic(&script) {
                word.substitutions.push(script);
            }
        }
    }

    fn take_delimiter(&mut self) -> String {
        while matches!(self.peek(0), Some(' ' | '\t')) {
            self.at += 1;
        }
        let mut delimiter = String::new();
        while let Some(c) = self.peek(0) {
            match c {
                '\'' | '"' => {
                    self.at += 1;
                    delimiter.push_str(&self.take_until(c));
                }
                '\\' => self.at += 1,
                c if c.is_whitespace() || matches!(c, ';' | '&' | '|' | '<' | '>' | ')') => break,
                c => {
                    self.at += 1;
                    delimiter.push(c);
                }
            }
        }
        delimiter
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
            if let Some(slot) = self.bodies.get_mut(pending.slot) {
                *slot = body.join("\n");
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
            let delimiter = self.take_delimiter();
            let slot = self.bodies.len();
            self.bodies.push(String::new());
            self.pending.push(Pending {
                delimiter,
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

    fn run(mut self) -> (Vec<Token>, Vec<String>) {
        self.scan_all();
        (self.tokens, self.bodies)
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
                '#' if self.word.is_none() => {
                    while self.peek(0).is_some_and(|c| c != '\n') {
                        self.at += 1;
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
                        _ => self.end_word(),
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
                    self.word().text.push(c);
                }
            }
        }
        self.is_cut_off |= open > 0;
        false
    }
}

struct Part {
    pipeline: Pipeline,
    piped: bool,
    then: Joint,
    subshells: Vec<usize>,
}

#[derive(Default)]
struct Parts {
    parts: Vec<Part>,
    grouped: bool,
    subshells_open: Vec<usize>,
    subshells_seen: usize,
}

impl Parts {
    fn end_one(&mut self, commands: &mut Vec<Simple>, text: &mut Vec<String>, then: Joint) {
        let piped = commands.len() > 1;
        let taken: Vec<Simple> = std::mem::take(commands)
            .into_iter()
            .filter(|simple| !simple.words.is_empty())
            .collect();
        self.grouped |= then == Joint::Group;
        if !taken.is_empty() {
            self.parts.push(Part {
                pipeline: Pipeline {
                    text: text.join(" "),
                    commands: taken,
                },
                piped,
                then,
                subshells: self.subshells_open.clone(),
            });
        } else if let Some(last) = self.parts.last_mut() {
            last.then = last.then.max(then);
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
        .collect()
}

fn parts(command: &str) -> Parts {
    let (tokens, bodies) = Lexer::new(command.chars().collect(), 0).run();
    let mut found = Parts::default();
    let mut commands = vec![Simple::default()];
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
                found.end_one(&mut commands, &mut text, Joint::Group);
                match paren {
                    Paren::Opens => {
                        found.subshells_open.push(found.subshells_seen);
                        found.subshells_seen += 1;
                    }
                    Paren::Closes => {
                        found.subshells_open.pop();
                    }
                }
            }
            Token::Separator(then) => found.end_one(&mut commands, &mut text, then),
            Token::Pipe => {
                text.push(String::from("|"));
                commands.push(Simple::default());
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
                if op == "<<<" {
                    simple.here_string = target.map(|word| word.text);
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

fn is_arithmetic(script: &str) -> bool {
    script.starts_with('(') && script.ends_with(')')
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

fn assign(word: &Word, variables: &mut Variables) {
    if is_assignment(word)
        && let Some((name, value)) = word.expanded(variables).split_once('=')
    {
        variables.insert(name.to_owned(), value.to_owned());
    }
}

fn program_of(word: &Word) -> String {
    program_named(&word.text)
}

fn program_named(text: &str) -> String {
    text.rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(text)
        .to_owned()
}

fn is_subcommand(word: &Word) -> bool {
    !word.quoted
        && word.text.starts_with(|c: char| c.is_ascii_lowercase())
        && word
            .text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

fn is_number(text: &str) -> bool {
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

impl Simple {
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

    pub fn inline_script(&self) -> Option<InlineScript> {
        let words = self.command_words();
        let program = program_of(words.first()?);
        let (interpreter, code_flags): (&str, &[&str]) = if program.starts_with("python")
            && program["python".len()..]
                .chars()
                .all(|c| c.is_ascii_digit() || c == '.')
        {
            ("python", &["-c"])
        } else {
            match program.as_str() {
                "node" | "nodejs" => ("node", &["-e", "-p", "--eval", "--print"]),
                "ruby" => ("ruby", &["-e"]),
                "perl" => ("perl", &["-e", "-E"]),
                "php" => ("php", &["-r"]),
                _ => return None,
            }
        };
        let args = &words[1..];
        for (n, word) in args.iter().enumerate() {
            if code_flags.contains(&word.text.as_str()) {
                return args.get(n + 1).map(|code| InlineScript {
                    interpreter: interpreter.to_owned(),
                    code: code.text.clone(),
                });
            }
        }
        let first_operand = args
            .iter()
            .find(|word| !word.text.starts_with('-') || word.text == "-");
        let reads_stdin = first_operand.is_none_or(|word| word.text == "-");
        if !reads_stdin {
            return None;
        }
        self.heredoc
            .clone()
            .or_else(|| self.here_string.clone())
            .map(|code| InlineScript {
                interpreter: interpreter.to_owned(),
                code,
            })
    }

    pub fn reads(&self) -> Vec<String> {
        let words = self.command_words();
        let Some(program) = words.first().map(program_of) else {
            return Vec::new();
        };
        let args = &words[1..];
        let valued: &[&str] = match program.as_str() {
            "cat" | "less" | "bat" | "nl" => &[],
            "head" | "tail" => &["-n", "-c"],
            "sed" => &["-e", "-f", "-l"],
            _ => return Vec::new(),
        };
        if program == "sed" && !args.iter().any(|word| word.text == "-n") {
            return Vec::new();
        }
        let mut operands = Vec::new();
        let mut words = args.iter();
        while let Some(word) = words.next() {
            if valued.contains(&word.text.as_str()) {
                words.next();
            } else if !(word.text.starts_with('-') && word.text.len() > 1) {
                operands.push(word.text.clone());
            }
        }
        if program == "sed" && !args.iter().any(|word| word.text == "-e") && !operands.is_empty() {
            operands.remove(0);
        }
        operands.retain(|operand| operand != "-");
        operands
    }
}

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

fn search_patterns(args: &[Word]) -> Vec<&Word> {
    let no_operand_is_one = args.iter().any(|word| {
        short_flag_has(word, 'e')
            || short_flag_has(word, 'f')
            || long_flag_is(word, &["--regexp", "--file", "--files"])
    });
    let mut before: Option<&Word> = None;
    if no_operand_is_one {
        return args
            .iter()
            .filter(|word| {
                let follows_its_flag = before.is_some_and(takes_the_next_pattern);
                before = Some(word);
                follows_its_flag || long_flag_is(word, &["--regexp"])
            })
            .collect();
    }
    args.iter()
        .find(|word| {
            let is_a_flag_value = before.is_some_and(|flag| {
                takes_the_next_name(flag) || (is_number(&word.text) && takes_the_next_number(flag))
            });
            before = Some(word);
            !is_flag(word) && !is_a_flag_value
        })
        .into_iter()
        .collect()
}

fn paths_among(program: &str, args: &[Word], variables: &Variables) -> Vec<String> {
    let patterns = match program {
        "echo" | "printf" => return Vec::new(),
        "grep" | "egrep" | "fgrep" | "zgrep" | "rg" | "ag" => search_patterns(args),
        _ => Vec::new(),
    };
    let (flags, operands): (Vec<&Word>, Vec<&Word>) = args
        .iter()
        .filter(|word| !patterns.iter().any(|pattern| std::ptr::eq(*pattern, *word)))
        .partition(|word| is_flag(word));
    flags
        .iter()
        .filter_map(|word| {
            let flag = word.expanded(variables);
            flag.split_once('=').map(|(_, value)| value.to_owned())
        })
        .chain(operands.iter().map(|word| word.expanded(variables)))
        .collect()
}

impl Simple {
    fn after_keywords(&self) -> &[Word] {
        let words = self.command_words();
        let skip = words
            .iter()
            .take_while(|word| LEADING_KEYWORDS.contains(&word.text.as_str()))
            .count();
        &words[skip..]
    }

    pub fn program_and_arguments_after_keywords_and_assignments(&self) -> Vec<&str> {
        self.after_keywords()
            .iter()
            .skip_while(|word| is_assignment(word))
            .map(|word| word.text.as_str())
            .collect()
    }

    pub fn paths_named(&self) -> Vec<String> {
        let Some((program, args)) = self.after_keywords().split_first() else {
            return Vec::new();
        };
        paths_among(&program_of(program), args, &Variables::new())
    }

    pub fn changes_directory_to(&self) -> Option<String> {
        let (program, args) = self.after_keywords().split_first()?;
        if !matches!(program.text.as_str(), "cd" | "pushd") {
            return None;
        }
        let target = args
            .iter()
            .find(|word| word.text == "-" || !word.text.starts_with('-'));
        Some(target.map_or_else(|| String::from("~"), |word| word.text.clone()))
    }

    pub fn shell_variables_set(&self) -> Vec<(String, String)> {
        let assigned = match self.after_keywords().split_first() {
            None => self.words.as_slice(),
            Some((program, args)) if program.text == "export" => args,
            Some(_) => return Vec::new(),
        };
        assigned
            .iter()
            .filter(|word| is_assignment(word))
            .filter_map(|word| word.text.split_once('='))
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect()
    }

    pub fn substitutions(&self) -> Vec<Pipeline> {
        self.words
            .iter()
            .flat_map(|word| &word.substitutions)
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
const DECLARES: [&str; 5] = ["export", "declare", "local", "readonly", "typeset"];
const WRAPPERS: [&str; 6] = ["timeout", "nohup", "env", "command", "exec", "nice"];
const WRAPPER_FLAGS_WITH_A_VALUE: [(&str, &[&str]); 4] = [
    ("timeout", &["-s", "--signal", "-k", "--kill-after"]),
    ("env", &["-u", "--unset", "-C", "--chdir"]),
    ("exec", &["-a"]),
    ("nice", &["-n", "--adjustment"]),
];
const SHELLS: [&str; 4] = ["bash", "sh", "zsh", "dash"];
const TEST_OPENS: &str = "[[";
const TEST_CLOSES: &str = "]]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    pub program: String,
    pub args: Vec<String>,
    pub args_as_sh_splits_them: Vec<String>,
    pub paths_named: Vec<String>,
    pub read_from: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RanIn {
    pub ran: Ran,
    pub folder: Option<PathBuf>,
}

type IsThere = fn(&Path) -> bool;

fn is_named_plainly(folder: &Path) -> bool {
    folder.components().all(|part| {
        let name = part.as_os_str().to_string_lossy();
        !name.starts_with('-') && !name.contains(['$', '`', '*', '?'])
    })
}

struct Found {
    ran_in: RanIn,
    itself_in_step: Option<usize>,
}

impl Found {
    fn deeper(ran_in: RanIn) -> Found {
        Found {
            ran_in,
            itself_in_step: None,
        }
    }
}

struct Step<'a> {
    commands: &'a [Simple],
    subshells: &'a [usize],
    can_move_the_shell: bool,
}

impl<'a> Step<'a> {
    fn of(part: &'a Part) -> Step<'a> {
        Step {
            commands: &part.pipeline.commands,
            subshells: &part.subshells,
            can_move_the_shell: !part.piped && part.then != Joint::Background,
        }
    }
}

pub fn everything_ran(pipelines: &[Pipeline], variables: Variables) -> Vec<Ran> {
    let steps = pipelines.iter().map(|pipeline| Step {
        commands: &pipeline.commands,
        subshells: &[],
        can_move_the_shell: false,
    });
    ran_in_steps(steps, variables, None, Path::is_dir)
        .into_iter()
        .map(|found| found.ran_in.ran)
        .collect()
}

pub fn everything_ran_from(command: &str, folder: &Path) -> Vec<RanIn> {
    ran_by_text(
        command,
        Variables::new(),
        Some(folder.to_path_buf()),
        Path::is_dir,
    )
}

fn ran_by_text(
    command: &str,
    variables: Variables,
    folder: Option<PathBuf>,
    is_there: IsThere,
) -> Vec<RanIn> {
    let parts = parts(command).parts;
    ran_in_steps(parts.iter().map(Step::of), variables, folder, is_there)
        .into_iter()
        .map(|found| found.ran_in)
        .collect()
}

fn ran_in_steps<'a>(
    steps: impl Iterator<Item = Step<'a>>,
    mut variables: Variables,
    mut folder: Option<PathBuf>,
    is_there: IsThere,
) -> Vec<Found> {
    let mut everything = Vec::new();
    let mut open: &[usize] = &[];
    let mut folders_outside: Vec<Option<PathBuf>> = Vec::new();
    for (nth, step) in steps.enumerate() {
        let still_open = open
            .iter()
            .zip(step.subshells)
            .take_while(|(before, now)| before == now)
            .count();
        if let Some(outside) = folders_outside.drain(still_open..).next() {
            folder = outside;
        }
        folders_outside.resize(step.subshells.len(), folder.clone());
        open = step.subshells;
        for simple in step.commands {
            let (ran, assigned) = simple.ran(&variables);
            let script = ran.as_ref().and_then(|ran| simple.shell_script(ran));
            let only_assigns = ran.is_none();
            let next_folder = match &ran {
                Some(ran) if step.can_move_the_shell => {
                    ran.leaves_the_shell_in(folder.as_deref(), is_there)
                }
                _ => folder.clone(),
            };
            let its_folder = folder.clone().filter(|_| !simple.starts_elsewhere());
            everything.extend(ran.map(|ran| Found {
                ran_in: RanIn {
                    ran,
                    folder: its_folder.clone(),
                },
                itself_in_step: Some(nth),
            }));
            for substitution in simple.words.iter().flat_map(|word| &word.substitutions) {
                let ran = ran_by_text(substitution, variables.clone(), folder.clone(), is_there);
                everything.extend(ran.into_iter().map(Found::deeper));
            }
            if let Some(script) = script {
                let ran = ran_by_text(&script, assigned.clone(), its_folder, is_there);
                everything.extend(ran.into_iter().map(Found::deeper));
            }
            if only_assigns {
                variables = assigned;
            }
            folder = next_folder;
        }
    }
    everything
}

impl Ran {
    fn leaves_the_shell_in(&self, folder: Option<&Path>, is_there: IsThere) -> Option<PathBuf> {
        if !matches!(self.program.as_str(), "cd" | "pushd" | "popd") {
            return folder.map(Path::to_path_buf);
        }
        let target = self
            .args
            .iter()
            .find(|arg| *arg == "-" || !arg.starts_with('-'));
        let named = match (self.program.as_str(), target) {
            ("cd", None) => std::env::home_dir()?,
            (_, None) | ("popd", _) => return None,
            (_, Some(target)) => match target.strip_prefix('~') {
                Some("") => std::env::home_dir()?,
                Some(rest) => std::env::home_dir()?.join(rest.strip_prefix('/')?),
                None => PathBuf::from(target),
            },
        };
        let there = match folder {
            Some(folder) => folder.join(named),
            None if named.is_absolute() => named,
            None => return None,
        };
        is_there(&there).then_some(there)
    }
}

impl Simple {
    fn ran(&self, variables: &Variables) -> (Option<Ran>, Variables) {
        let mut assigned = variables.clone();
        let mut words = self.words.as_slice();
        while let Some((first, rest)) = words.split_first() {
            let keyword = !first.quoted && LEADING_KEYWORDS.contains(&first.text.as_str());
            if keyword || is_assignment(first) {
                assign(first, &mut assigned);
                words = rest;
                continue;
            }
            let program = program_named(&first.expanded(variables));
            if DECLARES.contains(&program.as_str()) {
                for word in rest {
                    assign(word, &mut assigned);
                }
                return (None, assigned);
            }
            if !WRAPPERS.contains(&program.as_str()) {
                let ran = Ran {
                    paths_named: paths_among(&program, rest, variables),
                    program,
                    args: rest.iter().map(|word| word.expanded(variables)).collect(),
                    args_as_sh_splits_them: rest
                        .iter()
                        .flat_map(|word| word.split_by_sh(variables))
                        .collect(),
                    read_from: self
                        .redirects
                        .iter()
                        .filter(|(op, _)| op.ends_with('<'))
                        .filter_map(|(_, target)| target.as_ref())
                        .map(|target| target.expanded(variables))
                        .collect(),
                };
                return (Some(ran), assigned);
            }
            words = after_what_the_wrapper_takes(&program, rest);
        }
        (None, assigned)
    }

    fn shell_script(&self, ran: &Ran) -> Option<String> {
        if !SHELLS.contains(&ran.program.as_str()) {
            return None;
        }
        let takes_script =
            |arg: &String| arg.starts_with('-') && !arg.starts_with("--") && arg.ends_with('c');
        match ran.args.iter().position(takes_script) {
            Some(flag) => ran.args.get(flag + 1).cloned(),
            None => self.heredoc.clone(),
        }
    }
}

fn after_what_the_wrapper_takes<'a>(wrapper: &str, mut words: &'a [Word]) -> &'a [Word] {
    let takes_a_value = |word: &Word| {
        WRAPPER_FLAGS_WITH_A_VALUE
            .iter()
            .any(|(name, flags)| *name == wrapper && flags.contains(&word.text.as_str()))
    };
    while let Some((first, rest)) = words.split_first()
        && (first.text.starts_with('-') || is_duration(&first.text))
    {
        words = if takes_a_value(first) {
            rest.get(1..).unwrap_or_default()
        } else {
            rest
        };
    }
    words
}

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
                .flat_map(|pipeline| pipeline.commands.iter().flat_map(super::Simple::reads))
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
        let named = |command: &str| pipelines(command)[0].commands[0].paths_named();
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
        assert_eq!(named("rg out"), Vec::<String>::new());
        assert_eq!(named("echo out"), Vec::<String>::new());
        assert_eq!(named("do cat out"), ["out"]);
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
    }
}

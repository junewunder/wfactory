mod block;
mod shell_calls;

use std::collections::BTreeMap;
use std::path::Path;

use super::super::{OPEN_WRITE_MODES, SCRIPT_WRITES, script_writes};
use block::Block;
pub(in crate::report::shell) use shell_calls::shell_calls_of_python;

const PYTHON: &str = "python";
const NODE: &str = "node";
const PHP: &str = "php";
const RUBY: &str = "ruby";
const OPEN: &str = "open";
const CHANGES_FOLDER: &str = "chdir";
const WRITES_TO_WHAT_IT_IS_CALLED_ON: [&str; 2] = [".write_text(", ".write_bytes("];
const REMOVES: [&str; 2] = ["os.remove(", "unlinkSync("];
const COPIES: &str = "shutil.copy";
const COPIES_BETWEEN_OPEN_FILES: &str = "shutil.copyfileobj(";
const NAMES_FOR_THE_PATH: [&str; 3] = ["file", "path", "filename"];
const NAMES_A_PATH: [&str; 3] = ["Path", "PurePath", "PosixPath"];
const JOINS_PATHS: [&str; 4] = [
    "os.path.join",
    "path.join",
    "posixpath.join",
    "path.resolve",
];
const HOME_OF_THE_PERSON: [&str; 2] = ["Path.home", "pathlib.Path.home"];
const PUTS_THE_HOME_IN: [&str; 2] = ["os.path.expanduser", "posixpath.expanduser"];
const PUTS_THE_HOME_IN_WHAT_IT_IS_CALLED_ON: &str = "expanduser";
const KEEPS_A_PATH: [&str; 3] = ["str", "os.fspath", "String"];
const MAY_STAND_BEFORE_A_REGEX: [&str; 4] = ["return", "typeof", "case", "in"];
const OPERATORS_THAT_END_IN_EQUALS: &str = "=!<>+-*/%&|^:?";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Target {
    File(String),
    Removed(String),
    Copy { from: Option<String>, to: String },
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Written {
    pub(super) targets: Vec<Target>,
    pub(super) something_not_named: bool,
    pub(super) moves_to_another_folder: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Name(String),
    Text(Option<String>),
    Mark(String),
    NewLine { indent: usize },
}

pub(super) fn written_by(code: &str, interpreter: &str, home: Option<&str>) -> Written {
    let mut lexer = Lexer {
        chars: code.chars().collect(),
        at: 0,
        interpreter,
        tokens: Vec::new(),
        lost_its_place: false,
    };
    lexer.scan();
    let lost_its_place = lexer.lost_its_place;
    let mut script = Script::of(lexer.tokens, interpreter);
    script.home = home.map(str::to_owned);
    script.follow();
    script.known.clear();
    script.written = Written::default();
    script.has_seen_every_change = true;
    script.follow();
    script.written.something_not_named |= lost_its_place && script_writes(code);
    script.written
}

struct Lexer<'a> {
    chars: Vec<char>,
    at: usize,
    interpreter: &'a str,
    tokens: Vec<Token>,
    lost_its_place: bool,
}

impl Lexer<'_> {
    fn peek(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.at + ahead).copied()
    }

    fn is_in_a_name(&self, c: char) -> bool {
        c.is_alphanumeric() || c == '_' || (c == '$' && [NODE, PHP].contains(&self.interpreter))
    }

    fn skip_the_line(&mut self) {
        while self.peek(0).is_some_and(|c| c != '\n') {
            self.at += 1;
        }
    }

    fn scan(&mut self) {
        let has_slash_comments = [NODE, PHP].contains(&self.interpreter);
        while let Some(c) = self.peek(0) {
            match c {
                '\n' => {
                    self.at += 1;
                    let indent = (0..)
                        .take_while(|ahead| matches!(self.peek(*ahead), Some(' ' | '\t')))
                        .count();
                    self.tokens.push(Token::NewLine { indent });
                }
                '\\' if self.peek(1) == Some('\n') => self.at += 2,
                c if c.is_whitespace() => self.at += 1,
                '#' if self.interpreter != NODE => self.skip_the_line(),
                '/' if has_slash_comments && self.peek(1) == Some('/') => self.skip_the_line(),
                '/' if has_slash_comments && self.peek(1) == Some('*') => {
                    self.at += 2;
                    while self.peek(0).is_some()
                        && !(self.peek(0) == Some('*') && self.peek(1) == Some('/'))
                    {
                        self.at += 1;
                    }
                    self.at += 2;
                }
                '/' if self.interpreter == NODE && self.may_begin_a_regex() => self.regex(),
                '\'' | '"' => self.text(c),
                '`' if self.interpreter == NODE => self.text(c),
                c if self.is_in_a_name(c) => {
                    let mut name = String::new();
                    while let Some(c) = self.peek(0).filter(|c| self.is_in_a_name(*c)) {
                        name.push(c);
                        self.at += 1;
                    }
                    self.tokens.push(Token::Name(name));
                }
                c => self.mark(c),
            }
        }
    }

    fn mark(&mut self, first: char) {
        let mut mark = String::from(first);
        self.at += 1;
        while OPERATORS_THAT_END_IN_EQUALS.contains(first) && self.peek(0) == Some('=') {
            mark.push('=');
            self.at += 1;
        }
        if mark == "=" && self.peek(0) == Some('>') {
            mark.push('>');
            self.at += 1;
        }
        self.tokens.push(Token::Mark(mark));
    }

    fn may_begin_a_regex(&self) -> bool {
        match self.tokens.last() {
            None | Some(Token::NewLine { .. }) => true,
            Some(Token::Text(_)) => false,
            Some(Token::Name(name)) => MAY_STAND_BEFORE_A_REGEX.contains(&name.as_str()),
            Some(Token::Mark(mark)) => !matches!(mark.as_str(), ")" | "]" | "}"),
        }
    }

    fn regex(&mut self) {
        self.at += 1;
        let mut in_a_class = false;
        while let Some(c) = self.peek(0).filter(|c| *c != '\n') {
            self.at += 1;
            match c {
                '\\' => self.at += 1,
                '[' => in_a_class = true,
                ']' => in_a_class = false,
                '/' if !in_a_class => {
                    self.tokens.push(Token::Text(None));
                    return;
                }
                _ => {}
            }
        }
        self.lost_its_place = true;
    }

    fn prefix(&mut self) -> String {
        let is_a_prefix = |name: &String| {
            name.len() <= 2 && name.chars().all(|c| "rbufRBUF".contains(c)) && !name.is_empty()
        };
        let stands_right_before = self
            .at
            .checked_sub(1)
            .is_some_and(|before| self.chars[before].is_ascii_alphabetic());
        match self.tokens.last() {
            Some(Token::Name(name)) if stands_right_before && is_a_prefix(name) => {
                let prefix = name.to_ascii_lowercase();
                self.tokens.pop();
                prefix
            }
            _ => String::new(),
        }
    }

    fn text(&mut self, quote: char) {
        let prefix = self.prefix();
        let is_long = quote != '`' && self.peek(1) == Some(quote) && self.peek(2) == Some(quote);
        let quotes = if is_long { 3 } else { 1 };
        self.at += quotes;
        let mut text = String::new();
        let mut is_known = true;
        loop {
            let Some(c) = self.peek(0) else {
                self.lost_its_place = true;
                break;
            };
            if (0..quotes).all(|ahead| self.peek(ahead) == Some(quote)) {
                self.at += quotes;
                break;
            }
            if c == '\n' && !is_long && quote != '`' {
                self.lost_its_place = true;
                break;
            }
            self.at += 1;
            if c != '\\' || prefix.contains('r') {
                text.push(c);
                if c == '\\'
                    && let Some(next) = self.peek(0)
                {
                    text.push(next);
                    self.at += 1;
                }
                continue;
            }
            let Some(escaped) = self.peek(0) else {
                continue;
            };
            self.at += 1;
            match escaped {
                '\n' => {}
                '\\' | '\'' | '"' | '`' | '/' => text.push(escaped),
                _ => is_known = false,
            }
        }
        let is_filled_in = (prefix.contains('f') && text.contains('{'))
            || (quote == '`' && text.contains("${"))
            || (self.interpreter == RUBY && text.contains("#{"))
            || (self.interpreter == PHP && quote == '"' && text.contains('$'));
        self.tokens
            .push(Token::Text((is_known && !is_filled_in).then_some(text)));
    }
}

struct Script {
    tokens: Vec<Token>,
    home: Option<String>,
    partner: Vec<Option<usize>>,
    opened_by: Vec<Option<usize>>,
    is_node: bool,
    is_python: bool,
    blocks: Vec<Block>,
    changes: Vec<Change>,
    has_seen_every_change: bool,
    known: BTreeMap<String, Value>,
    written: Written,
}

#[derive(Debug, Clone)]
struct Value {
    text: String,
    is_sure: bool,
}

#[derive(Debug, Clone)]
struct Change {
    name: String,
    at: usize,
    is_always_made: bool,
    is_declared: bool,
}

impl Script {
    fn of(tokens: Vec<Token>, interpreter: &str) -> Script {
        let mut partner = vec![None; tokens.len()];
        let mut opened_by = vec![None; tokens.len()];
        let mut open: Vec<usize> = Vec::new();
        for (at, token) in tokens.iter().enumerate() {
            let Token::Mark(mark) = token else {
                opened_by[at] = open.last().copied();
                continue;
            };
            if matches!(mark.as_str(), ")" | "]" | "}")
                && let Some(opener) = open.pop()
            {
                partner[at] = Some(opener);
                partner[opener] = Some(at);
            }
            opened_by[at] = open.last().copied();
            if matches!(mark.as_str(), "(" | "[" | "{") {
                open.push(at);
            }
        }
        let mut script = Script {
            tokens,
            home: None,
            partner,
            opened_by,
            is_node: interpreter == NODE,
            is_python: interpreter == PYTHON,
            blocks: Vec::new(),
            changes: Vec::new(),
            has_seen_every_change: false,
            known: BTreeMap::new(),
            written: Written::default(),
        };
        script.blocks = block::blocks_of(&script);
        script
    }

    fn is_mark(&self, at: usize, mark: &str) -> bool {
        matches!(self.tokens.get(at), Some(Token::Mark(found)) if found == mark)
    }

    fn name_at(&self, at: usize) -> Option<&str> {
        match self.tokens.get(at)? {
            Token::Name(name) => Some(name),
            _ => None,
        }
    }

    fn is_before(&self, at: usize, mark: &str) -> bool {
        at.checked_sub(1)
            .is_some_and(|before| self.is_mark(before, mark))
    }

    fn follow(&mut self) {
        for at in 0..self.tokens.len() {
            if self.is_mark(at, "=>") {
                self.forgets_what_an_arrow_takes(at);
            }
            if self.is_python && self.partner[at].is_some_and(|end| end > at) {
                self.forgets_what_a_comprehension_takes(at);
            }
            let Some(name) = self.name_at(at).map(str::to_owned) else {
                continue;
            };
            if !self.is_before(at, ".") {
                self.sets(at, &name);
            }
            if self.is_mark(at + 1, "(")
                && let Some(end) = self.partner[at + 1]
            {
                self.calls(at, &name, at + 2..end);
            }
        }
    }

    fn forgets(&mut self, names: std::ops::Range<usize>) {
        for at in names {
            if let Some(name) = self.name_at(at).map(str::to_owned) {
                self.known.remove(&name);
            }
        }
    }

    fn changed(&mut self, at: usize, name: &str, is_always_made: bool, is_declared: bool) {
        if !self.has_seen_every_change {
            self.changes.push(Change {
                name: name.to_owned(),
                at,
                is_always_made,
                is_declared,
            });
        }
    }

    fn changes_all(&mut self, names: std::ops::Range<usize>) {
        for at in names.clone() {
            if let Some(name) = self.name_at(at).map(str::to_owned) {
                self.changed(at, &name, true, self.is_node);
            }
        }
        self.forgets(names);
    }

    fn forgets_what_a_comprehension_takes(&mut self, opener: usize) {
        let end = self.partner[opener].unwrap_or(opener);
        for at in opener..end {
            if self.opened_by[at] == Some(opener) && self.name_at(at) == Some("for") {
                let named = (at..end)
                    .find(|at| self.name_at(*at) == Some("in"))
                    .unwrap_or(end);
                self.forgets(at..named);
            }
        }
    }

    fn is_the_same_whenever_it_is_read(&self, name: &str, read_at: usize) -> bool {
        let changes = || self.changes.iter().filter(|change| change.name == name);
        let innermost = |at: usize| {
            self.blocks
                .iter()
                .filter(|block| block.range.contains(&at))
                .min_by_key(|block| block.range.len())
        };
        let is_of_another_function = |change: &Change| {
            (self.is_python || change.is_declared)
                && self.blocks.iter().any(|block| {
                    block.runs_when_called
                        && block.range.contains(&change.at)
                        && !block.range.contains(&read_at)
                })
        };
        !self
            .blocks
            .iter()
            .filter(|block| block.may_run_again && block.range.contains(&read_at))
            .any(|block| {
                let is_set_on_each_run = changes().any(|change| {
                    change.is_always_made
                        && (block.range.start..read_at).contains(&change.at)
                        && innermost(change.at) == Some(block)
                });
                let is_changed_later = changes().any(|change| {
                    change.at > read_at
                        && (block.range.contains(&change.at)
                            || (block.runs_when_called && !is_of_another_function(change)))
                });
                is_changed_later && !(block.sets_anew && is_set_on_each_run)
            })
    }

    fn forgets_what_an_arrow_takes(&mut self, arrow: usize) {
        let Some(before) = arrow.checked_sub(1) else {
            return;
        };
        let from = if self.is_mark(before, ")") {
            self.partner[before].unwrap_or(before)
        } else {
            before
        };
        self.forgets(from..arrow);
    }

    fn until(&self, from: usize, ends: impl Fn(&Script, usize) -> bool) -> usize {
        (from..self.tokens.len())
            .find(|at| ends(self, *at) || matches!(self.tokens[*at], Token::NewLine { .. }))
            .unwrap_or(self.tokens.len())
    }

    fn sets(&mut self, at: usize, name: &str) {
        match name {
            "def" | "function" => {
                let opens = self.until(at, |script, at| script.is_mark(at, "("));
                if let Some(end) = self.partner.get(opens).copied().flatten() {
                    self.forgets(opens..end);
                }
            }
            "lambda" => {
                let end = self.until(at, |script, at| script.is_mark(at, ":"));
                self.forgets(at..end);
            }
            "for" => {
                let end = self.until(at, |script, at| {
                    matches!(script.name_at(at), Some("in" | "of")) || script.is_mark(at, "=")
                });
                let is_a_comprehension = self.is_python && self.opened_by[at].is_some();
                if !is_a_comprehension {
                    self.changes_all(at + 1..end);
                }
            }
            "as" => self.changes_all(at + 1..at + 2),
            _ if self.is_mark(at + 1, "=") => self.assigns(at, name),
            _ => {
                let changes = matches!(
                    self.tokens.get(at + 1),
                    Some(Token::Mark(mark)) if mark.len() > 1
                        && mark.ends_with('=')
                        && !matches!(mark.as_str(), "==" | "===" | "!=" | "!==" | "<=" | ">=")
                );
                if changes {
                    self.changed(at, name, true, false);
                    self.known.remove(name);
                }
            }
        }
    }

    fn assigns(&mut self, at: usize, name: &str) {
        let is_a_statement = match self.opened_by[at] {
            None => true,
            Some(opener) => self.is_node && self.is_mark(opener, "{"),
        };
        if !is_a_statement {
            if !self.is_python {
                self.changed(at, name, false, false);
                self.known.remove(name);
            }
            return;
        }
        let mut end = at + 2;
        while end < self.tokens.len() {
            let ends = matches!(self.tokens[end], Token::NewLine { .. }) && end > at + 2
                || self.is_mark(end, ";")
                || (self.is_node && (self.is_mark(end, ",") || self.is_mark(end, "}")));
            if ends {
                break;
            }
            end = match self.partner[end] {
                Some(partner) if partner > end => partner + 1,
                _ => end + 1,
            };
        }
        let begins = self.begins_its_statement(at);
        if !self.is_node && self.is_before(at, ",") {
            self.changes_all(begins..at + 1);
            return;
        }
        let is_declared =
            self.is_node && matches!(self.name_at(begins), Some("const" | "let" | "var"));
        let is_always_made = !self.is_node || is_declared || begins == at;
        self.changed(at, name, is_always_made, is_declared);
        let value = self.value(at + 2..end);
        let is_only_sometimes = self.known.contains_key(name) && self.may_be_skipped(at, begins);
        match value.filter(|_| !is_only_sometimes) {
            Some(value) => self.known.insert(name.to_owned(), value),
            None => self.known.remove(name),
        };
    }

    fn begins_its_statement(&self, at: usize) -> usize {
        (0..at)
            .rev()
            .find(|before| {
                matches!(self.tokens[*before], Token::NewLine { .. })
                    || self.is_mark(*before, ";")
                    || self.is_mark(*before, "{")
            })
            .map_or(0, |before| before + 1)
    }

    fn may_be_skipped(&self, at: usize, begins: usize) -> bool {
        if self.is_node {
            let is_declared = matches!(self.name_at(begins), Some("const" | "let" | "var"));
            return self.opened_by[at].is_some() || (begins != at && !is_declared);
        }
        let line = (0..at)
            .rev()
            .find(|before| matches!(self.tokens[*before], Token::NewLine { .. }));
        let is_indented = line.is_some_and(
            |line| matches!(self.tokens[line], Token::NewLine { indent } if indent > 0),
        );
        let line_begins = line.map_or(0, |line| line + 1);
        let follows_a_colon = (line_begins..at)
            .any(|before| self.opened_by[before].is_none() && self.is_mark(before, ":"));
        is_indented || follows_a_colon
    }

    fn calls(&mut self, at: usize, name: &str, given: std::ops::Range<usize>) {
        let begins = self.begins_the_expression(at);
        let called = format!("{}(", self.dotted(begins, at));
        if name == CHANGES_FOLDER {
            self.written.moves_to_another_folder = true;
        }
        let given = Given::of(self, given);
        if name == OPEN {
            self.opens(at, begins, &given);
            return;
        }
        let Some(write) = SCRIPT_WRITES.iter().find(|write| called.contains(*write)) else {
            return;
        };
        if WRITES_TO_WHAT_IT_IS_CALLED_ON.contains(write) {
            let path = self.value(begins..at.saturating_sub(1));
            self.writes(path);
        } else if *write == COPIES {
            if called.ends_with(COPIES_BETWEEN_OPEN_FILES) {
                return;
            }
            let from = given.nth(0).or(given.called(&["src"]));
            let to = given.nth(1).or(given.called(&["dst"]));
            let from = from.and_then(|from| self.value(from));
            match to.and_then(|to| self.value(to)) {
                Some(to) => {
                    let is_sure = to.is_sure && from.as_ref().is_none_or(|from| from.is_sure);
                    self.written.something_not_named |= !is_sure;
                    let from = from.map(|from| from.text);
                    self.written
                        .targets
                        .push(Target::Copy { from, to: to.text });
                }
                None => self.written.something_not_named = true,
            }
        } else {
            let path = given.nth(0).or(given.called(&NAMES_FOR_THE_PATH));
            let path = path.and_then(|path| self.value(path));
            if REMOVES.contains(write) {
                self.changes(path, Target::Removed);
            } else {
                self.writes(path);
            }
        }
    }

    fn opens(&mut self, at: usize, begins: usize, given: &Given) {
        let is_to_write = |range: Option<std::ops::Range<usize>>| {
            range.is_some_and(|mut range| range.any(|at| self.is_a_write_mode(at)))
        };
        let mode = given.called(&["mode", "flag"]);
        let is_a_method = self.is_before(at, ".");
        let names_only_the_mode = is_a_method
            && (is_to_write(given.nth(0)) && !is_to_write(given.nth(1))
                || given.nth(0).is_none() && is_to_write(mode.clone()));
        if names_only_the_mode {
            let path = self.value(begins..at.saturating_sub(1));
            self.writes(path);
        } else if is_to_write(given.nth(1)) || is_to_write(mode) {
            let path = given.nth(0).or(given.called(&NAMES_FOR_THE_PATH));
            let path = path.and_then(|path| self.value(path));
            self.writes(path);
        }
    }

    fn is_a_write_mode(&self, at: usize) -> bool {
        let text = match &self.tokens[at] {
            Token::Text(text) => text.as_ref(),
            Token::Name(name) => self.known.get(name).map(|value| &value.text),
            _ => None,
        };
        text.is_some_and(|text| OPEN_WRITE_MODES.contains(&text.as_str()))
    }

    fn writes(&mut self, path: Option<Value>) {
        self.changes(path, Target::File);
    }

    fn changes(&mut self, path: Option<Value>, target: fn(String) -> Target) {
        match path {
            Some(path) => {
                self.written.something_not_named |= !path.is_sure;
                self.written.targets.push(target(path.text));
            }
            None => self.written.something_not_named = true,
        }
    }

    fn begins_the_expression(&self, name: usize) -> usize {
        let mut begins = name;
        while self.is_before(begins, ".") {
            let mut before = begins - 1;
            while let Some(ends) = before.checked_sub(1) {
                match &self.tokens[ends] {
                    Token::Mark(mark) if matches!(mark.as_str(), ")" | "]") => {
                        let Some(opens) = self.partner[ends] else {
                            return begins;
                        };
                        before = opens;
                    }
                    Token::Name(_) => {
                        before = ends;
                        break;
                    }
                    Token::Text(_) if before == begins - 1 => {
                        before = ends;
                        break;
                    }
                    _ => break,
                }
            }
            if before == begins - 1 {
                return begins;
            }
            begins = before;
        }
        begins
    }

    fn dotted(&self, begins: usize, at: usize) -> String {
        let mut text = String::new();
        let mut next = begins;
        while next <= at {
            match &self.tokens[next] {
                Token::Name(name) => text.push_str(name),
                Token::Mark(mark) if mark == "." => text.push('.'),
                _ => {}
            }
            next = match self.partner[next] {
                Some(partner) if partner > next => partner + 1,
                _ => next + 1,
            };
        }
        text
    }

    fn value(&self, range: std::ops::Range<usize>) -> Option<Value> {
        let from = range.start;
        let (places, tokens): (Vec<usize>, Vec<&Token>) = self
            .tokens
            .get(range)?
            .iter()
            .enumerate()
            .filter(|(_, token)| !matches!(token, Token::NewLine { .. }))
            .map(|(nth, token)| (from + nth, token))
            .unzip();
        let mut expression = Expression {
            tokens: &tokens,
            places: &places,
            at: 0,
            script: self,
            is_sure: true,
        };
        let text = expression.sum()?;
        let is_sure = expression.is_sure;
        (expression.at == tokens.len()).then_some(Value { text, is_sure })
    }
}

struct Given {
    in_order: Vec<std::ops::Range<usize>>,
    by_name: Vec<(String, std::ops::Range<usize>)>,
}

impl Given {
    fn of(script: &Script, range: std::ops::Range<usize>) -> Given {
        let mut given = Given {
            in_order: Vec::new(),
            by_name: Vec::new(),
        };
        let opener = range.start.checked_sub(1);
        let mut begins = range.start;
        for at in range.clone().chain([range.end]) {
            let ends =
                at == range.end || (script.is_mark(at, ",") && script.opened_by[at] == opener);
            if !ends {
                continue;
            }
            let first = (begins..at)
                .find(|at| !matches!(script.tokens[*at], Token::NewLine { .. }))
                .unwrap_or(at);
            match script.name_at(first) {
                _ if first == at => {}
                Some(name) if script.is_mark(first + 1, "=") => {
                    given.by_name.push((name.to_owned(), first + 2..at));
                }
                _ => given.in_order.push(first..at),
            }
            begins = at + 1;
        }
        given
    }

    fn nth(&self, nth: usize) -> Option<std::ops::Range<usize>> {
        self.in_order.get(nth).cloned()
    }

    fn called(&self, names: &[&str]) -> Option<std::ops::Range<usize>> {
        self.by_name
            .iter()
            .find(|(name, _)| names.contains(&name.as_str()))
            .map(|(_, range)| range.clone())
    }
}

struct Expression<'a> {
    tokens: &'a [&'a Token],
    places: &'a [usize],
    at: usize,
    script: &'a Script,
    is_sure: bool,
}

impl Expression<'_> {
    fn takes(&mut self, mark: &str) -> bool {
        let is_next = matches!(self.tokens.get(self.at), Some(Token::Mark(next)) if next == mark);
        self.at += usize::from(is_next);
        is_next
    }

    fn sum(&mut self) -> Option<String> {
        let mut value = self.joined()?;
        while self.takes("+") {
            value.push_str(&self.joined()?);
        }
        Some(value)
    }

    fn joined(&mut self) -> Option<String> {
        let mut value = self.one()?;
        while self.takes("/") {
            value = below(&value, &self.one()?);
        }
        Some(value)
    }

    fn one(&mut self) -> Option<String> {
        if self.takes("(") {
            let value = self.sum()?;
            return self.takes(")").then_some(value);
        }
        let token = *self.tokens.get(self.at)?;
        self.at += 1;
        match token {
            Token::Text(text) => {
                let mut value = text.clone()?;
                while let Some(Token::Text(more)) = self.tokens.get(self.at) {
                    value.push_str(more.as_ref()?);
                    self.at += 1;
                }
                Some(value)
            }
            Token::Name(name) => {
                let mut value = self.named(name)?;
                while self.takes(".") {
                    if !self.takes_a_call_without_words(PUTS_THE_HOME_IN_WHAT_IT_IS_CALLED_ON) {
                        return None;
                    }
                    value = self.with_the_home_in(value)?;
                }
                Some(value)
            }
            _ => None,
        }
    }

    fn takes_a_call_without_words(&mut self, method: &str) -> bool {
        let is_it = matches!(self.tokens.get(self.at), Some(Token::Name(name)) if name == method);
        self.at += usize::from(is_it);
        is_it && self.takes("(") && self.takes(")")
    }

    fn with_the_home_in(&self, path: String) -> Option<String> {
        match path.strip_prefix('~') {
            None => Some(path),
            Some(below) if below.is_empty() || below.starts_with('/') => {
                Some(format!("{}{below}", self.script.home.as_deref()?))
            }
            Some(_) => None,
        }
    }

    fn named(&mut self, first: &str) -> Option<String> {
        let read_at = self.places[self.at - 1];
        let mut name = first.to_owned();
        while self.takes(".") {
            let Some(Token::Name(next)) = self.tokens.get(self.at) else {
                return None;
            };
            self.at += 1;
            name = format!("{name}.{next}");
        }
        if !self.takes("(") {
            let value = self.script.known.get(&name)?;
            self.is_sure &=
                value.is_sure && self.script.is_the_same_whenever_it_is_read(&name, read_at);
            return Some(value.text.clone());
        }
        if HOME_OF_THE_PERSON.contains(&name.as_str()) {
            return self.script.home.clone().filter(|_| self.takes(")"));
        }
        let mut values = vec![self.sum()?];
        while self.takes(",") {
            if matches!(self.tokens.get(self.at), Some(Token::Mark(mark)) if mark == ")") {
                break;
            }
            values.push(self.sum()?);
        }
        if !self.takes(")") {
            return None;
        }
        if PUTS_THE_HOME_IN.contains(&name.as_str()) && values.len() == 1 {
            return self.with_the_home_in(values.pop()?);
        }
        let last = name.rsplit('.').next().unwrap_or_default();
        let joins = NAMES_A_PATH.contains(&last) || JOINS_PATHS.contains(&name.as_str());
        let keeps = KEEPS_A_PATH.contains(&name.as_str()) && values.len() == 1;
        (joins || keeps)
            .then(|| values.into_iter().reduce(|path, part| below(&path, &part)))
            .flatten()
    }
}

fn below(path: &str, part: &str) -> String {
    Path::new(path).join(part).to_string_lossy().into_owned()
}

use std::ops::Range;

use super::System;

const SIGNS: &[&str] = &[
    "==", "!=", "&&", "||", "<=", ">=", "<", ">", "!", "(", ")", "[", "]", ",",
];
const LONGEST_JUDGED: usize = 200;
const A_PULL_REQUESTS_REF: &str = "refs/pull/";
pub const OPENS: &str = "${{";
const CLOSES: &str = "}}";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Text(String),
    Word(String),
    Sign(&'static str),
}

fn tokens(expression: &str) -> Option<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut rest = expression.trim_start();
    while let Some(first) = rest.chars().next() {
        let used = if first == '\'' {
            let mut text = String::new();
            let mut at = 1;
            loop {
                let end = at + rest[at..].find('\'')?;
                text.push_str(&rest[at..end]);
                at = end + 1;
                if !rest[at..].starts_with('\'') {
                    break;
                }
                text.push('\'');
                at += 1;
            }
            tokens.push(Token::Text(text));
            at
        } else if let Some(sign) = SIGNS.iter().find(|sign| rest.starts_with(**sign)) {
            tokens.push(Token::Sign(sign));
            sign.len()
        } else {
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || "_-.*".contains(c)))
                .unwrap_or(rest.len());
            if end == 0 {
                return None;
            }
            tokens.push(Token::Word(rest[..end].to_owned()));
            end
        };
        rest = rest[used..].trim_start();
    }
    Some(tokens)
}

pub struct World<'a> {
    pub event: &'a str,
    pub system: Option<System>,
    pub known: Option<(&'a str, &'a str)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Value {
    Text(String),
    PullRequestsRef,
    Decided(bool),
    Unknown,
}

impl Value {
    fn truth(&self) -> Option<bool> {
        match self {
            Value::Text(text) => Some(!text.is_empty()),
            Value::PullRequestsRef => Some(true),
            Value::Decided(is_true) => Some(*is_true),
            Value::Unknown => None,
        }
    }

    fn of(truth: Option<bool>) -> Value {
        truth.map_or(Value::Unknown, Value::Decided)
    }

    fn equals(&self, other: &Value) -> Option<bool> {
        match (self, other) {
            (Value::Text(one), Value::Text(other)) => Some(one.eq_ignore_ascii_case(other)),
            (Value::PullRequestsRef, Value::Text(text))
            | (Value::Text(text), Value::PullRequestsRef) => {
                let may_be_it = text.to_ascii_lowercase().starts_with(A_PULL_REQUESTS_REF);
                (!may_be_it).then_some(false)
            }
            _ => None,
        }
    }

    fn starts_with(&self, start: &Value) -> Option<bool> {
        let Value::Text(start) = start else {
            return None;
        };
        let start = start.to_ascii_lowercase();
        match self {
            Value::Text(text) => Some(text.to_ascii_lowercase().starts_with(&start)),
            Value::PullRequestsRef if A_PULL_REQUESTS_REF.starts_with(&start) => Some(true),
            Value::PullRequestsRef if start.starts_with(A_PULL_REQUESTS_REF) => None,
            Value::PullRequestsRef => Some(false),
            _ => None,
        }
    }
}

struct Judge<'a> {
    rest: &'a [Token],
    world: &'a World<'a>,
    has_all_passed: Option<bool>,
}

impl Judge<'_> {
    fn takes(&mut self, sign: &str) -> bool {
        match self.rest.split_first() {
            Some((Token::Sign(next), rest)) if *next == sign => {
                self.rest = rest;
                true
            }
            _ => false,
        }
    }

    fn any(&mut self) -> Option<Value> {
        let mut value = self.all()?;
        while self.takes("||") {
            let other = self.all()?;
            value = Value::of(match (value.truth(), other.truth()) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), Some(false)) => Some(false),
                _ => None,
            });
        }
        Some(value)
    }

    fn all(&mut self) -> Option<Value> {
        let mut value = self.compared()?;
        while self.takes("&&") {
            let other = self.compared()?;
            value = Value::of(match (value.truth(), other.truth()) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            });
        }
        Some(value)
    }

    fn compared(&mut self) -> Option<Value> {
        let value = self.one()?;
        for sign in ["==", "!=", "<=", ">=", "<", ">"] {
            if self.takes(sign) {
                let equal = value.equals(&self.one()?);
                return Some(match sign {
                    "==" => Value::of(equal),
                    "!=" => Value::of(equal.map(|equal| !equal)),
                    _ => Value::Unknown,
                });
            }
        }
        Some(value)
    }

    fn one(&mut self) -> Option<Value> {
        if self.takes("!") {
            return Some(Value::of(self.one()?.truth().map(|is_true| !is_true)));
        }
        let value = if self.takes("(") {
            let value = self.any()?;
            if !self.takes(")") {
                return None;
            }
            value
        } else {
            let (first, rest) = self.rest.split_first()?;
            self.rest = rest;
            match first {
                Token::Sign(_) => return None,
                Token::Text(text) => Value::Text(text.clone()),
                Token::Word(name) if self.takes("(") => {
                    let given = self.given()?;
                    self.called(name, &given)
                }
                Token::Word(name) => self.named(name),
            }
        };
        let mut goes_into_it = false;
        while self.takes("[") {
            self.any()?;
            if !self.takes("]") {
                return None;
            }
            if let Some((Token::Word(below), rest)) = self.rest.split_first()
                && below.starts_with('.')
            {
                self.rest = rest;
            }
            goes_into_it = true;
        }
        Some(if goes_into_it { Value::Unknown } else { value })
    }

    fn given(&mut self) -> Option<Vec<Value>> {
        let mut given = Vec::new();
        if self.takes(")") {
            return Some(given);
        }
        loop {
            given.push(self.any()?);
            if self.takes(")") {
                return Some(given);
            }
            if !self.takes(",") {
                return None;
            }
        }
    }

    fn named(&self, name: &str) -> Value {
        let is_on_a_pull_request = self.world.event == "pull_request";
        match (name.to_ascii_lowercase().as_str(), self.world.system) {
            ("true", _) => Value::Decided(true),
            ("false", _) => Value::Decided(false),
            ("github.event_name", _) => Value::Text(self.world.event.to_owned()),
            ("github.ref", _) if is_on_a_pull_request => Value::PullRequestsRef,
            ("runner.os", Some(system)) => Value::Text(system.on_github().to_owned()),
            _ => match self.world.known {
                Some((known, text)) if known == name => Value::Text(text.to_owned()),
                _ => Value::Unknown,
            },
        }
    }

    fn called(&self, name: &str, given: &[Value]) -> Value {
        match (name.to_ascii_lowercase().as_str(), given) {
            ("always", []) => Value::Decided(true),
            ("success", []) => Value::of(self.has_all_passed),
            ("startswith", [text, start]) => Value::of(text.starts_with(start)),
            _ => Value::Unknown,
        }
    }
}

pub fn without_braces(condition: &str) -> &str {
    let condition = condition.trim();
    condition
        .strip_prefix(OPENS)
        .and_then(|rest| rest.strip_suffix(CLOSES))
        .filter(|inside| !inside.contains(CLOSES))
        .map_or(condition, str::trim)
}

fn judged(condition: &str, world: &World<'_>, has_all_passed: Option<bool>) -> Option<bool> {
    let tokens = tokens(without_braces(condition))?;
    if tokens.len() > LONGEST_JUDGED {
        return None;
    }
    let mut judge = Judge {
        rest: &tokens,
        world,
        has_all_passed,
    };
    let value = judge.any()?;
    judge.rest.is_empty().then(|| value.truth()).flatten()
}

pub fn holds(condition: &str, world: &World<'_>) -> Option<bool> {
    let in_any_case = judged(condition, world, None);
    in_any_case.or_else(|| judged(condition, world, Some(true)).filter(|holds| *holds))
}

pub fn runs_after_a_skipped_job(condition: &str, world: &World<'_>) -> bool {
    let Some(tokens) = tokens(without_braces(condition)) else {
        return true;
    };
    let asks = |functions: &[&str]| {
        tokens.iter().any(|token| {
            matches!(token, Token::Word(name)
                if functions.contains(&name.to_ascii_lowercase().as_str()))
        })
    };
    asks(&["always", "cancelled", "failure"])
        || (asks(&["success"]) && judged(condition, world, Some(false)) != Some(false))
}

pub fn next(text: &str) -> Option<(Range<usize>, &str)> {
    let start = text.find(OPENS)?;
    let inside = start + OPENS.len();
    let end = inside + text[inside..].find(CLOSES)?;
    Some((start..end + CLOSES.len(), text[inside..end].trim()))
}

pub fn all_in(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some((at, expression)) = next(rest) {
        found.push(expression);
        rest = &rest[at.end..];
    }
    found
}

pub fn each_as_written(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some((at, _)) = next(rest) {
        found.push(&rest[at.clone()]);
        rest = &rest[at.end..];
    }
    found
}

pub fn filled(text: &str, value_of: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((at, expression)) = next(rest) {
        out.push_str(&rest[..at.start]);
        match value_of(expression) {
            Some(value) => out.push_str(&value),
            None => out.push_str(&rest[at.clone()]),
        }
        rest = &rest[at.end..];
    }
    out.push_str(rest);
    out
}

pub fn names_in(expression: &str) -> Vec<String> {
    let Some(tokens) = tokens(expression) else {
        return vec![expression.to_owned()];
    };
    let mut names = Vec::new();
    let mut tokens = tokens.into_iter().peekable();
    while let Some(token) = tokens.next() {
        let Token::Word(mut name) = token else {
            continue;
        };
        let is_a_literal = name.starts_with(|c: char| c.is_ascii_digit() || c == '-')
            || ["true", "false", "null"].contains(&name.as_str());
        let goes_on_from_an_index = name.starts_with('.');
        if is_a_literal || goes_on_from_an_index {
            continue;
        }
        match tokens.peek() {
            Some(Token::Sign("(")) if name != "hashFiles" => continue,
            Some(Token::Sign("[")) => {
                tokens.next();
                if let Some(Token::Text(key)) = tokens.peek() {
                    name = format!("{name}.{key}");
                }
            }
            _ => {}
        }
        names.push(name);
    }
    names
}

#[cfg(test)]
mod tests {
    use super::{World, holds, names_in};
    use crate::System;

    #[test]
    fn a_condition_is_decided_only_where_the_file_decides_it() {
        let table = [
            ("always()", Some(true)),
            ("true", Some(true)),
            ("${{ false }}", Some(false)),
            ("github.event_name == 'Pull_Request'", Some(true)),
            ("github.event_name != 'pull_request'", Some(false)),
            ("github.ref == 'refs/heads/main'", Some(false)),
            ("github.ref == 'refs/pull/1/merge'", None),
            ("startsWith(github.ref, 'refs/tags/')", Some(false)),
            ("startsWith(github.ref, 'refs/')", Some(true)),
            ("github.event_name == 'push' && inputs.x", Some(false)),
            ("github.event_name == 'push' || inputs.x", None),
            ("(success() || failure()) && !false", Some(true)),
            ("(github.event_name && 'a') == 'a'", None),
            ("runner.os == 'Linux'", Some(true)),
            ("matrix.os == 'ubuntu-latest'", Some(true)),
            ("matrix.node == 'x'", None),
            ("failure()", None),
            ("success()", Some(true)),
            ("!success()", None),
            ("${{ !(success() && true) }}", None),
            ("!success() && github.event_name == 'push'", Some(false)),
            ("!cancelled()", None),
            ("github['event_name'] == 'push'", None),
            ("contains(github.event.labels.*.name, 'x')", None),
            ("'it''s' == 'it''s'", Some(true)),
            ("github.event_name == 'push", None),
            ("github.event_name ==", None),
            ("${{ github.event_name == 'push' }} && true", None),
        ];
        let world = World {
            event: "pull_request",
            system: Some(System::Linux),
            known: Some(("matrix.os", "ubuntu-latest")),
        };
        for (condition, expected) in table {
            assert_eq!(holds(condition, &world), expected, "{condition}");
        }
        let deep = "(".repeat(100_000);
        assert_eq!(holds(&deep, &world), None);
    }

    #[test]
    fn an_expression_names_what_it_reads() {
        let table: [(&str, &[&str]); 6] = [
            ("secrets.TOKEN", &["secrets.TOKEN"]),
            ("secrets['TOKEN'] || ''", &["secrets.TOKEN"]),
            ("format('{0}', needs.a.outputs.b)", &["needs.a.outputs.b"]),
            ("toJSON(secrets)", &["secrets"]),
            ("steps['a'].outputs.b == 3", &["steps.a"]),
            ("hashFiles('x')", &["hashFiles"]),
        ];
        for (expression, names) in table {
            assert_eq!(names_in(expression), names, "{expression}");
        }
    }
}

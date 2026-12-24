#![deny(clippy::print_stdout, clippy::print_stderr)]

mod assignment;
mod authorization;
mod env_file;
mod holds;
mod quotes;
mod shape;

use std::fmt;
use std::ops::Range;

use serde_json::Value;

pub use crate::assignment::names_a_secret;

pub const HIDDEN: &str = "(hidden)";

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secrets {
    values: Vec<String>,
}

impl fmt::Debug for Secrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Secrets({} values)", self.values.len())
    }
}

impl Secrets {
    pub fn of_env_files<'a>(texts: impl IntoIterator<Item = &'a str>) -> Secrets {
        let mut values: Vec<String> = texts
            .into_iter()
            .flat_map(env_file::values_to_hide)
            .flat_map(|value| {
                let in_json = Value::from(value.as_str()).to_string();
                let in_json = in_json[1..in_json.len() - 1].to_owned();
                [value, in_json]
            })
            .collect();
        values.sort_unstable();
        values.dedup();
        Secrets { values }
    }

    pub fn hide(&self, text: &str) -> String {
        let of_env_files = self.values.iter().flat_map(|value| {
            text.match_indices(value.as_str())
                .map(|(at, found)| at..at + found.len())
        });
        let found = shape::secrets_in(text)
            .into_iter()
            .chain(authorization::secrets_in(text))
            .chain(assignment::secrets_in(text))
            .chain(of_env_files)
            .collect();
        without(text, found)
    }

    pub fn hide_in(&self, value: &mut Value) {
        match value {
            Value::String(text) => *text = self.hide(text),
            Value::Array(items) => items.iter_mut().for_each(|item| self.hide_in(item)),
            Value::Object(fields) => {
                *fields = std::mem::take(fields)
                    .into_iter()
                    .map(|(name, mut value)| {
                        self.hide_in_field(&name, &mut value);
                        (self.hide(&name), value)
                    })
                    .collect();
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }

    fn hide_in_field(&self, name: &str, value: &mut Value) {
        match value {
            Value::String(text) if authorization::is_the_header(name) => {
                let found = authorization::secret_in_whole_value(text);
                *text = self.hide(&without(text, found.into_iter().collect()));
            }
            Value::String(text)
                if names_a_secret(name)
                    && !text.is_empty()
                    && !assignment::is_a_placeholder(text) =>
            {
                *text = HIDDEN.to_owned();
            }
            Value::Number(_) if names_a_secret(name) => *value = Value::from(HIDDEN),
            other => self.hide_in(other),
        }
    }
}

fn without(text: &str, mut found: Vec<Range<usize>>) -> String {
    found.retain(|range| !range.is_empty());
    found.sort_unstable_by_key(|range| (range.start, range.end));
    let mut shown = String::with_capacity(text.len());
    let mut kept_from = 0;
    let mut found = found.into_iter().peekable();
    while let Some(mut range) = found.next() {
        while let Some(next) = found.next_if(|next| next.start <= range.end) {
            range.end = range.end.max(next.end);
        }
        shown.push_str(&text[kept_from..range.start]);
        shown.push_str(HIDDEN);
        kept_from = range.end;
    }
    shown.push_str(&text[kept_from..]);
    shown
}

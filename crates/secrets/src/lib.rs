#![deny(clippy::print_stdout, clippy::print_stderr)]

mod assignment;
mod authorization;
mod env_file;
mod holds;
mod quotes;
mod shape;
mod sure;
mod words;

use std::fmt;
use std::ops::Range;

use serde_json::Value;

pub use crate::assignment::names_a_secret;
use crate::holds::is_a_command_field;
use crate::shape::Holds;
pub use crate::sure::{Kind, Sure, sure_secrets_in};
pub use crate::words::{ReadList, Words};

pub const HIDDEN: &str = "(hidden)";

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secrets {
    values: Vec<String>,
    words: Words,
}

impl fmt::Debug for Secrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Secrets({} values, {} words)",
            self.values.len(),
            self.words.len()
        )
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
        Secrets {
            values,
            words: Words::default(),
        }
    }

    pub fn of_words(words: Words) -> Secrets {
        Secrets {
            values: Vec::new(),
            words,
        }
    }

    pub fn and(mut self, others: &Secrets) -> Secrets {
        self.values.extend_from_slice(&others.values);
        self.values.sort_unstable();
        self.values.dedup();
        self.words = self.words.and(others.words.clone());
        self
    }

    pub fn hide_listed(&self, text: &str) -> String {
        without(text, self.words.found_in(text))
    }

    pub fn hide(&self, text: &str) -> String {
        self.hide_what(text, Holds::MaybeACommand)
    }

    fn hide_what(&self, text: &str, holds: Holds) -> String {
        let of_env_files = self.values.iter().flat_map(|value| {
            text.match_indices(value.as_str())
                .map(|(at, found)| at..at + found.len())
        });
        let found = shape::secrets_in(text, holds)
            .into_iter()
            .chain(authorization::secrets_in(text))
            .chain(assignment::secrets_in(text))
            .chain(of_env_files)
            .chain(self.words.found_in(text))
            .collect();
        without(text, found)
    }

    pub fn hide_in(&self, value: &mut Value) {
        self.hide_in_what(value, Holds::MaybeACommand);
    }

    fn hide_in_what(&self, value: &mut Value, holds: Holds) {
        match value {
            Value::String(text) => *text = self.hide_what(text, holds),
            Value::Array(items) => self.hide_in_a_list(items, holds),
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

    fn hide_in_a_list(&self, items: &mut [Value], holds: Holds) {
        let mut flag: Option<String> = None;
        for item in items {
            let is_a_flag = item.as_str().is_some_and(|text| text.starts_with('-'));
            let names_the_next = item
                .as_str()
                .filter(|text| text.starts_with("--") && !text.contains(char::is_whitespace))
                .map(str::to_owned);
            match flag.filter(|_| !is_a_flag) {
                Some(flag) if names_a_secret(&flag) || authorization::is_the_header(&flag) => {
                    self.hide_in_field(&flag, item);
                }
                _ => self.hide_in_what(item, holds),
            }
            flag = names_the_next;
        }
    }

    fn hide_in_field(&self, name: &str, value: &mut Value) {
        let holds = if is_a_command_field(name) {
            Holds::MaybeACommand
        } else {
            Holds::Data
        };
        match value {
            Value::String(text) if authorization::is_the_header(name) => {
                let found = authorization::secret_in_whole_value(text);
                *text = self.hide_what(&without(text, found.into_iter().collect()), holds);
            }
            Value::String(text)
                if names_a_secret(name)
                    && !text.is_empty()
                    && !assignment::is_a_placeholder(text) =>
            {
                *text = HIDDEN.to_owned();
            }
            Value::Number(_) if names_a_secret(name) => *value = Value::from(HIDDEN),
            other => self.hide_in_what(other, holds),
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

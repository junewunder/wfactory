use std::ffi::OsString;

use crate::{Answer, Refused};

pub const FIELD_FLAGS: [&str; 4] = ["-f", "-F", "--raw-field", "--field"];
pub const ASK_WITH_A_VALUE: &[&str] = &[
    "-X",
    "--method",
    "-f",
    "-F",
    "-H",
    "--cache",
    "--field",
    "--jq",
    "--raw-field",
];
pub const ASK_ALONE: &[&str] = &["--paginate", "--silent"];

pub struct Words(Vec<String>);

impl Words {
    pub fn of(given: impl Iterator<Item = OsString>) -> Answer<Words> {
        let words = given.map(|word| {
            word.into_string().map_err(|word| {
                Refused::because(format!("the fake gh reads UTF-8 only, not {word:?}"))
            })
        });
        Ok(Words(words.collect::<Answer<_>>()?))
    }

    pub fn get(&self, at: usize) -> &str {
        self.0.get(at).map_or("", String::as_str)
    }

    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }

    pub fn joined(&self) -> String {
        self.0.join(" ")
    }

    pub fn after(&self, count: usize) -> Words {
        Words(self.0.iter().skip(count).cloned().collect())
    }

    pub fn without_how_to_ask_the_api(self) -> Words {
        if self.get(0) != "api" {
            return self;
        }
        let mut at = 1;
        while let Some(word) = self.0.get(at).filter(|word| word.starts_with('-')) {
            at += if ASK_WITH_A_VALUE.contains(&word.as_str()) {
                2
            } else {
                1
            };
        }
        let mut words = self.0;
        if at < words.len() {
            words[1..=at].rotate_right(1);
        }
        Words(words)
    }

    pub fn names_of_fields(&self) -> impl Iterator<Item = &str> {
        FIELD_FLAGS
            .iter()
            .flat_map(|flag| self.every(flag))
            .map(|field| field.split_once('=').map_or(field, |(name, _)| name))
    }

    pub fn only_reads(&self) -> bool {
        let methods = ["-X", "--method"].iter();
        let mut methods = methods.flat_map(|flag| self.every(flag));
        methods.all(|method| method == "GET") && self.names_of_fields().next().is_none()
    }

    pub fn asks_to(&self, method: &str) -> bool {
        ["-X", "--method"]
            .iter()
            .any(|flag| self.every(flag).any(|given| given == method))
    }

    pub fn flag(&self, name: &str) -> Answer<Option<&str>> {
        let Some(at) = self.iter().position(|word| word == name) else {
            return Ok(None);
        };
        match self.0.get(at + 1) {
            Some(value) => Ok(Some(value)),
            None => Err(Refused::because(format!(
                "the fake gh was given no value for {name}"
            ))),
        }
    }

    pub fn every(&self, name: &str) -> impl Iterator<Item = &str> {
        self.iter()
            .zip(self.iter().skip(1))
            .filter(move |(before, _)| *before == name)
            .map(|(_, value)| value)
    }

    pub fn field(&self, name: &str) -> &str {
        self.fields(name).next().unwrap_or_default()
    }

    pub fn fields(&self, name: &str) -> impl Iterator<Item = &str> {
        self.iter().filter_map(move |word| {
            let (given, value) = word.split_once('=')?;
            (given == name).then_some(value)
        })
    }
}

pub fn last_part(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or_default()
}

pub fn quoted(text: &str) -> String {
    let mut quoted = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '\n' => quoted.push_str("\\n"),
            '\t' => quoted.push_str("\\t"),
            '\r' => quoted.push_str("\\r"),
            '\0'..=' ' if c != ' ' => quoted.push_str(&format!("\\u{:04x}", u32::from(c))),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

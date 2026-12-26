use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

use crate::files::Files;

const CARGO: &str = "Cargo.toml";
const PYPROJECT: &str = "pyproject.toml";
const PYTHON_LINTERS: [&str; 4] = ["ruff", "pylint", "flake8", "mypy"];
const LINTER_TOML: [&str; 4] = ["clippy.toml", ".clippy.toml", "ruff.toml", ".ruff.toml"];
const LINTER_TEXT: [&str; 17] = [
    ".eslintrc",
    ".eslintrc.json",
    ".eslintrc.js",
    ".eslintrc.cjs",
    ".eslintrc.yml",
    ".eslintrc.yaml",
    "eslint.config.js",
    "eslint.config.mjs",
    "eslint.config.cjs",
    "eslint.config.ts",
    ".oxlintrc.json",
    "biome.json",
    "biome.jsonc",
    ".stylelintrc",
    ".stylelintrc.json",
    ".markdownlint.json",
    ".markdownlint.jsonc",
];
const LISTS_WHAT_IS_OFF: [&str; 8] = [
    "allow",
    "disable",
    "exclude",
    "extend-exclude",
    "extend-ignore",
    "extend-per-file-ignores",
    "ignore",
    "per-file-ignores",
];
const OFF: [&str; 4] = ["off", "allow", "0", "false"];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lints {
    named: BTreeMap<String, String>,
    texts: Vec<(String, String)>,
}

impl Lints {
    pub fn of(folder: &Path) -> anyhow::Result<Lints> {
        let files = Files::of(folder)?;
        let mut lints = Lints::default();
        for file in files.names() {
            let name = file.rsplit('/').next().unwrap_or(file);
            let is_toml = name == CARGO || name == PYPROJECT || LINTER_TOML.contains(&name);
            if !is_toml && !LINTER_TEXT.contains(&name) {
                continue;
            }
            let Ok(Some(text)) = files.text(file) else {
                continue;
            };
            if is_toml {
                let Ok(settings) = toml::from_str::<Value>(&text) else {
                    continue;
                };
                lints.read_toml(name, file, &settings);
            } else if let Ok(settings) = serde_json::from_str::<Value>(&text) {
                lints.collect(file, &settings);
            } else {
                lints.texts.push((file.to_owned(), text));
            }
        }
        Ok(lints)
    }

    pub fn configured_in(&self, lint: &str) -> Option<&str> {
        let is_shaped_like_one = lint.contains(['-', '_', ':', '/'])
            || (lint.starts_with(|first: char| first.is_ascii_uppercase())
                && lint.ends_with(|last: char| last.is_ascii_digit()));
        if !is_shaped_like_one || lint.contains(char::is_whitespace) {
            return None;
        }
        self.named.get(lint).map(String::as_str).or_else(|| {
            self.texts
                .iter()
                .find(|(_, text)| turns_on(text, lint))
                .map(|(file, _)| file.as_str())
        })
    }

    fn read_toml(&mut self, name: &str, file: &str, settings: &Value) {
        match name {
            CARGO => {
                for table in [&settings["lints"], &settings["workspace"]["lints"]] {
                    for (tool, lints) in table.as_object().into_iter().flatten() {
                        for (lint, level) in lints.as_object().into_iter().flatten() {
                            if is_off(level) || is_off(&level["level"]) {
                                continue;
                            }
                            self.add(file, lint);
                            self.add(file, &format!("{tool}::{lint}"));
                        }
                    }
                }
            }
            PYPROJECT => {
                for linter in PYTHON_LINTERS {
                    self.collect(file, &settings["tool"][linter]);
                }
            }
            _ => self.collect(file, settings),
        }
    }

    fn add(&mut self, file: &str, lint: &str) {
        self.named
            .entry(lint.to_owned())
            .or_insert_with(|| file.to_owned());
    }

    fn collect(&mut self, file: &str, settings: &Value) {
        match settings {
            Value::String(text) => self.add(file, text),
            Value::Array(items) => items.iter().for_each(|item| self.collect(file, item)),
            Value::Object(entries) => {
                for (key, value) in entries {
                    if LISTS_WHAT_IS_OFF.contains(&key.as_str()) || is_off(value) {
                        continue;
                    }
                    self.add(file, key);
                    self.collect(file, value);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }
}

fn is_off(level: &Value) -> bool {
    match level {
        Value::String(level) => OFF.contains(&level.as_str()),
        Value::Number(level) => level.as_i64() == Some(0),
        Value::Bool(is_on) => !is_on,
        Value::Array(level) => level.first().is_some_and(is_off),
        Value::Null | Value::Object(_) => false,
    }
}

fn turns_on(text: &str, lint: &str) -> bool {
    let is_part_of_a_name = |letter: char| letter.is_alphanumeric() || "-_/@:".contains(letter);
    text.match_indices(lint).any(|(at, _)| {
        let (before, after) = (&text[..at], &text[at + lint.len()..]);
        let after_the_quote = after.trim_start_matches(['"', '\'']);
        let is_whole = !before.ends_with(is_part_of_a_name)
            && (after_the_quote.len() < after.len() || !after.starts_with(['-', '_', '/']))
            && !after.starts_with(char::is_alphanumeric);
        let is_commented_out = before
            .rsplit('\n')
            .next()
            .is_some_and(|line| line.trim_start().starts_with(['#', '/', '*']));
        let level = after_the_quote
            .trim_start()
            .strip_prefix(':')
            .map_or("", |level| {
                level.trim_start_matches([' ', '\t', '\n', '[', '"', '\''])
            });
        let is_off = OFF.iter().any(|off| {
            level
                .strip_prefix(off)
                .is_some_and(|rest| !rest.starts_with(char::is_alphanumeric))
        });
        is_whole && !is_commented_out && !is_off
    })
}

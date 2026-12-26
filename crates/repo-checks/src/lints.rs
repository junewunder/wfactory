use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

use crate::files::Files;
use crate::whose::Named;

const CARGO: &str = "Cargo.toml";
const PYPROJECT: &str = "pyproject.toml";
const CLIPPY: [&str; 2] = ["clippy.toml", ".clippy.toml"];
const RUFF: [&str; 2] = ["ruff.toml", ".ruff.toml"];
const ESLINT: [&str; 11] = [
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
];
const BIOME: [&str; 2] = ["biome.json", "biome.jsonc"];
const STYLELINT: [&str; 2] = [".stylelintrc", ".stylelintrc.json"];
const MARKDOWNLINT: [&str; 2] = [".markdownlint.json", ".markdownlint.jsonc"];
const NO_RULE_OF_MARKDOWNLINT: [&str; 3] = ["$schema", "default", "extends"];
const CLIPPY_REFUSES: [&str; 4] = [
    "disallowed-macros",
    "disallowed-methods",
    "disallowed-names",
    "disallowed-types",
];
const MYPY_CHECKS: [&str; 5] = [
    "check_untyped_defs",
    "disallow_",
    "no_implicit_",
    "strict_",
    "warn_",
];
const MYPY_WARNS_OF_NO_CODE: &str = "warn_unused_configs";
const OFF: [&str; 4] = ["off", "allow", "0", "false"];
const ESLINT_LEVELS: [&str; 4] = ["error", "warn", "1", "2"];
const STYLELINT_LEVELS: [&str; 1] = ["true"];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lints {
    named: BTreeMap<String, String>,
    texts: Vec<Text>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Text {
    file: String,
    text: String,
    levels: &'static [&'static str],
}

impl Lints {
    pub fn of(folder: &Path) -> anyhow::Result<Lints> {
        let files = Files::of(folder, &Named::default())?;
        let mut lints = Lints::default();
        for file in files.names() {
            let name = file.rsplit('/').next().unwrap_or(file);
            let is_toml = [CARGO, PYPROJECT].contains(&name)
                || CLIPPY.contains(&name)
                || RUFF.contains(&name);
            let is_json = [&ESLINT[..], &BIOME, &STYLELINT, &MARKDOWNLINT]
                .iter()
                .any(|names| names.contains(&name));
            if !is_toml && !is_json {
                continue;
            }
            let Ok(Some(text)) = files.text(file) else {
                continue;
            };
            if is_toml {
                if let Ok(settings) = toml::from_str::<Value>(&text) {
                    lints.read_toml(name, file, &settings);
                }
            } else if let Ok(settings) = serde_json::from_str::<Value>(&as_plain_json(&text)) {
                lints.read_json(name, file, &settings);
            } else if ESLINT.contains(&name) || STYLELINT.contains(&name) {
                lints.texts.push(Text {
                    file: file.to_owned(),
                    text,
                    levels: if ESLINT.contains(&name) {
                        &ESLINT_LEVELS
                    } else {
                        &STYLELINT_LEVELS
                    },
                });
            }
        }
        Ok(lints)
    }

    pub fn configured_in(&self, lint: &str) -> Option<&str> {
        let is_shaped_like_one = lint.contains(['-', '_', ':', '/'])
            || (lint.starts_with(|first: char| first.is_ascii_uppercase())
                && lint.ends_with(|last: char| last.is_ascii_digit()));
        let is_in_camel_case = lint.starts_with(|first: char| first.is_ascii_lowercase())
            && lint.chars().all(|letter| letter.is_ascii_alphanumeric())
            && lint.contains(|letter: char| letter.is_ascii_uppercase());
        if lint.contains(char::is_whitespace) || !(is_shaped_like_one || is_in_camel_case) {
            return None;
        }
        self.named.get(lint).map(String::as_str).or_else(|| {
            self.texts
                .iter()
                .find(|text| is_shaped_like_one && turns_on(&text.text, lint, text.levels))
                .map(|text| text.file.as_str())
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
                let tools = &settings["tool"];
                self.read_ruff(file, &tools["ruff"]);
                self.add_selected(file, &tools["flake8"]);
                let pylint = &tools["pylint"];
                let tables = pylint.as_object().into_iter().flat_map(|it| it.values());
                for table in tables.chain([pylint]) {
                    self.add_listed(file, &table["enable"], &table["disable"]);
                }
                let mypy = &tools["mypy"];
                let overrides = mypy["overrides"].as_array().into_iter().flatten();
                for table in overrides.chain([mypy]) {
                    self.read_mypy(file, table);
                }
            }
            name if RUFF.contains(&name) => self.read_ruff(file, settings),
            _ => {
                for refused in CLIPPY_REFUSES {
                    for one in settings[refused].as_array().into_iter().flatten() {
                        if let Some(path) = one.as_str().or_else(|| one["path"].as_str()) {
                            self.add(file, path);
                        }
                    }
                }
            }
        }
    }

    fn read_ruff(&mut self, file: &str, settings: &Value) {
        self.add_selected(file, settings);
        self.add_selected(file, &settings["lint"]);
    }

    fn add_selected(&mut self, file: &str, settings: &Value) {
        for selected in ["select", "extend-select"] {
            self.add_listed(file, &settings[selected], &settings["ignore"]);
        }
    }

    fn add_listed(&mut self, file: &str, on: &Value, off: &Value) {
        let off = listed(off);
        for lint in listed(on) {
            if !off.contains(&lint) {
                self.add(file, lint);
            }
        }
    }

    fn read_mypy(&mut self, file: &str, settings: &Value) {
        self.add_listed(
            file,
            &settings["enable_error_code"],
            &settings["disable_error_code"],
        );
        for (option, value) in settings.as_object().into_iter().flatten() {
            let checks = MYPY_CHECKS.iter().any(|begins| option.starts_with(begins));
            if checks && option != MYPY_WARNS_OF_NO_CODE && value.as_bool() == Some(true) {
                self.add(file, option);
            }
        }
    }

    fn read_json(&mut self, name: &str, file: &str, settings: &Value) {
        if MARKDOWNLINT.contains(&name) {
            for (rule, level) in settings.as_object().into_iter().flatten() {
                if !NO_RULE_OF_MARKDOWNLINT.contains(&rule.as_str()) && !is_off(level) {
                    self.add(file, rule);
                }
            }
            return;
        }
        let overrides = settings["overrides"].as_array().into_iter().flatten();
        for settings in overrides.chain([settings]) {
            if BIOME.contains(&name) {
                self.add_biome_rules(file, &settings["linter"]["rules"]);
                continue;
            }
            for (rule, level) in settings["rules"].as_object().into_iter().flatten() {
                let is_off = if STYLELINT.contains(&name) {
                    level.is_null() || level.get(0).is_some_and(Value::is_null)
                } else {
                    is_off(level)
                };
                if !is_off {
                    self.add(file, rule);
                }
            }
        }
    }

    fn add_biome_rules(&mut self, file: &str, groups: &Value) {
        for (group, rules) in groups.as_object().into_iter().flatten() {
            for (rule, level) in rules.as_object().into_iter().flatten() {
                if is_off(level) || is_off(&level["level"]) {
                    continue;
                }
                for called in [
                    rule.clone(),
                    format!("{group}/{rule}"),
                    format!("lint/{group}/{rule}"),
                ] {
                    self.add(file, &called);
                }
            }
        }
    }

    fn add(&mut self, file: &str, lint: &str) {
        self.named
            .entry(lint.to_owned())
            .or_insert_with(|| file.to_owned());
    }
}

fn listed(value: &Value) -> Vec<&str> {
    let items = value
        .as_array()
        .map_or(std::slice::from_ref(value), Vec::as_slice);
    items
        .iter()
        .filter_map(Value::as_str)
        .flat_map(|item| item.split(','))
        .map(str::trim)
        .collect()
}

fn as_plain_json(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    let mut comma_at = None;
    while let Some(next) = rest.chars().next() {
        let length = if rest.starts_with("//") {
            rest.find('\n').unwrap_or(rest.len())
        } else if rest.starts_with("/*") {
            rest.find("*/").map_or(rest.len(), |end| end + 2)
        } else {
            let length = if next == '"' {
                string_length(rest)
            } else {
                next.len_utf8()
            };
            if let (']' | '}', Some(comma)) = (next, comma_at) {
                plain.remove(comma);
            }
            if !next.is_whitespace() {
                comma_at = (next == ',').then_some(plain.len());
            }
            plain.push_str(&rest[..length]);
            length
        };
        rest = &rest[length..];
    }
    plain
}

fn string_length(text: &str) -> usize {
    let mut is_escaped = false;
    for (at, letter) in text.char_indices().skip(1) {
        match letter {
            _ if is_escaped => is_escaped = false,
            '\\' => is_escaped = true,
            '"' => return at + 1,
            _ => {}
        }
    }
    text.len()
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

fn turns_on(text: &str, lint: &str, levels: &[&str]) -> bool {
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
                level.trim_start_matches([' ', '\t', '\r', '\n', '[', '-', '"', '\''])
            });
        let is_on = levels.iter().any(|on| {
            level
                .strip_prefix(on)
                .is_some_and(|rest| !rest.starts_with(char::is_alphanumeric))
        });
        is_whole && !is_commented_out && is_on
    })
}

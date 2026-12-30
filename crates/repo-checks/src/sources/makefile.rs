use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use super::{Contents, Declared, Place, expanded, without_its_marks};
use crate::shell;

const OPENS_A_CONDITION: &[&str] = &["ifeq", "ifneq", "ifdef", "ifndef"];
const BEFORE_AN_ASSIGNMENT: &[&str] = &["export", "unexport", "override", "private"];
const INCLUDES: &str = "include";
const INCLUDES_IF_THERE: &[&str] = &["-include", "sinclude"];
const THE_FOLDER_MAKE_RUNS_IN: &str = "CURDIR";
const IN_A_RECIPE: &str = concat!("$", "${CURDIR}");
const DEFAULT_GOAL: &str = ".DEFAULT_GOAL";
const TAKES_NO_SEPARATOR: &[&str] = &["vpath", "undefine", "load", "-load"];

struct Line {
    number: usize,
    text: String,
}

#[derive(Default)]
struct Rule {
    targets: String,
    prerequisites: String,
    recipe: Vec<Recipe>,
    may_be_skipped: bool,
}

struct Recipe {
    line: String,
    may_be_skipped: bool,
}

#[derive(Default)]
struct Makefile {
    variables: BTreeMap<String, String>,
    set_on_a_condition: BTreeSet<String>,
    rules: Vec<Rule>,
    included: Vec<(usize, String)>,
    may_declare_more: bool,
}

fn logical_lines(text: &str) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    let mut goes_on = false;
    for (at, raw) in text.lines().enumerate() {
        let slashes = raw.len() - raw.trim_end_matches('\\').len();
        let continued = !slashes.is_multiple_of(2);
        let kept = if continued {
            &raw[..raw.len() - 1]
        } else {
            raw
        };
        match lines.last_mut() {
            Some(line) if goes_on => {
                line.text.push(' ');
                line.text.push_str(kept.trim_start());
            }
            _ => lines.push(Line {
                number: at + 1,
                text: kept.to_owned(),
            }),
        }
        goes_on = continued;
    }
    lines
}

fn outside_references(text: &str, wanted: &[char]) -> Option<usize> {
    let mut depth = 0usize;
    let mut before = None;
    for (at, c) in text.char_indices() {
        match c {
            '(' | '{' if depth > 0 || before == Some('$') => depth += 1,
            ')' | '}' if depth > 0 => depth -= 1,
            c if depth == 0 && before != Some('\\') && wanted.contains(&c) => return Some(at),
            _ => {}
        }
        before = Some(c);
    }
    None
}

fn words_outside_references(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        let end = outside_references(rest, &[' ', '\t', '\n']).unwrap_or(rest.len());
        words.push(rest[..end].to_owned());
        rest = rest[end..].trim_start();
    }
    words
}

fn without_comment(text: &str) -> &str {
    outside_references(text, &['#']).map_or(text, |at| &text[..at])
}

enum Says<'a> {
    Assigns {
        name: &'a str,
        operator: &'a str,
        value: &'a str,
    },
    Rule {
        targets: &'a str,
        rest: &'a str,
    },
    Neither,
}

fn says(text: &str) -> Says<'_> {
    let Some(at) = outside_references(text, &[':', '=']) else {
        return Says::Neither;
    };
    let after_colons = text[at..].trim_start_matches(':');
    if let Some(value) = after_colons.strip_prefix('=') {
        let name = text[..at].trim_end_matches(['?', '+', '!']);
        return Says::Assigns {
            name: name.trim(),
            operator: &text[name.len()..text.len() - value.len()],
            value: value.trim(),
        };
    }
    Says::Rule {
        targets: text[..at].trim_end_matches('&'),
        rest: after_colons,
    }
}

fn next_reference(text: &str) -> Option<(Range<usize>, &str)> {
    let mut from = 0;
    while let Some(found) = text[from..].find('$') {
        let start = from + found;
        let after = &text[start + 1..];
        let closing = match after.chars().next()? {
            '(' => ')',
            '{' => '}',
            '@' => return Some((start..start + 2, "@")),
            other => {
                from = start + 1 + other.len_utf8();
                continue;
            }
        };
        if let Some(end) = after.find(closing) {
            let name = &after[1..end];
            if !name.contains(['$', ' ', '(', '{']) {
                return Some((start..start + 1 + end + 1, name));
            }
        }
        from = start + 2;
    }
    None
}

impl Makefile {
    fn assign(&mut self, name: &str, operator: &str, value: &str) {
        let name = name.to_owned();
        match operator {
            "?=" => {
                self.variables
                    .entry(name)
                    .or_insert_with(|| value.to_owned());
            }
            "+=" => {
                let all = self.variables.entry(name).or_default();
                all.push(' ');
                all.push_str(value);
            }
            _ => {
                self.variables.insert(name, value.to_owned());
            }
        }
    }

    fn value_of(&self, name: &str) -> Option<&str> {
        let its_own_folder = (name == THE_FOLDER_MAKE_RUNS_IN).then_some(".");
        self.variables
            .get(name)
            .map(String::as_str)
            .or(its_own_folder)
    }

    fn expand(&self, text: &str) -> String {
        expanded(text, |name| self.value_of(name), next_reference)
    }

    fn expand_and_tell(&self, text: &str, target: &str) -> (String, bool) {
        let is_set_on_a_condition = Cell::new(false);
        let value_of = |name: &str| {
            if name == "@" && !target.is_empty() {
                return Some(target);
            }
            if name == THE_FOLDER_MAKE_RUNS_IN
                && !target.is_empty()
                && !self.variables.contains_key(name)
            {
                return Some(IN_A_RECIPE);
            }
            if self.set_on_a_condition.contains(name) {
                is_set_on_a_condition.set(true);
            }
            self.value_of(name)
        };
        let expanded = expanded(text, value_of, next_reference);
        (expanded, is_set_on_a_condition.get())
    }

    fn default_goal(&self) -> Option<String> {
        let named = self.expand(self.value_of(DEFAULT_GOAL).unwrap_or_default());
        if !named.trim().is_empty() {
            return Some(named.trim().to_owned());
        }
        self.rules
            .iter()
            .flat_map(|rule| {
                self.expand(&rule.targets)
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .find(|target| {
                !target.contains('%') && (!target.starts_with('.') || target.contains('/'))
            })
    }

    fn parse(text: &str) -> Result<Makefile, String> {
        let mut file = Makefile::default();
        file.assign("MAKE", "=", "make");
        let mut recipe_prefix = '\t';
        let mut conditions = Vec::new();
        let mut in_a_rule = false;
        let mut lines = logical_lines(text).into_iter();
        while let Some(line) = lines.next() {
            if in_a_rule && let Some(command) = line.text.strip_prefix(recipe_prefix) {
                if let Some(rule) = file.rules.last_mut() {
                    rule.recipe.push(Recipe {
                        line: command.to_owned(),
                        may_be_skipped: !conditions.is_empty(),
                    });
                }
                continue;
            }
            let text = without_comment(&line.text).trim();
            let (mut first, mut rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
            if first.is_empty() {
                continue;
            }
            if OPENS_A_CONDITION
                .iter()
                .any(|opens| first.split('(').next() == Some(opens))
            {
                conditions.push(line.number);
                continue;
            }
            match first {
                "else" | "endif" if conditions.is_empty() => {
                    return Err(format!(
                        "line {}: {first} with no if before it",
                        line.number
                    ));
                }
                "else" => continue,
                "endif" => {
                    conditions.pop();
                    continue;
                }
                _ => {}
            }
            in_a_rule = false;
            let mut text = text;
            while BEFORE_AN_ASSIGNMENT.contains(&first) {
                text = rest.trim_start();
                (first, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
                if matches!(says(text), Says::Neither) && first != "define" {
                    text = "";
                    break;
                }
            }
            if text.is_empty() || TAKES_NO_SEPARATOR.contains(&first) {
                continue;
            }
            if first == "define" {
                let name = rest.trim_end_matches(['=', ':', '?', '+', '!', ' ']);
                if !conditions.is_empty() {
                    file.set_on_a_condition.insert(name.trim().to_owned());
                }
                file.variables
                    .insert(name.trim().to_owned(), defined(&mut lines, line.number)?);
                continue;
            }
            if INCLUDES_IF_THERE.contains(&first) {
                file.may_declare_more = true;
                continue;
            }
            if first == INCLUDES {
                file.included.extend(
                    rest.split_whitespace()
                        .map(|name| (line.number, name.to_owned())),
                );
                continue;
            }
            match says(text) {
                Says::Assigns {
                    name: ".RECIPEPREFIX",
                    value,
                    ..
                } => recipe_prefix = value.chars().next().unwrap_or('\t'),
                Says::Assigns {
                    name,
                    operator,
                    value,
                } => {
                    if !conditions.is_empty() {
                        file.set_on_a_condition.insert(name.to_owned());
                    }
                    file.assign(name, operator, value);
                }
                Says::Rule { targets, rest } => {
                    file.rules
                        .extend(rule(targets, rest, !conditions.is_empty()));
                    in_a_rule = true;
                }
                Says::Neither if text.starts_with('$') => file.may_declare_more = true,
                Says::Neither => {
                    return Err(format!(
                        "line {}: missing separator: neither a rule, an assignment nor a directive",
                        line.number
                    ));
                }
            }
        }
        match conditions.last() {
            Some(line) => Err(format!("line {line}: this condition has no endif")),
            None => Ok(file),
        }
    }
}

fn defined(lines: &mut impl Iterator<Item = Line>, from: usize) -> Result<String, String> {
    let mut depth = 1usize;
    let mut body = Vec::new();
    for line in lines {
        match line.text.split_whitespace().next() {
            Some("define") => depth += 1,
            Some("endef") => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return Ok(body.join("\n"));
        }
        body.push(line.text);
    }
    Err(format!("line {from}: this define has no endef"))
}

fn rule(targets: &str, rest: &str, may_be_skipped: bool) -> Option<Rule> {
    let (before, inline) = match outside_references(rest, &[';']) {
        Some(at) => (&rest[..at], Some(rest[at + 1..].to_owned())),
        None => (rest, None),
    };
    let prerequisites = match says(before) {
        Says::Assigns { .. } => return None,
        Says::Rule { rest, .. } => rest,
        Says::Neither => before,
    };
    Some(Rule {
        targets: targets.to_owned(),
        prerequisites: prerequisites.replace('|', " "),
        recipe: inline
            .into_iter()
            .map(|line| Recipe {
                line,
                may_be_skipped,
            })
            .collect(),
        may_be_skipped,
    })
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct OtherTargets {
    patterns: Vec<String>,
    may_declare_more: bool,
}

impl OtherTargets {
    pub fn might_supply(&self, name: &str) -> bool {
        self.may_declare_more || self.matches_pattern(name)
    }

    fn matches_pattern(&self, name: &str) -> bool {
        self.patterns.iter().any(|pattern| {
            let target = if pattern.contains('/') {
                name
            } else {
                crate::paths::file_name(name)
            };
            pattern.split_once('%').is_some_and(|(before, after)| {
                target.len() > before.len() + after.len()
                    && target.starts_with(before)
                    && target.ends_with(after)
            })
        })
    }
}

pub fn read(place: &Place<'_>, text: &str) -> Result<Contents, String> {
    let file = Makefile::parse(text)?;
    let mut phony = BTreeSet::new();
    let mut other_targets = OtherTargets {
        may_declare_more: file.may_declare_more || !file.included.is_empty(),
        patterns: Vec::new(),
    };
    let mut declared: Vec<Declared> = Vec::new();
    for rule in &file.rules {
        let (targets, conditional) = file.expand_and_tell(&rule.targets, "");
        other_targets.may_declare_more |= conditional || targets.contains('$');
        let (prerequisites, is_set_on_a_condition) = file.expand_and_tell(&rule.prerequisites, "");
        let prerequisites = words_outside_references(&prerequisites);
        let may_skip_the_prerequisites = rule.may_be_skipped || is_set_on_a_condition;
        for word in words_outside_references(&targets) {
            let target = word.as_str();
            if target == ".PHONY" {
                phony.extend(prerequisites.iter().cloned());
                continue;
            }
            if target.contains('%') {
                other_targets.patterns.push(word);
                continue;
            }
            if target.contains('$') || is_special(target) {
                continue;
            }
            let at = declared
                .iter()
                .position(|known| known.name == target)
                .unwrap_or_else(|| {
                    declared.push(Declared {
                        name: target.to_owned(),
                        command: format!("make {}", shell::quoted(target)),
                        ..Declared::default()
                    });
                    declared.len() - 1
                });
            declared[at].adds(
                Vec::new(),
                prerequisites.clone(),
                may_skip_the_prerequisites,
            );
            for recipe in &rule.recipe {
                let (line, is_set_on_a_condition) = file.expand_and_tell(&recipe.line, target);
                let runs = by_their_names(&line)
                    .replace("$$", "$")
                    .lines()
                    .map(|line| without_its_marks(line, &['@', '-', '+', ' ', '\t']))
                    .collect();
                let may_be_skipped = recipe.may_be_skipped || is_set_on_a_condition;
                declared[at].adds(runs, Vec::new(), may_be_skipped);
            }
        }
    }
    for target in &mut declared {
        target.is_made_by_a_pattern = target.runs.is_empty()
            && !phony.contains(&target.name)
            && other_targets.matches_pattern(&target.name);
    }
    let default_goal = file.default_goal();
    for target in &mut declared {
        target.is_the_default = default_goal.as_ref() == Some(&target.name);
        target.only_called = target.name.contains(['/', '.']) && !phony.contains(&target.name);
    }
    let left_out = file
        .included
        .iter()
        .flat_map(|(line, names)| {
            file.expand(names)
                .split_whitespace()
                .map(|name| (*line, name.to_owned()))
                .collect::<Vec<_>>()
        })
        .filter(|(_, name)| place.has(name))
        .map(|(line, name)| {
            format!("line {line}: it includes {name}, whose targets are not listed")
        })
        .collect();
    Ok(Contents {
        declared,
        other_targets,
        left_out,
        ..Contents::default()
    })
}

fn by_their_names(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((at, name)) = next_reference(rest) {
        out.push_str(&rest[..at.start]);
        out.push_str(&name.to_lowercase());
        rest = &rest[at.end..];
    }
    out.push_str(rest);
    out
}

fn is_special(target: &str) -> bool {
    target
        .strip_prefix('.')
        .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_uppercase()))
}

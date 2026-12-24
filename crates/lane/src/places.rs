use std::path::{Path, PathBuf};

use regex::Regex;

use crate::{BASE_DIR, LANDING_DIR, WORK_DIR};

pub const PATH_OUTSIDE_THE_CHECKOUT: &str = "[path outside the checkout]";
const THE_CHECKOUT: &str = "the checkout";
const LINE_BREAKS: [char; 7] = [
    '\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}',
];
const QUOTES: [char; 3] = ['"', '\'', '`'];
const ENDS_A_SENTENCE_OR_EMPHASIS: [char; 5] = ['.', '!', '?', '*', '_'];
const LEADS_IN: [char; 3] = ['*', '_', '+'];

const TERMINAL_STYLE: &str = r"(?:\x1b|\\u\{1b\}|\\x1b)\[[0-9;?]*[A-Za-z]";
const MAY_START_A_PATH: &str =
    r"(?P<web>(?:https?|ssh|git)://[\w.@-]+(?::\d+)?(?:/[\w.~%+@-]*)*)|~(?:[A-Za-z_][\w.-]*)?/|/";
const TO_THE_END_OF_A_PATH: &str =
    r#"^(?:\\.|\{[^}\s]*\}|\([^)\s]*\)|\[[^\]\s]*\]|'\w|[^\s"'`<>()\[\]{}|;,:\\])+"#;

#[derive(Debug, Clone)]
pub struct Places {
    roots: Vec<String>,
    state_dirs: Vec<String>,
    tree_below_state: Regex,
    terminal_style: Regex,
    may_start_a_path: Regex,
    to_the_end_of_a_path: Regex,
}

fn spellings(dir: &Path) -> Vec<String> {
    let mut spelled: Vec<String> = [std::path::absolute(dir), std::fs::canonicalize(dir)]
        .into_iter()
        .filter_map(Result::ok)
        .chain([PathBuf::from(dir)])
        .map(|path| path.to_string_lossy().trim_end_matches('/').to_owned())
        .filter(|path| path.starts_with('/'))
        .collect();
    spelled.sort();
    spelled.dedup();
    spelled
}

fn is_in_a_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || "._-~*+/}".contains(c)
}

fn a_path_may_start_after(before: &str) -> bool {
    let word = &before[before.trim_end_matches(is_in_a_word).len()..];
    let escaped = before[..before.len() - word.len()].ends_with('\\');
    let word = if escaped {
        word.get(1..).unwrap_or(word)
    } else {
        word
    };
    word.trim_start_matches(LEADS_IN).is_empty() || word.starts_with('-')
}

impl Places {
    pub fn of(state_dir: &Path, root: Option<&Path>) -> Result<Places, regex::Error> {
        Ok(Places {
            roots: root.map(spellings).unwrap_or_default(),
            state_dirs: spellings(state_dir),
            tree_below_state: Regex::new(&format!(
                r"^/+(?:{WORK_DIR}|{LANDING_DIR}|{BASE_DIR})/+unit-\d+-a\d+"
            ))?,
            terminal_style: Regex::new(TERMINAL_STYLE)?,
            may_start_a_path: Regex::new(MAY_START_A_PATH)?,
            to_the_end_of_a_path: Regex::new(TO_THE_END_OF_A_PATH)?,
        })
    }

    pub fn first_line_without_paths(&self, text: &str) -> String {
        let line = self.first_line(text, |line| {
            line.split(|c: char| c.is_whitespace() || c.is_control())
                .filter(|word| !word.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        });
        self.without_paths(&line)
    }

    pub fn first_line(&self, text: &str, spaced: impl Fn(&str) -> String) -> String {
        text.split(LINE_BREAKS)
            .map(|line| spaced(&self.terminal_style.replace_all(line, "")))
            .find(|line| !line.is_empty())
            .unwrap_or_default()
    }

    pub fn without_paths(&self, line: &str) -> String {
        let mut said = String::new();
        let mut told = 0;
        let mut read = 0;
        while let Some(found) = self.may_start_a_path.captures_at(line, read) {
            let Some(here) = found.get(0) else {
                break;
            };
            read = here.end();
            let start = here.start();
            if found.name("web").is_some() || !a_path_may_start_after(&line[..start]) {
                continue;
            }
            let Some((shown, length)) =
                self.shown_for(&line[start..], line[..start].chars().last())
            else {
                continue;
            };
            said.push_str(&line[told..start]);
            said.push_str(shown);
            told = start + length;
            read = told;
        }
        said.push_str(&line[told..]);
        said
    }

    fn shown_for(&self, path: &str, before: Option<char>) -> Option<(&'static str, usize)> {
        let whole = self.whole_path(path);
        let named = named_part(whole);
        if named.trim_matches('/').is_empty() {
            return None;
        }
        let climbs = whole.split('/').any(|part| part == "..");
        if let Some(rest) = self.below_a_tree(path).filter(|_| !climbs) {
            let inside = rest.trim_start_matches('/');
            let shown = if self.goes_on(inside) {
                ""
            } else {
                THE_CHECKOUT
            };
            return Some((shown, path.len() - inside.len()));
        }
        let quoted = before
            .filter(|before| QUOTES.contains(before))
            .and_then(|quote| path.find(quote));
        Some((PATH_OUTSIDE_THE_CHECKOUT, quoted.unwrap_or(named.len())))
    }

    fn whole_path<'t>(&self, text: &'t str) -> &'t str {
        self.to_the_end_of_a_path
            .find(text)
            .map_or("", |path| path.as_str())
    }

    fn goes_on(&self, rest: &str) -> bool {
        !named_part(self.whole_path(rest)).is_empty()
    }

    fn below<'t>(&self, path: &'t str, dirs: &[String]) -> Option<&'t str> {
        dirs.iter()
            .filter_map(|dir| path.strip_prefix(dir.as_str()))
            .find(|rest| rest.starts_with('/') || !self.goes_on(rest))
    }

    fn below_a_tree<'t>(&self, path: &'t str) -> Option<&'t str> {
        let Some(in_state) = self.below(path, &self.state_dirs) else {
            return self.below(path, &self.roots);
        };
        let tree = self.tree_below_state.find(in_state)?;
        let rest = &in_state[tree.end()..];
        (rest.starts_with('/') || !self.goes_on(rest)).then_some(rest)
    }
}

fn named_part(path: &str) -> &str {
    path.trim_end_matches(ENDS_A_SENTENCE_OR_EMPHASIS)
}

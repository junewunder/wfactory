use std::path::{Path, PathBuf};

use regex::Regex;

pub const READ_AS_A_PATTERN: [char; 4] = ['*', '?', '[', '{'];
const MOST_ENTRIES_READ: usize = 10_000;

pub fn matching(folder: &Path, pattern: &str) -> Vec<PathBuf> {
    let mut found = vec![folder.to_path_buf()];
    for part in pattern.split('/').filter(|part| !part.is_empty()) {
        if !part.contains(READ_AS_A_PATTERN) {
            for path in &mut found {
                path.push(part);
            }
            continue;
        }
        let Some(name) = as_a_regex(part) else {
            return Vec::new();
        };
        let takes_hidden_ones = part.starts_with(['.', '{']);
        found = found
            .iter()
            .filter_map(|above| above.read_dir().ok())
            .flatten()
            .flatten()
            .take(MOST_ENTRIES_READ)
            .filter(|entry| {
                let called = entry.file_name();
                let called = called.to_string_lossy();
                (takes_hidden_ones || !called.starts_with('.')) && name.is_match(&called)
            })
            .map(|entry| entry.path())
            .collect();
    }
    found
}

fn as_a_regex(part: &str) -> Option<Regex> {
    let mut regex = String::from("^");
    let mut in_braces = 0_u32;
    let mut in_brackets = false;
    let mut opens_brackets = false;
    for letter in part.chars() {
        let is_first_in_brackets = std::mem::replace(&mut opens_brackets, letter == '[');
        match letter {
            '!' if in_brackets && is_first_in_brackets => {
                regex.push('^');
                continue;
            }
            ']' => in_brackets = false,
            _ if in_brackets => {}
            '[' => in_brackets = true,
            '*' => {
                regex.push_str(".*");
                continue;
            }
            '?' => {
                regex.push('.');
                continue;
            }
            '{' => {
                in_braces += 1;
                regex.push_str("(?:");
                continue;
            }
            '}' if in_braces > 0 => {
                in_braces -= 1;
                regex.push(')');
                continue;
            }
            ',' if in_braces > 0 => {
                regex.push('|');
                continue;
            }
            _ => {
                regex.push_str(&regex::escape(&letter.to_string()));
                continue;
            }
        }
        regex.push(letter);
    }
    regex.push('$');
    Regex::new(&regex).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pattern_is_filled_in_with_the_files_that_are_there() {
        let made = tempfile::tempdir().unwrap();
        let folder = made.path().canonicalize().unwrap();
        std::fs::create_dir(folder.join("hooks")).unwrap();
        std::fs::create_dir(folder.join(".hidden")).unwrap();
        for file in ["hooks/pre-commit", "hooks/pre-push", "hooks/a.txt"] {
            std::fs::write(folder.join(file), "").unwrap();
        }
        for (pattern, names) in [
            (
                "hooks/*",
                vec!["hooks/a.txt", "hooks/pre-commit", "hooks/pre-push"],
            ),
            ("h*/pre-?ush", vec!["hooks/pre-push"]),
            ("hooks/[ab].txt", vec!["hooks/a.txt"]),
            ("hooks{,.off}", vec!["hooks"]),
            (
                "hooks/pre-{commit,push}",
                vec!["hooks/pre-commit", "hooks/pre-push"],
            ),
            ("hooks/[!ab]*sh", vec!["hooks/pre-push"]),
            ("*", vec!["hooks"]),
            (".[!.]*", vec![".hidden"]),
            ("away/*", vec![]),
        ] {
            let mut found = matching(&folder, pattern);
            found.sort();
            let names: Vec<PathBuf> = names.into_iter().map(|name| folder.join(name)).collect();
            assert_eq!(found, names, "{pattern}");
        }
    }
}

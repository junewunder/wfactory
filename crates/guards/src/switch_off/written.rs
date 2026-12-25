use std::path::{Path, PathBuf};

use regex::Regex;
use wf::guard::{Asked, where_it_is_or_would_be};
use wf::report::shell::Ran;

const READ_AS_A_PATTERN: [char; 4] = ['*', '?', '[', '{'];
const RUNS_THE_FILE: u32 = 0o100;

pub fn files_written(asked: &Asked<'_>) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = asked
        .written_files()
        .into_iter()
        .map(Path::to_path_buf)
        .collect();
    for found in asked.ran_in_folders() {
        let Some(folder) = &found.folder else {
            continue;
        };
        for word in changed_by(&found.ran) {
            if word.contains(READ_AS_A_PATTERN) {
                files.extend(matching(folder, word));
            } else {
                files.push(where_it_is_or_would_be(&folder.join(word)));
            }
        }
    }
    files
}

fn changed_by(ran: &Ran) -> Vec<&str> {
    let args = || ran.args.iter().map(String::as_str);
    let operands = || args().filter(|arg| !arg.starts_with('-'));
    match ran.program.as_str() {
        "rm" | "unlink" | "truncate" | "shred" => operands().collect(),
        "sed" | "perl" if args().any(edits_in_place) => operands().collect(),
        "chmod" => {
            let mode = args().find(|arg| !arg.starts_with("--"));
            if mode.is_some_and(takes_the_right_to_run_away) {
                operands().collect()
            } else {
                Vec::new()
            }
        }
        "mv" => {
            let mut moved: Vec<&str> = operands().collect();
            if moved.len() > 1 {
                moved.pop();
            }
            moved
        }
        "ln" => operands().skip(1).last().into_iter().collect(),
        "dd" => args().filter_map(|arg| arg.strip_prefix("of=")).collect(),
        "find" if args().any(|arg| arg == "-delete") => {
            args().take_while(|arg| !arg.starts_with('-')).collect()
        }
        _ => Vec::new(),
    }
}

fn edits_in_place(arg: &str) -> bool {
    arg.starts_with("--in-place")
        || arg
            .strip_prefix('-')
            .is_some_and(|letters| !letters.starts_with('-') && letters.contains('i'))
}

fn takes_the_right_to_run_away(mode: &str) -> bool {
    match u32::from_str_radix(mode, 8) {
        Ok(bits) => bits & RUNS_THE_FILE == 0,
        Err(_) => mode.split(',').any(|change| {
            change
                .split_once('-')
                .is_some_and(|(_, taken)| taken.contains('x'))
        }),
    }
}

fn matching(folder: &Path, pattern: &str) -> Vec<PathBuf> {
    let mut found = vec![folder.to_path_buf()];
    if pattern.starts_with('/') {
        found = vec![PathBuf::from("/")];
    }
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
        found = found
            .iter()
            .filter_map(|above| above.read_dir().ok())
            .flatten()
            .flatten()
            .filter(|entry| name.is_match(&entry.file_name().to_string_lossy()))
            .map(|entry| entry.path())
            .collect();
    }
    found
        .iter()
        .map(|path| where_it_is_or_would_be(path))
        .collect()
}

fn as_a_regex(part: &str) -> Option<Regex> {
    let mut regex = String::from("^");
    let mut in_braces = 0_u32;
    let mut in_brackets = false;
    for letter in part.chars() {
        match letter {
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
            ("away/*", vec![]),
        ] {
            let mut found = matching(&folder, pattern);
            found.sort();
            let names: Vec<PathBuf> = names.into_iter().map(|name| folder.join(name)).collect();
            assert_eq!(found, names, "{pattern}");
        }
    }

    #[test]
    fn a_mode_takes_the_right_to_run_away_only_when_the_owner_loses_it() {
        for (mode, taken) in [
            ("-x", true),
            ("a-x", true),
            ("u-rwx", true),
            ("644", true),
            ("0000", true),
            ("+x", false),
            ("755", false),
            ("u+x", false),
            ("go-w", false),
        ] {
            assert_eq!(takes_the_right_to_run_away(mode), taken, "{mode}");
        }
    }
}

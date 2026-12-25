use std::path::{Component, Path, PathBuf};

use regex::Regex;

pub const READ_AS_A_PATTERN: [char; 4] = ['*', '?', '[', '{'];
const MOST_ENTRIES_READ: usize = 10_000;
const MOST_WORDS_FROM_BRACES: usize = 1_000;
const BETWEEN_THE_ENDS_OF_A_RANGE: &str = "..";

pub fn without_dots(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                plain.pop();
            }
            part => plain.push(part),
        }
    }
    plain
}

pub fn matching(folder: &Path, pattern: &str) -> Vec<PathBuf> {
    with_braces_filled_in(pattern)
        .iter()
        .flat_map(|pattern| matching_one(folder, pattern))
        .collect()
}

pub fn with_braces_filled_in(word: &str) -> Vec<String> {
    let mut words = Vec::new();
    fill_in_braces(word.to_owned(), &mut words);
    words
}

fn fill_in_braces(word: String, words: &mut Vec<String>) {
    if words.len() >= MOST_WORDS_FROM_BRACES {
        return;
    }
    let Some((before, choices, after)) = first_choice_in_braces(&word) else {
        words.push(word);
        return;
    };
    for choice in choices {
        fill_in_braces(format!("{before}{choice}{after}"), words);
    }
}

fn first_choice_in_braces(word: &str) -> Option<(&str, Vec<String>, &str)> {
    let mut from = 0;
    while let Some(opens) = word[from..].find('{').map(|at| from + at) {
        let inside = &word[opens + 1..];
        let closes = closing_brace(inside);
        if word[..opens].ends_with('$') {
            from = opens + 1 + closes?;
            continue;
        }
        if let Some(closes) = closes
            && let Some(choices) = choices_among(&inside[..closes])
        {
            return Some((&word[..opens], choices, &inside[closes + 1..]));
        }
        from = opens + 1;
    }
    None
}

pub fn closing_brace(inside: &str) -> Option<usize> {
    let mut deeper = 0_usize;
    inside.char_indices().find_map(|(at, letter)| {
        match letter {
            '{' => deeper += 1,
            '}' if deeper == 0 => return Some(at),
            '}' => deeper -= 1,
            _ => {}
        }
        None
    })
}

fn choices_among(inside: &str) -> Option<Vec<String>> {
    let mut deeper = 0_usize;
    let choices: Vec<String> = inside
        .split(|letter| {
            match letter {
                '{' => deeper += 1,
                '}' => deeper = deeper.saturating_sub(1),
                _ => {}
            }
            letter == ',' && deeper == 0
        })
        .map(str::to_owned)
        .collect();
    if choices.len() > 1 {
        return Some(choices);
    }
    let (first, last) = inside.split_once(BETWEEN_THE_ENDS_OF_A_RANGE)?;
    if let (Ok(first), Ok(last)) = (first.parse::<i64>(), last.parse::<i64>()) {
        let (low, high) = (first.min(last), first.max(last));
        let numbers = (low..=high).take(MOST_WORDS_FROM_BRACES);
        return Some(numbers.map(|number| number.to_string()).collect());
    }
    let (first, last) = (first.parse::<char>().ok()?, last.parse::<char>().ok()?);
    let are_letters = first.is_ascii_alphabetic() && last.is_ascii_alphabetic();
    are_letters.then(|| {
        (first.min(last)..=first.max(last))
            .map(String::from)
            .collect()
    })
}

fn matching_one(folder: &Path, pattern: &str) -> Vec<PathBuf> {
    let mut found = vec![folder.to_path_buf()];
    for part in pattern.split('/').filter(|part| !part.is_empty()) {
        let name = part
            .contains(READ_AS_A_PATTERN)
            .then(|| as_a_regex(part))
            .flatten();
        let Some(name) = name else {
            for path in &mut found {
                path.push(part);
            }
            continue;
        };
        let takes_hidden_ones = part.starts_with('.');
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
            ("hooks{,.off}", vec!["hooks", "hooks.off"]),
            ("{hooks/*.txt,.hid*}", vec![".hidden", "hooks/a.txt"]),
            ("hooks/[b-a]", vec!["hooks/[b-a]"]),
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
    #[test]
    fn braces_become_words_of_their_own_before_anything_else_is_read() {
        for (word, words) in [
            ("{target,../b}", vec!["target", "../b"]),
            ("~/{a/b,c}/d", vec!["~/a/b/d", "~/c/d"]),
            (
                "{a,b{1,2}}{,/c}",
                vec!["a", "a/c", "b1", "b1/c", "b2", "b2/c"],
            ),
            ("a{1..3}", vec!["a1", "a2", "a3"]),
            ("{c..a}", vec!["a", "b", "c"]),
            ("${A:-{b,c}}/{d,e}", vec!["${A:-{b,c}}/d", "${A:-{b,c}}/e"]),
            ("a/{}", vec!["a/{}"]),
            ("{a}{b", vec!["{a}{b"]),
            ("{a{b,c}}", vec!["{ab}", "{ac}"]),
        ] {
            assert_eq!(with_braces_filled_in(word), words, "{word}");
        }
        let endless = "{1..9999999999}{a,b}".repeat(9);
        assert_eq!(
            with_braces_filled_in(&endless).len(),
            MOST_WORDS_FROM_BRACES
        );
    }
}

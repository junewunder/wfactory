use std::path::{Path, PathBuf};

use regex::Regex;
use wf::guard::{Asked, where_it_is_or_would_be};
use wf::report::shell::{self, RanIn};

const READ_AS_A_PATTERN: [char; 4] = ['*', '?', '[', '{'];
const RUNS_THE_FILE: u32 = 0o100;
const HOME: [&str; 3] = ["~", "$HOME", "${HOME}"];
const LINKS_FOLLOWED: usize = 40;
const FILLED_IN_LATER: &str = "{}";
const GIVEN_TO_A_SCRIPT: [&str; 4] = ["$@", "$*", "$0", "$1"];
const FOUND_THERE: &str = "what-find-finds";
const FIND: &str = "find";
const CHMODS_OWN_LETTERS: [char; 8] = ['R', 'v', 'c', 'f', 'h', 'H', 'L', 'P'];
const TAKES_THE_MODE_OF_ANOTHER_FILE: &str = "--ref";

pub fn files_written(asked: &Asked<'_>) -> Vec<PathBuf> {
    let mut named: Vec<PathBuf> = asked
        .written_files_as_named()
        .into_iter()
        .map(Path::to_path_buf)
        .collect();
    let mut searched: Vec<PathBuf> = Vec::new();
    for found in asked.ran_in_folders() {
        let folder = found.folder.as_deref();
        let (program, args) = (found.ran.program.as_str(), &found.ran.args);
        if program == FIND {
            searched = searched_by_find(args)
                .into_iter()
                .flat_map(|word| named_by(word, folder))
                .collect();
        }
        named.extend(
            changed_by(program, args)
                .into_iter()
                .flat_map(|word| named_by(word, folder)),
        );
        named.extend(
            searched
                .iter()
                .filter(|start| changes_what_is_found_below(start, &found))
                .cloned(),
        );
    }
    named.iter().flat_map(|path| places_of(path)).collect()
}

fn places_of(named: &Path) -> Vec<PathBuf> {
    let mut places = Vec::new();
    let mut next = named.to_path_buf();
    for _ in 0..LINKS_FOLLOWED {
        let (Some(folder), Some(name)) = (next.parent(), next.file_name()) else {
            break;
        };
        let folder = where_it_is_or_would_be(folder);
        let place = folder.join(name);
        let leads_to = place.read_link();
        places.push(place);
        match leads_to {
            Ok(target) => next = folder.join(target),
            Err(_) => return places,
        }
    }
    places.push(where_it_is_or_would_be(named));
    places
}

fn named_by(word: &str, folder: Option<&Path>) -> Vec<PathBuf> {
    let below_home = HOME
        .iter()
        .filter_map(|home| word.strip_prefix(home))
        .find(|rest| rest.is_empty() || rest.starts_with('/'));
    let (from, rest) = match below_home {
        Some(rest) => (std::env::home_dir(), rest),
        None if word.starts_with('/') => (Some(PathBuf::from("/")), word),
        None => (folder.map(Path::to_path_buf), word),
    };
    let rest = rest.trim_start_matches('/');
    match from {
        None => Vec::new(),
        Some(from) if rest.contains(READ_AS_A_PATTERN) => matching(&from, rest),
        Some(from) => vec![from.join(rest)],
    }
}

fn searched_by_find(args: &[String]) -> Vec<&str> {
    let mut rest = args;
    while let [flag, after @ ..] = rest
        && (["-H", "-L", "-P", "-D"].contains(&flag.as_str()) || flag.starts_with("-O"))
    {
        rest = after.get(usize::from(flag == "-D")..).unwrap_or_default();
    }
    let starts: Vec<&str> = rest
        .iter()
        .map(String::as_str)
        .take_while(|arg| !arg.starts_with(['-', '(', '!']))
        .collect();
    if starts.is_empty() { vec!["."] } else { starts }
}

fn changes_what_is_found_below(start: &Path, found: &RanIn) -> bool {
    if found.ran.program == FIND {
        return false;
    }
    let one_found = start.join(FOUND_THERE);
    let filled_in = one_found.to_string_lossy();
    let is_handed_on = found.ran.args.iter().any(|arg| arg == FILLED_IN_LATER);
    let stands_for_it: Vec<&str> = found
        .filled_in_later
        .iter()
        .map(String::as_str)
        .filter(|word| !word.is_empty())
        .chain([FILLED_IN_LATER])
        .chain(GIVEN_TO_A_SCRIPT.into_iter().filter(|_| is_handed_on))
        .collect();
    let args: Vec<String> = found
        .ran
        .args
        .iter()
        .map(
            |arg| match stands_for_it.iter().find(|word| arg.contains(**word)) {
                Some(word) => arg.replace(word, &filled_in),
                None => arg.clone(),
            },
        )
        .collect();
    if args == found.ran.args {
        return false;
    }
    let typed: Vec<String> = std::iter::once(&found.ran.program)
        .chain(&args)
        .map(|word| format!("'{}'", word.replace('\'', "'\\''")))
        .collect();
    let folder = found.folder.as_deref().unwrap_or(start);
    changed_by(&found.ran.program, &args).contains(&&*filled_in)
        || shell::files_written(&typed.join(" "), folder)
            .named
            .contains(&one_found)
}

fn changed_by<'a>(program: &str, args: &'a [String]) -> Vec<&'a str> {
    let all = args;
    let args = || all.iter().map(String::as_str);
    let operands = || args().filter(|arg| !arg.starts_with('-'));
    match program {
        "rm" | "unlink" | "truncate" | "shred" => operands().collect(),
        "sed" | "perl" if args().any(edits_in_place) => operands().collect(),
        "chmod" => changed_by_chmod(all),
        "mv" => {
            let mut moved: Vec<&str> = operands().collect();
            if moved.len() > 1 {
                moved.pop();
            }
            moved
        }
        "ln" => operands().skip(1).last().into_iter().collect(),
        "dd" => args().filter_map(|arg| arg.strip_prefix("of=")).collect(),
        FIND if args().any(|arg| arg == "-delete") => searched_by_find(all),
        _ => Vec::new(),
    }
}

fn changed_by_chmod(args: &[String]) -> Vec<&str> {
    let (options, mut files): (Vec<&str>, Vec<&str>) = args
        .iter()
        .map(String::as_str)
        .partition(|arg| arg.starts_with('-'));
    let takes_it_from_another_file = options
        .iter()
        .any(|option| option.starts_with(TAKES_THE_MODE_OF_ANOTHER_FILE));
    let mut modes: Vec<String> = options
        .iter()
        .filter_map(|option| option.strip_prefix('-'))
        .filter(|letters| !letters.starts_with('-'))
        .map(|letters| letters.trim_start_matches(CHMODS_OWN_LETTERS))
        .filter(|mode| !mode.is_empty())
        .map(|mode| format!("-{mode}"))
        .collect();
    if modes.is_empty() && !takes_it_from_another_file && !files.is_empty() {
        modes.push(files.remove(0).to_owned());
    }
    if takes_it_from_another_file || takes_the_right_to_run_away(&modes.join(",")) {
        files
    } else {
        Vec::new()
    }
}

fn edits_in_place(arg: &str) -> bool {
    arg.starts_with("--in-place")
        || arg
            .strip_prefix('-')
            .is_some_and(|letters| !letters.starts_with('-') && letters.contains('i'))
}

fn takes_the_right_to_run_away(mode: &str) -> bool {
    if let Some(bits) = as_octal(mode) {
        return bits & RUNS_THE_FILE == 0;
    }
    let mut is_taken = false;
    for change in mode.split(',') {
        let whose = change.trim_start_matches(['u', 'g', 'o', 'a']);
        let who = &change[..change.len() - whose.len()];
        if !who.is_empty() && !who.contains(['u', 'a']) {
            continue;
        }
        for (at, sign) in whose.match_indices(['-', '+', '=']) {
            let after = &whose[at + 1..];
            let rights = after.split(['-', '+', '=']).next().unwrap_or(after);
            let names_it = match as_octal(rights) {
                Some(bits) => bits & RUNS_THE_FILE != 0,
                None => rights.contains(['x', 'X']),
            };
            let copies_from = |whose: &[char]| rights.contains(whose);
            is_taken = match sign {
                "+" => is_taken && !names_it,
                "-" => is_taken || names_it || copies_from(&['u', 'g', 'o']),
                _ => !names_it && (is_taken || !copies_from(&['u'])),
            };
        }
    }
    is_taken
}

fn as_octal(mode: &str) -> Option<u32> {
    let is_a_number = !mode.is_empty() && mode.bytes().all(|digit| digit.is_ascii_digit());
    is_a_number
        .then(|| u32::from_str_radix(mode, 8).ok())
        .flatten()
}

fn matching(folder: &Path, pattern: &str) -> Vec<PathBuf> {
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
    fn chmod_changes_its_files_whatever_options_stand_around_the_mode() {
        for (args, changed) in [
            ("-R -x a b", vec!["a", "b"]),
            ("-R 644 a", vec!["a"]),
            ("644 -R a", vec!["a"]),
            ("-v -x a", vec!["a"]),
            ("-Rx a", vec!["a"]),
            ("--recursive --verbose a=r a", vec!["a"]),
            ("-x -- a", vec!["a"]),
            ("--reference=b a", vec!["a"]),
            ("-R 755 a", vec![]),
            ("-R -w a", vec![]),
            ("-v +x a", vec![]),
        ] {
            let args: Vec<String> = args.split(' ').map(str::to_owned).collect();
            assert_eq!(changed_by_chmod(&args), changed, "{args:?}");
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
            ("a=r", true),
            ("u=rw", true),
            ("=", true),
            ("u=rw,u+x", false),
            ("-w-x", true),
            ("u=rwx,go=r", false),
            ("go=r", false),
            ("go-x", false),
            ("a=644", true),
            ("+644", false),
        ] {
            assert_eq!(takes_the_right_to_run_away(mode), taken, "{mode}");
        }
    }
}

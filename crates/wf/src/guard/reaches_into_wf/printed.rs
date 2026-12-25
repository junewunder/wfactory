use std::path::Path;

use super::calls::{FIND, named_wholly, place, starting_folders};
use crate::report::shell::{Flags, flags};

const PRINT_THE_NAMES_GIVEN: [&str; 5] = ["dirname", "echo", "printf", "readlink", "realpath"];
const A_BARE_NAME: &str = "a-name-it-printed";
const HERE: &str = ".";

const LS: &str = "ls";
const LS_FLAGS: Flags = flags(
    "ITw",
    &[
        "block-size",
        "format",
        "hide",
        "ignore",
        "indicator-style",
        "quoting-style",
        "sort",
        "tabsize",
        "time",
        "time-style",
        "width",
    ],
);

const FIND_PRINTS_AS_ASKED: &str = "-printf";
const PRINT_THE_FOLDER_TOO: [&str; 2] = ["%p", "%h"];

const RIPGREP: &str = "rg";
const RIPGREP_FLAGS: Flags = flags(
    "ABCEMTdefgjmrt",
    &[
        "after-context",
        "before-context",
        "color",
        "colors",
        "context",
        "context-separator",
        "dfa-size-limit",
        "encoding",
        "engine",
        "field-context-separator",
        "field-match-separator",
        "file",
        "generate",
        "glob",
        "hostname-bin",
        "hyperlink-format",
        "iglob",
        "ignore-file",
        "max-columns",
        "max-count",
        "max-depth",
        "max-filesize",
        "maxdepth",
        "path-separator",
        "pre",
        "pre-glob",
        "regex-size-limit",
        "regexp",
        "replace",
        "sort",
        "sortr",
        "threads",
        "type",
        "type-add",
        "type-clear",
        "type-not",
    ],
);
const GREPS: [&str; 3] = ["egrep", "fgrep", "grep"];
const GREP_FLAGS: Flags = flags(
    "ABCDdefm",
    &[
        "after-context",
        "before-context",
        "binary-files",
        "context",
        "devices",
        "directories",
        "exclude",
        "exclude-dir",
        "exclude-from",
        "file",
        "group-separator",
        "include",
        "label",
        "max-count",
        "regexp",
    ],
);
const GIVE_THE_PATTERN: [&str; 4] = ["e", "f", "file", "regexp"];
const LISTS_FILES_WITH_NO_PATTERN: &str = "files";
const PRINT_NAMES_OF_FILES: [&str; 3] = ["l", "files-with-matches", "files-without-match"];
const GREP_PRINTS_NAMES_WITHOUT_A_MATCH: &str = "L";
const GREP_GOES_INTO_FOLDERS: [&str; 4] = ["R", "dereference-recursive", "r", "recursive"];

pub fn names_printed(program: &str, args: &[String], folder: Option<&Path>) -> Option<Vec<String>> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let printed = match program {
        LS => return Some(printed_by_ls(&words, folder)),
        FIND if prints_bare_names(&words) => return Some(vec![A_BARE_NAME.to_owned()]),
        FIND => starting_folders(args),
        RIPGREP => files_ripgrep_names(&words)?,
        _ if GREPS.contains(&program) => files_grep_names(&words)?,
        _ if PRINT_THE_NAMES_GIVEN.contains(&program) => words
            .into_iter()
            .filter(|word| !word.starts_with('-'))
            .flat_map(str::split_whitespace)
            .collect(),
        _ => return None,
    };
    let whole = printed
        .into_iter()
        .filter_map(|word| named_wholly(folder, word));
    Some(whole.collect())
}

fn printed_by_ls(words: &[&str], folder: Option<&Path>) -> Vec<String> {
    let (given, mut operands) = LS_FLAGS.read_among_operands(words);
    if operands.is_empty() {
        operands.push(HERE);
    }
    let names_folders_themselves = given.has(&["d", "directory"]);
    let printed = operands.into_iter().filter_map(|word| {
        let lists_what_is_in_it =
            !names_folders_themselves && place(folder, word).is_some_and(|there| there.is_dir());
        if lists_what_is_in_it {
            Some(A_BARE_NAME.to_owned())
        } else {
            named_wholly(folder, word)
        }
    });
    printed.collect()
}

fn prints_bare_names(words: &[&str]) -> bool {
    let mut after = words
        .iter()
        .skip_while(|word| **word != FIND_PRINTS_AS_ASKED);
    after.nth(1).is_some_and(|format| {
        !PRINT_THE_FOLDER_TOO
            .iter()
            .any(|asks| format.contains(asks))
    })
}

fn files_ripgrep_names<'a>(words: &[&'a str]) -> Option<Vec<&'a str>> {
    let (given, mut operands) = RIPGREP_FLAGS.read_among_operands(words);
    let has_no_pattern = given.has(&[LISTS_FILES_WITH_NO_PATTERN]);
    if !has_no_pattern && !given.has(&PRINT_NAMES_OF_FILES) {
        return None;
    }
    if !has_no_pattern && !given.has(&GIVE_THE_PATTERN) {
        operands = operands.split_off(operands.len().min(1));
    }
    if operands.is_empty() {
        operands.push(HERE);
    }
    Some(operands)
}

fn files_grep_names<'a>(words: &[&'a str]) -> Option<Vec<&'a str>> {
    let (given, mut operands) = GREP_FLAGS.read_among_operands(words);
    if !given.has(&PRINT_NAMES_OF_FILES) && !given.has(&[GREP_PRINTS_NAMES_WITHOUT_A_MATCH]) {
        return None;
    }
    if !given.has(&GIVE_THE_PATTERN) {
        operands = operands.split_off(operands.len().min(1));
    }
    if operands.is_empty() && given.has(&GREP_GOES_INTO_FOLDERS) {
        operands.push(HERE);
    }
    Some(operands)
}

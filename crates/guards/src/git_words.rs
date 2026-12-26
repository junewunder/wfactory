use std::path::Path;

use wf::shell_join;

use crate::patterns::without_dots;

pub const NAMED_AT_MOST: usize = 10;
pub const OFFERED_AT_MOST: usize = 40;
const READ_AS_A_PATTERN: [char; 4] = ['*', '?', '[', '\\'];
const ENDS_THE_FLAGS: &str = "--";
const GOES_TO: &str = "-C";
const COMMITS: &str = "commit";
const FLAGS_TAKING_THE_NEXT_WORD: [&str; 7] = [
    GOES_TO,
    "-c",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--config-env",
    "--attr-source",
];

pub fn subcommand(git_arguments: &[String]) -> Option<(&str, &[String])> {
    let mut rest = git_arguments;
    loop {
        let (word, after) = rest.split_first()?;
        rest = if FLAGS_TAKING_THE_NEXT_WORD.contains(&word.as_str()) {
            after.get(1..)?
        } else if word.starts_with('-') {
            after
        } else {
            return Some((word, after));
        };
    }
}

pub fn names_the_file(git_arguments: &[String], folder: &Path, file: &Path) -> bool {
    let Some((name, arguments)) = subcommand(git_arguments) else {
        return false;
    };
    let before = &git_arguments[..git_arguments.len() - arguments.len()];
    let folder = before
        .windows(2)
        .filter(|pair| pair[0] == GOES_TO)
        .fold(folder.to_path_buf(), |folder, pair| folder.join(&pair[1]));
    let folder = folder.canonicalize().unwrap_or(folder);
    let flags_end = arguments.iter().position(|word| word == ENDS_THE_FLAGS);
    arguments.iter().enumerate().any(|(at, word)| {
        let is_after_the_flags = flags_end.is_some_and(|end| at > end);
        let may_be_a_flags_value =
            name == COMMITS && at > 0 && arguments[at - 1].starts_with('-') && !is_after_the_flags;
        !may_be_a_flags_value
            && (is_after_the_flags || !word.starts_with('-'))
            && without_dots(&folder.join(word)) == file
    })
}

pub fn line_naming(elsewhere: Option<&Path>, does: &[&str], files: &[&Path]) -> String {
    let mut words = vec![String::from("git")];
    if let Some(tree) = elsewhere {
        words.extend([String::from("-C"), tree.display().to_string()]);
    }
    let names: Vec<String> = files
        .iter()
        .map(|file| file.display().to_string())
        .collect();
    if names
        .iter()
        .any(|name| name.starts_with(':') || name.contains(READ_AS_A_PATTERN))
    {
        words.push(String::from("--literal-pathspecs"));
    }
    words.extend(does.iter().map(|word| (*word).to_owned()));
    words.push(String::from(ENDS_THE_FLAGS));
    words.extend(names);
    shell_join(&words)
}

pub fn named(files: &[&Path]) -> String {
    let mut names: Vec<String> = files
        .iter()
        .take(NAMED_AT_MOST)
        .map(|file| file.display().to_string())
        .collect();
    if files.len() > NAMED_AT_MOST {
        names.push(format!("and {} more", files.len() - NAMED_AT_MOST));
    }
    names.join(", ")
}

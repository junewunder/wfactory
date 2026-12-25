use std::path::Path;

use wf::shell_join;

pub const NAMED_AT_MOST: usize = 10;
pub const OFFERED_AT_MOST: usize = 40;
const READ_AS_A_PATTERN: [char; 4] = ['*', '?', '[', '\\'];
const ENDS_THE_FLAGS: &str = "--";
const FLAGS_TAKING_THE_NEXT_WORD: [&str; 7] = [
    "-C",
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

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
            after.split_first()?.1
        } else if word.starts_with('-') {
            after
        } else {
            return Some((word, after));
        };
    }
}

use std::path::{Path, PathBuf};

use harness_file::Command;

const AROUND_A_WORD_OF_A_SHELL: &[char] = &['"', '\'', ';', '|', '&', '<', '>', '(', ')'];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StartedBy {
    Script(PathBuf),
    Command(Command),
}

impl StartedBy {
    pub(super) fn program_and_args(&self, top: &Path) -> (PathBuf, Vec<String>) {
        let command = match self {
            StartedBy::Script(script) => return (script.clone(), Vec::new()),
            StartedBy::Command(command) => command,
        };
        let mut words = command.words().into_iter();
        let program = words.next().unwrap_or_default();
        let program = match program.contains('/') {
            true => top.join(program),
            false => PathBuf::from(program),
        };
        (program, words.collect())
    }

    pub(crate) fn files(&self, top: &Path) -> Vec<PathBuf> {
        let command = match self {
            StartedBy::Script(script) => return vec![script.clone()],
            StartedBy::Command(command) => command,
        };
        let words: Vec<&str> = match command {
            Command::Words(words) => words.iter().map(String::as_str).collect(),
            Command::Shell(line) => line
                .split_whitespace()
                .map(|word| word.trim_matches(AROUND_A_WORD_OF_A_SHELL))
                .collect(),
        };
        let relative = words
            .into_iter()
            .filter(|word| Path::new(word).is_relative());
        relative
            .map(|word| top.join(word))
            .filter(|file| file.is_file())
            .collect()
    }

    pub(crate) fn command(&self) -> Option<Vec<String>> {
        match self {
            StartedBy::Script(_) => None,
            StartedBy::Command(command) => Some(command.words()),
        }
    }
}

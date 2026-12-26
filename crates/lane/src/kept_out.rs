use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use secrets::{ReadList, Secrets, Words};

use crate::DEFAULT_GIT_LIMIT;
use crate::git::{Ran, Tool, ToolError, ran_with_limit};
use crate::github_repository::github_repositories;

pub const LIST_SETTING: &str = "wf.keptOutWords";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListedWords {
    pub words: Words,
    pub lists: usize,
    pub lists_not_read: usize,
    pub lines_not_read: usize,
}

impl ListedWords {
    pub fn is_read_whole(&self) -> bool {
        self.lists_not_read == 0 && self.lines_not_read == 0
    }

    pub fn hidden(&self) -> Secrets {
        Secrets::of_words(self.words.clone())
    }

    fn adds(&mut self, list: &Path) {
        self.lists += 1;
        let text = Some(list)
            .filter(|list| list.is_absolute())
            .and_then(|list| std::fs::read(list).ok());
        let Some(text) = text else {
            self.lists_not_read += 1;
            return;
        };
        let ReadList {
            words,
            lines_not_read,
        } = Words::listed_in(&String::from_utf8_lossy(&text));
        self.words = std::mem::take(&mut self.words).and(words);
        self.lines_not_read += lines_not_read;
    }
}

static LISTED_HERE: OnceLock<Secrets> = OnceLock::new();

pub fn without_listed_words(text: &str) -> String {
    LISTED_HERE
        .get_or_init(|| listed_words_but_for_addresses(Path::new(".")).hidden())
        .hide_listed(text)
}

pub(crate) fn git_unlogged(folder: &Path, args: &[&str]) -> Result<Ran, ToolError> {
    ran_with_limit(Tool::git(), folder, args, DEFAULT_GIT_LIMIT, &[])
}

pub fn listed_words(folder: &Path) -> ListedWords {
    let mut listed = ListedWords::default();
    match lists_named(folder) {
        Ok(lists) => lists.iter().for_each(|list| listed.adds(list)),
        Err(_) => listed.lists_not_read += 1,
    }
    listed
}

pub fn listed_words_but_for_addresses(folder: &Path) -> ListedWords {
    let mut listed = listed_words(folder);
    if listed.words.is_empty() {
        return listed;
    }
    let mut words = std::mem::take(&mut listed.words).sparing(&whole_path(folder));
    for repository in github_repositories(folder, None).into_iter().flatten() {
        if let Some((owner, name)) = repository.split_once('/') {
            words = words.sparing_the_repository(owner, name);
        }
    }
    listed.words = words;
    listed
}

fn whole_path(folder: &Path) -> String {
    let whole = folder.canonicalize();
    whole
        .unwrap_or_else(|_| folder.to_path_buf())
        .display()
        .to_string()
}

fn lists_named(folder: &Path) -> Result<Vec<PathBuf>, ToolError> {
    let args = ["config", "--type=path", "--get-all", LIST_SETTING];
    let ran = git_unlogged(folder, &args)?;
    match ran.code {
        Some(0) => Ok(ran.stdout.lines().map(PathBuf::from).collect()),
        Some(1) => Ok(Vec::new()),
        _ => Err(crate::git::failed(folder, &args, &ran)),
    }
}

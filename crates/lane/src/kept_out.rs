use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{PoisonError, RwLock};
use std::time::Duration;

use secrets::{ReadList, Secrets, Words};

use crate::DEFAULT_GIT_LIMIT;
use crate::git::{Ran, Tool, ToolError, ran_with_limit};
use crate::github_repository::github_repositories;

pub const LIST_SETTING: &str = "wf.keptOutWords";
const TIME_TO_NAME_THE_LISTS: Duration = Duration::from_secs(3);
const HERE: &str = ".";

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

#[derive(Default)]
struct ListedSoFar {
    folders: BTreeSet<PathBuf>,
    hidden: Secrets,
}

static LISTED_SO_FAR: RwLock<Option<ListedSoFar>> = RwLock::new(None);

fn of_those_so_far<T>(tell: impl FnOnce(&ListedSoFar) -> T) -> Option<T> {
    let so_far = LISTED_SO_FAR.read();
    so_far
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .map(tell)
}

pub fn hides_only_words_listed_in<'a>(folders: impl IntoIterator<Item = &'a Path>) {
    LISTED_SO_FAR
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_default()
        .folders
        .insert(PathBuf::from(HERE));
    for folder in folders {
        hides_words_listed_in(folder);
    }
}

fn hides_words_listed_in(folder: &Path) {
    let is_known = of_those_so_far(|so_far| so_far.folders.contains(folder));
    if is_known == Some(true) {
        return;
    }
    let hidden = listed_words_but_for_addresses(folder).hidden();
    let mut so_far = LISTED_SO_FAR
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    let so_far = so_far.get_or_insert_default();
    if so_far.folders.insert(folder.to_path_buf()) {
        so_far.hidden = std::mem::take(&mut so_far.hidden).and(&hidden);
    }
}

pub fn without_listed_words(text: &str) -> String {
    hides_words_listed_in(Path::new(HERE));
    of_those_so_far(|so_far| so_far.hidden.hide_listed(text)).unwrap_or_else(|| text.to_owned())
}

pub(crate) fn git_unlogged(folder: &Path, args: &[&str]) -> Result<Ran, ToolError> {
    ran_with_limit(Tool::git(), folder, args, DEFAULT_GIT_LIMIT, &[])
}

pub fn listed_words(folder: &Path) -> ListedWords {
    listed_words_of_each([folder])
}

pub fn listed_words_of_each<'a>(folders: impl IntoIterator<Item = &'a Path>) -> ListedWords {
    let mut listed = ListedWords::default();
    let mut lists = Vec::new();
    for folder in folders {
        match lists_named(folder) {
            Ok(named) => lists.extend(named),
            Err(_) => listed.lists_not_read += 1,
        }
    }
    let mut read = BTreeSet::new();
    for list in &lists {
        if read.insert(list) {
            listed.adds(list);
        }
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
    let ran = ran_with_limit(Tool::git(), folder, &args, TIME_TO_NAME_THE_LISTS, &[])?;
    match ran.code {
        Some(0) => Ok(ran.stdout.lines().map(PathBuf::from).collect()),
        Some(1) => Ok(Vec::new()),
        _ => Err(crate::git::failed(folder, &args, &ran)),
    }
}

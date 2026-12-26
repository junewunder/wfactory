use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use secrets::{ReadList, Secrets, Words};

use crate::DEFAULT_GIT_LIMIT;
use crate::git::{Ran, Tool, ToolError, ran_with_limit};
use crate::github_repository::github_repositories;

pub const LIST_SETTING: &str = "wf.keptOutWords";
const TIME_TO_NAME_THE_LISTS: Duration = Duration::from_secs(3);
const HERE: &str = ".";
const LEFT_OUT: &str = "(left out: a list that wf.keptOutWords names was not read)";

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

#[derive(Clone)]
pub struct ToHide {
    listed: Option<Secrets>,
    words: usize,
}

impl ToHide {
    fn listed_in(folders: &BTreeSet<PathBuf>) -> ToHide {
        let here = Path::new(HERE);
        let named = folders.iter().map(PathBuf::as_path);
        let each = named.chain(folders.is_empty().then_some(here));
        let mut words = Words::default();
        for folder in each {
            let listed = listed_words_but_for_addresses(folder);
            if listed.lists_not_read > 0 {
                return ToHide {
                    listed: None,
                    words: 0,
                };
            }
            words = words.and(listed.words);
        }
        ToHide {
            words: words.len(),
            listed: Some(Secrets::of_words(words)),
        }
    }

    pub fn words_listed(&self) -> usize {
        self.words
    }

    pub fn hide(&self, text: &str) -> String {
        self.shown(|listed| listed.hide(text))
    }

    fn hide_listed(&self, text: &str) -> String {
        self.shown(|listed| listed.hide_listed(text))
    }

    fn shown(&self, hide: impl FnOnce(&Secrets) -> String) -> String {
        self.listed
            .as_ref()
            .map_or_else(|| LEFT_OUT.to_owned(), hide)
    }
}

type TellsFolders = Box<dyn FnOnce() -> BTreeSet<PathBuf> + Send>;

struct InTheLog {
    folders: Option<TellsFolders>,
    to_hide: Option<ToHide>,
}

static IN_THE_LOG: Mutex<InTheLog> = Mutex::new(InTheLog {
    folders: None,
    to_hide: None,
});

pub fn hides_in_the_log_what_is_listed_in(
    folders: impl FnOnce() -> BTreeSet<PathBuf> + Send + 'static,
) {
    *IN_THE_LOG.lock().unwrap_or_else(PoisonError::into_inner) = InTheLog {
        folders: Some(Box::new(folders)),
        to_hide: None,
    };
}

pub fn to_hide_in_the_log() -> ToHide {
    let mut in_the_log = IN_THE_LOG.lock().unwrap_or_else(PoisonError::into_inner);
    let InTheLog { folders, to_hide } = &mut *in_the_log;
    let read = || ToHide::listed_in(&folders.take().map(|tell| tell()).unwrap_or_default());
    to_hide.get_or_insert_with(read).clone()
}

pub fn without_listed_words(text: &str) -> String {
    to_hide_in_the_log().hide_listed(text)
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_left_out_where_a_list_was_not_read() {
        let folder = tempfile::tempdir().unwrap();
        let gone = BTreeSet::from([folder.path().join("gone")]);
        let to_hide = ToHide::listed_in(&gone);
        assert_eq!(to_hide.hide("reset --hard marzipan~1"), LEFT_OUT);
        assert_eq!(to_hide.hide_listed("reset --hard marzipan~1"), LEFT_OUT);
    }
}

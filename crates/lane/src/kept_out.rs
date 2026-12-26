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
    pub settings_not_read: Vec<String>,
}

impl ListedWords {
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
    settings_not_read: Vec<String>,
}

impl ToHide {
    fn listed_in(folders: &BTreeSet<PathBuf>) -> ToHide {
        let here = Path::new(HERE);
        let named = folders.iter().map(PathBuf::as_path);
        let each = named.chain(folders.is_empty().then_some(here));
        let mut words = Words::default();
        let mut lists_not_read = 0;
        let mut settings_not_read = Vec::new();
        for folder in each {
            let listed = listed_words_but_for_addresses(folder);
            lists_not_read += listed.lists_not_read;
            settings_not_read.extend(listed.settings_not_read);
            words = words.and(listed.words);
        }
        let are_read = lists_not_read == 0;
        ToHide {
            words: if are_read { words.len() } else { 0 },
            listed: are_read.then(|| Secrets::of_words(words)),
            settings_not_read,
        }
    }

    fn logs_the_settings_not_read(&self) {
        if self.settings_not_read.is_empty() {
            return;
        }
        let error = self.settings_not_read.join("; ");
        let log = || {
            tracing::warn!(
                name: "kept_out.setting_not_read",
                setting = LIST_SETTING,
                error,
                "kept_out.setting_not_read"
            );
        };
        std::thread::scope(|beside_the_event_being_logged| {
            let _ = std::thread::Builder::new().spawn_scoped(beside_the_event_being_logged, log);
        });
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
    if let Some(read_before) = &in_the_log.to_hide {
        return read_before.clone();
    }
    let folders = in_the_log.folders.take().map(|tell| tell());
    let to_hide = ToHide::listed_in(&folders.unwrap_or_default());
    in_the_log.to_hide = Some(to_hide.clone());
    drop(in_the_log);
    to_hide.logs_the_settings_not_read();
    to_hide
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
            Err(error) => listed.settings_not_read.push(error.to_string()),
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

    const CALL: &str = "reset --hard marzipan~1";

    fn checkout_with(config: &str) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        git_unlogged(folder.path(), &["init", "-q"]).unwrap();
        std::fs::write(folder.path().join(".git/config"), config).unwrap();
        folder
    }

    fn naming(list: &Path) -> tempfile::TempDir {
        checkout_with(&format!("[wf]\n\tkeptOutWords = {}\n", list.display()))
    }

    fn to_hide_in(checkouts: &[&tempfile::TempDir]) -> ToHide {
        let folders = checkouts.iter().map(|folder| folder.path().to_path_buf());
        ToHide::listed_in(&folders.collect())
    }

    #[test]
    fn a_text_is_left_out_where_a_named_list_was_not_read_also_beside_a_setting_git_cannot_tell() {
        let held = tempfile::tempdir().unwrap();
        let (gone, broken) = (naming(&held.path().join("gone")), checkout_with("["));
        for to_hide in [to_hide_in(&[&gone]), to_hide_in(&[&gone, &broken])] {
            assert_eq!(to_hide.hide(CALL), LEFT_OUT);
            assert_eq!(to_hide.hide_listed(CALL), LEFT_OUT);
        }
    }

    #[test]
    fn a_setting_git_cannot_tell_hides_nothing_itself_and_keeps_the_words_of_other_lists_hidden() {
        let held = tempfile::tempdir().unwrap();
        let list = held.path().join("list");
        std::fs::write(&list, "marzipan\n").unwrap();
        let (named, broken) = (naming(&list), checkout_with("["));
        for (to_hide, shown) in [
            (to_hide_in(&[&broken]), CALL),
            (to_hide_in(&[&named, &broken]), "reset --hard (hidden)~1"),
        ] {
            assert_eq!(to_hide.hide(CALL), shown);
            assert_eq!(to_hide.settings_not_read.len(), 1);
        }
        assert!(to_hide_in(&[&named]).settings_not_read.is_empty());
    }
}

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use secrets::{HIDDEN, ReadList, Secrets, Words};

use crate::DEFAULT_GIT_LIMIT;
use crate::git::{Ran, Tool, ToolError, ran_with_limit};
use crate::github_repository::github_repositories;

pub const LIST_SETTING: &str = "wf.keptOutWords";
const TIME_TO_NAME_THE_LISTS: Duration = Duration::from_secs(3);
const HERE: &str = ".";
const LEFT_OUT: &str = "(left out: the setting wf.keptOutWords, or a list it names, was not read)";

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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookedCall {
    pub folders: BTreeSet<PathBuf>,
    pub texts: Vec<String>,
}

impl HookedCall {
    fn runs(&self) -> BTreeSet<String> {
        let folders = self.folders.iter();
        let paths = folders.flat_map(|folder| [folder.display().to_string(), whole_path(folder)]);
        let texts = self.texts.iter().cloned().chain(paths);
        texts
            .flat_map(|text| {
                let runs = text.split(|letter: char| !letter.is_alphanumeric());
                runs.map(str::to_lowercase).collect::<Vec<_>>()
            })
            .filter(|run| !run.is_empty())
            .collect()
    }
}

#[derive(Clone)]
pub struct ToHide {
    listed: Secrets,
    words: usize,
    are_lists_read: bool,
    settings_not_read: Vec<String>,
    runs_of_the_call: BTreeSet<String>,
}

impl ToHide {
    fn listed_for(call: &HookedCall) -> ToHide {
        let here = Path::new(HERE);
        let named = call.folders.iter().map(PathBuf::as_path);
        let each = named.chain(call.folders.is_empty().then_some(here));
        let mut words = Words::default();
        let mut lists_not_read = 0;
        let mut settings_not_read = Vec::new();
        for folder in each {
            let listed = listed_words_but_for_addresses(folder);
            lists_not_read += listed.lists_not_read;
            settings_not_read.extend(listed.settings_not_read);
            words = words.and(listed.words);
        }
        let are_lists_read = lists_not_read == 0;
        let are_settings_read = settings_not_read.is_empty();
        ToHide {
            words: if are_lists_read && are_settings_read {
                words.len()
            } else {
                0
            },
            listed: Secrets::of_words(words),
            are_lists_read,
            runs_of_the_call: if are_settings_read {
                BTreeSet::new()
            } else {
                call.runs()
            },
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

    pub fn hide_in_a_call(&self, text: &str) -> String {
        self.in_a_call(|listed| listed.hide(text))
    }

    pub fn hide_in_a_reason(&self, text: &str) -> String {
        self.in_a_reason(|listed| listed.hide(text))
    }

    fn in_a_call(&self, hide: impl FnOnce(&Secrets) -> String) -> String {
        if self.are_lists_read && self.settings_not_read.is_empty() {
            hide(&self.listed)
        } else {
            LEFT_OUT.to_owned()
        }
    }

    fn in_a_reason(&self, hide: impl FnOnce(&Secrets) -> String) -> String {
        if self.are_lists_read {
            without_runs(&hide(&self.listed), &self.runs_of_the_call)
        } else {
            LEFT_OUT.to_owned()
        }
    }
}

fn without_runs(text: &str, runs: &BTreeSet<String>) -> String {
    if runs.is_empty() {
        return text.to_owned();
    }
    let ends_a_run = |letter: char| !letter.is_alphanumeric();
    text.split_inclusive(ends_a_run)
        .map(|run_and_end| {
            let run = run_and_end.trim_end_matches(ends_a_run);
            if runs.contains(&run.to_lowercase()) {
                format!("{HIDDEN}{}", &run_and_end[run.len()..])
            } else {
                run_and_end.to_owned()
            }
        })
        .collect()
}

type TellsTheCall = Box<dyn FnOnce() -> HookedCall + Send>;

struct InTheLog {
    call: Option<TellsTheCall>,
    to_hide: Option<ToHide>,
}

static IN_THE_LOG: Mutex<InTheLog> = Mutex::new(InTheLog {
    call: None,
    to_hide: None,
});

pub fn hides_in_the_log_what_is_listed_for(call: impl FnOnce() -> HookedCall + Send + 'static) {
    *IN_THE_LOG.lock().unwrap_or_else(PoisonError::into_inner) = InTheLog {
        call: Some(Box::new(call)),
        to_hide: None,
    };
}

pub fn to_hide_in_the_log() -> ToHide {
    let mut in_the_log = IN_THE_LOG.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(read_before) = &in_the_log.to_hide {
        return read_before.clone();
    }
    let call = in_the_log.call.take().map(|tell| tell());
    let to_hide = ToHide::listed_for(&call.unwrap_or_default());
    in_the_log.to_hide = Some(to_hide.clone());
    drop(in_the_log);
    to_hide.logs_the_settings_not_read();
    to_hide
}

pub fn a_call_without_listed_words(text: &str) -> String {
    to_hide_in_the_log().in_a_call(|listed| listed.hide_listed(text))
}

pub fn a_reason_without_listed_words(text: &str) -> String {
    to_hide_in_the_log().in_a_reason(|listed| listed.hide_listed(text))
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
            Err(why) => listed.settings_not_read.push(why),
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

fn lists_named(folder: &Path) -> Result<Vec<PathBuf>, String> {
    let expanded = ["config", "--type=path", "--get-all", LIST_SETTING];
    let as_written = ["config", "--get-all", LIST_SETTING];
    if let Ok(named) = values_told(folder, &expanded)? {
        return Ok(named.iter().map(PathBuf::from).collect());
    }
    let named = values_told(folder, &as_written)??;
    let home = std::env::home_dir();
    let in_the_home_folder = |value: &str| Some(home.as_ref()?.join(value.strip_prefix("~/")?));
    Ok(named
        .iter()
        .map(|value| in_the_home_folder(value).unwrap_or_else(|| PathBuf::from(value)))
        .collect())
}

fn values_told(folder: &Path, args: &[&str]) -> Result<Result<Vec<String>, String>, String> {
    let ran = ran_with_limit(Tool::git(), folder, args, TIME_TO_NAME_THE_LISTS, &[])
        .map_err(|error| why_git_did_not_run(&error))?;
    Ok(match ran.code {
        Some(0) => Ok(ran.stdout.lines().map(str::to_owned).collect()),
        Some(1) => Ok(Vec::new()),
        code => Err(why_git_failed(code, &ran.stderr)),
    })
}

fn why_git_did_not_run(error: &ToolError) -> String {
    match error {
        ToolError::TimedOut { limit, .. } => format!("git gave no answer within {limit:?}"),
        ToolError::Spawn { source, .. } => format!("git cannot be run: {}", source.kind()),
        ToolError::SignIn { .. }
        | ToolError::Failed { .. }
        | ToolError::RateLimited { .. }
        | ToolError::UnclearTrees(_) => String::from("git failed"),
    }
}

fn why_git_failed(code: Option<i32>, stderr: &str) -> String {
    let code = code.map_or_else(
        || String::from("a signal"),
        |code| format!("exit code {code}"),
    );
    let said: Vec<&str> = stderr.lines().map(up_to_a_name).collect();
    format!("git failed with {code}: {}", said.join("; "))
}

fn up_to_a_name(line: &str) -> &str {
    let may_be_in_a_name =
        |letter: char| !letter.is_ascii_alphanumeric() && !" :,;-".contains(letter);
    let Some(at) = line.find(may_be_in_a_name) else {
        return line.trim_end();
    };
    let before = &line[..at];
    before.rfind(' ').map_or("", |end| before[..end].trim_end())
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
        ToHide::listed_for(&HookedCall {
            folders: folders.collect(),
            texts: vec![format!("git {CALL}")],
        })
    }

    #[test]
    fn a_text_is_left_out_where_a_named_list_was_not_read_also_beside_a_setting_git_cannot_tell() {
        let held = tempfile::tempdir().unwrap();
        let (gone, broken) = (naming(&held.path().join("gone")), checkout_with("["));
        for to_hide in [to_hide_in(&[&gone]), to_hide_in(&[&gone, &broken])] {
            assert_eq!(to_hide.hide_in_a_call(CALL), LEFT_OUT);
            assert_eq!(to_hide.hide_in_a_reason(CALL), LEFT_OUT);
        }
    }

    #[test]
    fn where_git_cannot_tell_the_setting_a_call_is_left_out_and_a_reason_loses_the_calls_words() {
        let held = tempfile::tempdir().unwrap();
        let list = held.path().join("list");
        std::fs::write(&list, "praline\n").unwrap();
        let (named, broken) = (naming(&list), checkout_with("["));
        let reason = "git log refs/heads/Marzipan~1 failed on praline: out of memory";
        for (to_hide, shown) in [
            (
                to_hide_in(&[&broken]),
                "(hidden) log refs/heads/(hidden)~(hidden) failed on praline: out of memory",
            ),
            (
                to_hide_in(&[&named, &broken]),
                "(hidden) log refs/heads/(hidden)~(hidden) failed on (hidden): out of memory",
            ),
        ] {
            assert_eq!(to_hide.hide_in_a_call(CALL), LEFT_OUT);
            assert_eq!(to_hide.hide_in_a_reason(reason), shown);
            assert_eq!(to_hide.settings_not_read.len(), 1);
            assert_eq!(to_hide.words_listed(), 0);
        }
        let read = to_hide_in(&[&named]);
        assert!(read.settings_not_read.is_empty());
        assert_eq!(read.hide_in_a_call(CALL), CALL);
    }

    #[test]
    fn a_list_whose_path_git_cannot_expand_is_counted_as_not_read_beside_one_that_is_read() {
        let held = tempfile::tempdir().unwrap();
        let list = held.path().join("list");
        std::fs::write(&list, "marzipan\n").unwrap();
        let config = format!(
            "[wf]\n\tkeptOutWords = ~nosuchuser/names-of-clients\n\tkeptOutWords = {}\n",
            list.display()
        );
        let listed = listed_words(checkout_with(&config).path());
        assert_eq!((listed.lists, listed.lists_not_read), (2, 1));
        assert_eq!(listed.words.len(), 1);
        assert_eq!(listed.settings_not_read, [""; 0]);
    }

    #[test]
    fn why_git_failed_is_told_up_to_the_first_name_it_may_quote() {
        for (stderr, told) in [
            ("fatal: out of memory\n", "fatal: out of memory"),
            (
                "fatal: failed to expand user dir in: '~nosuchuser/names of clients'",
                "fatal: failed to expand user dir in:",
            ),
            (
                "error: no\nfatal: bad config line 8 in file /home/ann/my marzipan/config",
                "error: no; fatal: bad config line 8 in file",
            ),
            ("fatal: cannot read names.txt", "fatal: cannot read"),
        ] {
            let why = why_git_failed(Some(128), stderr);
            assert_eq!(why, format!("git failed with exit code 128: {told}"));
        }
    }
}

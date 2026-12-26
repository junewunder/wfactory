use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;
use std::path::{Path, PathBuf};

use lane::ListedWords;
use secrets::Words;
use wf::report::shell::RanIn;
use wf::report::shell::git::{GitWords, with_home};

use crate::git::Git;
use crate::sent_out::Call;

pub const HOLDS_IN_PRIVATE_TOO_SETTING: &str = "wf.keptOutOfPrivateToo";
const NAMES_NO_MACHINE: &str = "localhost";
const LONGEST_ACCOUNT_LEFT_OUT: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    HomeFolder,
    HostName,
    Account,
    Listed,
}

impl fmt::Display for What {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            What::HomeFolder => "the home folder's path",
            What::HostName => "this machine's host name",
            What::Account => "the account's name",
            What::Listed => "the person's listed word",
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct Machine {
    pub host: String,
    pub home: Option<PathBuf>,
    pub account: Option<String>,
}

impl Machine {
    pub fn this_one() -> Machine {
        let named = |variable: &str| std::env::var(variable).ok().filter(|name| !name.is_empty());
        Machine {
            host: os::machine_name(),
            home: std::env::home_dir(),
            account: named("USER").or_else(|| named("LOGNAME")),
        }
    }

    fn words(&self) -> Vec<(What, Words)> {
        let mut words = Vec::new();
        if let Some(home) = self.home.as_deref().filter(|home| is_of_one_person(home)) {
            let home = home.to_string_lossy();
            let home = home.trim_end_matches('/');
            words.push((What::HomeFolder, Words::as_written(home)));
        }
        let first = self.host.split('.').next().unwrap_or_default();
        if !first.is_empty() && !first.eq_ignore_ascii_case(NAMES_NO_MACHINE) {
            let both = Words::as_written(&self.host).and(Words::as_written(first));
            words.push((What::HostName, both));
        }
        if let Some(account) = &self.account
            && account.chars().count() > LONGEST_ACCOUNT_LEFT_OUT
        {
            words.push((What::Account, Words::as_written(account)));
        }
        words
    }
}

fn is_of_one_person(home: &Path) -> bool {
    home.is_absolute() && home.components().count() > 2
}

#[derive(Debug, Clone)]
pub struct Known {
    words: Vec<(What, Words)>,
    lists_not_read: usize,
    lines_not_read: usize,
    settings_not_read: usize,
    pub holds_in_private_too: bool,
}

#[derive(Debug)]
pub struct Lists {
    machine: Machine,
    began_in: PathBuf,
    known: RefCell<BTreeMap<PathBuf, Known>>,
}

impl Lists {
    pub fn from(began_in: PathBuf, machine: Machine) -> Lists {
        Lists {
            machine,
            began_in,
            known: RefCell::default(),
        }
    }

    pub fn of_a_call(&self, found: &RanIn) -> Known {
        let there = folder_it_acts_in(found).filter(|folder| folder.is_dir());
        let folder = there.unwrap_or_else(|| self.began_in.clone());
        let mut known = self.known.borrow_mut();
        known
            .entry(folder)
            .or_insert_with_key(|folder| Known::of(&self.began_in, folder, &self.machine))
            .clone()
    }

    pub fn not_read(&self, call: &Call) -> Vec<String> {
        call.sends()
            .flat_map(|found| self.of_a_call(found).not_read())
            .collect()
    }
}

fn folder_it_acts_in(found: &RanIn) -> Option<PathBuf> {
    let folder = found.folder.as_ref()?;
    if found.ran.program != "git" {
        return Some(folder.clone());
    }
    let words = with_home(&found.ran.args, std::env::home_dir().as_deref());
    Some(GitWords::of(&words).folder_acted_in(folder))
}

impl Known {
    fn of(began_in: &Path, folder: &Path, machine: &Machine) -> Known {
        let folders = std::iter::once(folder).chain((began_in != folder).then_some(began_in));
        let ListedWords {
            words: listed,
            lists_not_read,
            lines_not_read,
            settings_not_read,
            ..
        } = lane::listed_words_of_each(folders);
        let mut words = machine.words();
        words.push((What::Listed, listed));
        let args = [
            "config",
            "--type=bool",
            "--get",
            HOLDS_IN_PRIVATE_TOO_SETTING,
        ];
        let holds_in_private_too = Git::new(folder, &args)
            .text()
            .is_ok_and(|answer| answer == "true");
        Known {
            words,
            lists_not_read,
            lines_not_read,
            settings_not_read: settings_not_read.len(),
            holds_in_private_too,
        }
    }

    pub fn sparing(&self, repositories: &[Option<String>]) -> Known {
        let mut known = self.clone();
        for repository in repositories.iter().flatten() {
            let Some((owner, name)) = repository.split_once('/') else {
                continue;
            };
            let its_address = Words::default().sparing_the_repository(owner, name);
            for (_, words) in &mut known.words {
                *words = std::mem::take(words).and(its_address.clone());
            }
        }
        known
    }

    pub fn found_in(&self, text: &str) -> Vec<(What, Range<usize>)> {
        let mut found: Vec<(What, Range<usize>)> = Vec::new();
        for (what, words) in &self.words {
            for at in words.found_in(text) {
                let is_held = |(_, other): &(What, Range<usize>)| {
                    other.start <= at.start && at.end <= other.end
                };
                if !found.iter().any(is_held) {
                    found.push((*what, at));
                }
            }
        }
        found.sort_by_key(|(_, at)| at.start);
        found
    }

    pub fn not_read(&self) -> Vec<String> {
        let mut why = Vec::new();
        if self.settings_not_read > 0 {
            why.push(format!(
                "git could not say whether git config {} names a list of the person's words",
                lane::LIST_SETTING
            ));
        }
        if self.lists_not_read > 0 {
            why.push(format!(
                "{} of the lists named by git config {} cannot be read, and the person can correct it",
                self.lists_not_read,
                lane::LIST_SETTING
            ));
        }
        if self.lines_not_read > 0 {
            why.push(format!(
                "{} of the patterns on the person's list cannot be read, and they can correct them",
                self.lines_not_read
            ));
        }
        why
    }
}

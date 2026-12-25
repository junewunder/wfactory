use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;

use super::PACKAGE;
use super::build::{Executable, Workspace};
use super::pool::Shape;

#[derive(Debug, PartialEq, Eq)]
pub struct Asked {
    package: String,
    flags: Vec<String>,
    word: Option<String>,
}

impl fmt::Display for Asked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{PACKAGE} {} {}", self.package, self.flags.join(" "))
    }
}

impl Asked {
    fn read(words: &[String]) -> Option<Asked> {
        let spelled: Vec<&str> = words.iter().map(String::as_str).collect();
        let named = match spelled.as_slice() {
            [PACKAGE, _, "--lib", ..] => 3,
            [PACKAGE, _, "--test" | "--bin", _, ..] => 4,
            _ => return None,
        };
        let (target, rest) = words.split_at(named);
        let word = match rest {
            [] => None,
            [word] if !word.starts_with('-') => Some(word.clone()),
            _ => return None,
        };
        Some(Asked {
            package: target[1].clone(),
            flags: target[2..].to_vec(),
            word,
        })
    }
}

pub fn asked_for(words: &[String]) -> Option<Vec<Asked>> {
    words
        .chunk_by(|_, next| next != PACKAGE)
        .map(Asked::read)
        .collect::<Option<Vec<_>>>()
        .filter(|asked| !asked.is_empty())
}

#[derive(Debug)]
pub struct Targets {
    only: BTreeMap<PathBuf, Option<BTreeSet<String>>>,
    pub lacking: Vec<String>,
    pub shape_of_the_check: Shape,
}

impl Targets {
    pub fn of(
        workspace: &Workspace,
        asked: &[Asked],
        shape_of_the_check: Shape,
    ) -> (Targets, Vec<String>) {
        let mut targets = Targets {
            only: BTreeMap::new(),
            lacking: Vec::new(),
            shape_of_the_check,
        };
        let mut packages = BTreeSet::new();
        let mut flags = BTreeSet::new();
        for one in asked {
            let source = workspace
                .targets
                .get(&(one.package.clone(), one.flags.clone()));
            let Some(source) = source else {
                targets.lacking.push(one.to_string());
                continue;
            };
            packages.insert(&one.package);
            flags.insert(&one.flags);
            let only = targets.only.entry(source.clone());
            let only = only.or_insert_with(|| Some(BTreeSet::new()));
            match (&one.word, only) {
                (None, only) => *only = None,
                (Some(word), Some(words)) => {
                    words.insert(word.clone());
                }
                (Some(_), None) => {}
            }
        }
        let which = packages
            .into_iter()
            .flat_map(|package| [String::from(PACKAGE), package.clone()])
            .chain(flags.into_iter().flatten().cloned())
            .collect();
        (targets, which)
    }

    pub fn have(&self, executable: &Executable) -> bool {
        self.only.contains_key(&executable.source)
    }

    pub fn words_for(&self, executable: &Executable) -> Vec<&str> {
        let words = self.only.get(&executable.source).and_then(Option::as_ref);
        words.into_iter().flatten().map(String::as_str).collect()
    }
}

#[cfg(test)]
impl Targets {
    pub fn whole(executables: &[Executable], shape_of_the_check: Shape) -> Targets {
        let sources = executables.iter().map(|one| (one.source.clone(), None));
        Targets {
            only: sources.collect(),
            lacking: Vec::new(),
            shape_of_the_check,
        }
    }

    pub fn only_with(mut self, word: &str) -> Targets {
        for words in self.only.values_mut() {
            *words = Some([String::from(word)].into());
        }
        self
    }
}

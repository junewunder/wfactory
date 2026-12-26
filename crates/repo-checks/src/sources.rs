mod cargo_config;
mod justfile;
mod makefile;
mod package_json;
pub mod pyproject;

use std::collections::{BTreeMap, BTreeSet};

use crate::files::Files;
use crate::{NoCommand, NotRead, paths};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Runner {
    Package,
    Make,
    Just,
    Cargo,
    Python,
    Convention,
    Guide,
}

impl Runner {
    pub fn file_names(self) -> &'static [&'static str] {
        SOURCES
            .iter()
            .find(|source| source.runner == self)
            .map_or(&[], |source| source.names_the_first_wins)
    }

    pub fn call_of(self, name: &str) -> Vec<String> {
        let words: &[&str] = match self {
            Runner::Package => &["npm", "run"],
            Runner::Make => &["make"],
            Runner::Just => &["just"],
            Runner::Cargo => &["cargo"],
            Runner::Python | Runner::Convention | Runner::Guide => &[],
        };
        words
            .iter()
            .copied()
            .chain([name])
            .map(str::to_owned)
            .collect()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Declared {
    pub name: String,
    pub aliases: Vec<String>,
    pub command: String,
    pub runs: Vec<String>,
    pub needs: Vec<String>,
    pub takes_arguments: bool,
    pub calls: Vec<String>,
    pub may_skip_runs: BTreeSet<usize>,
    pub may_skip_calls: BTreeSet<String>,
    pub is_made_by_a_pattern: bool,
    pub only_called: bool,
    pub is_the_default: bool,
}

impl Declared {
    pub fn usual(command: String, run_by: &str) -> Declared {
        Declared {
            command: format!("{run_by}{command}"),
            runs: vec![command],
            ..Declared::default()
        }
    }

    fn adds(&mut self, runs: Vec<String>, calls: Vec<String>, may_skip: bool) {
        if may_skip {
            let from = self.runs.len();
            self.may_skip_runs.extend(from..from + runs.len());
            self.may_skip_calls.extend(calls.iter().cloned());
        }
        self.runs.extend(runs);
        self.calls.extend(calls);
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Contents {
    pub declared: Vec<Declared>,
    pub package: Option<String>,
    pub left_out: Vec<String>,
    pub missing: Option<String>,
    pub other_targets: makefile::OtherTargets,
    pub other_recipes: justfile::OtherRecipes,
}

#[derive(Debug)]
pub struct Entry {
    pub runner: Runner,
    pub file: String,
    pub directory: String,
    pub package: Option<String>,
    pub declared: Declared,
}

pub struct Found {
    pub entries: Vec<Entry>,
    pub packages: BTreeMap<String, Option<String>>,
    other_targets: BTreeMap<String, makefile::OtherTargets>,
    other_recipes: BTreeMap<String, justfile::OtherRecipes>,
    pub not_read: Vec<NotRead>,
    pub no_command: Vec<NoCommand>,
}

impl Found {
    pub fn might_supply(&self, file: &str, name: &str) -> bool {
        if let Some(recipes) = self.other_recipes.get(file) {
            return recipes.might_supply(name);
        }
        self.not_read.iter().any(|item| item.file == file)
            || self
                .other_targets
                .get(file)
                .is_some_and(|rules| rules.might_supply(name))
    }
}

type Reads = fn(&Place<'_>, &str) -> Result<Contents, String>;

pub struct Source<R> {
    pub runner: Runner,
    pub names_the_first_wins: &'static [&'static str],
    pub read: R,
}

pub struct Place<'a> {
    pub files: &'a Files,
    pub directory: &'a str,
}

impl Place<'_> {
    pub fn has_upward(&self, name: &str) -> bool {
        paths::upward(self.directory).any(|at| self.files.has(&paths::inside(at, name)))
    }

    pub fn has(&self, path: &str) -> bool {
        paths::joined(self.directory, path).is_some_and(|path| self.files.has(&path))
    }
}

pub const MAKEFILES: &[&str] = &["GNUmakefile", "makefile", "Makefile"];
const SOURCES: &[Source<Reads>] = &[
    Source {
        runner: Runner::Package,
        names_the_first_wins: &["package.json"],
        read: package_json::read,
    },
    Source {
        runner: Runner::Make,
        names_the_first_wins: MAKEFILES,
        read: makefile::read,
    },
    Source {
        runner: Runner::Just,
        names_the_first_wins: &["justfile", "Justfile", "JUSTFILE", ".justfile"],
        read: justfile::read,
    },
    Source {
        runner: Runner::Cargo,
        names_the_first_wins: &[".cargo/config", ".cargo/config.toml"],
        read: cargo_config::read,
    },
    Source {
        runner: Runner::Python,
        names_the_first_wins: &["pyproject.toml"],
        read: pyproject::read,
    },
];

pub fn file_names() -> impl Iterator<Item = &'static str> {
    names_of(SOURCES)
}

pub fn names_of<R>(sources: &'static [Source<R>]) -> impl Iterator<Item = &'static str> {
    sources
        .iter()
        .flat_map(|source| source.names_the_first_wins.iter().copied())
}

impl<R> Source<R> {
    fn directory_and_rank<'a>(&self, file: &'a str) -> Option<(&'a str, usize)> {
        self.names_the_first_wins
            .iter()
            .enumerate()
            .find_map(|(rank, name)| {
                let before = file.strip_suffix(name)?;
                let directory = match before {
                    paths::TOP => paths::TOP,
                    _ => before.strip_suffix('/')?,
                };
                Some((directory, rank))
            })
    }
}

pub fn read(files: &Files) -> Found {
    read_each(files, SOURCES, |read, place, text| read(place, text))
}

pub fn read_each<R>(
    files: &Files,
    sources: &[Source<R>],
    read: impl Fn(&R, &Place<'_>, &str) -> Result<Contents, String>,
) -> Found {
    let mut found = Found {
        entries: Vec::new(),
        packages: BTreeMap::new(),
        other_targets: BTreeMap::new(),
        other_recipes: BTreeMap::new(),
        not_read: Vec::new(),
        no_command: Vec::new(),
    };
    for source in sources {
        for name in files.unreadable_names() {
            if source.directory_and_rank(name).is_some() {
                found.not_read.push(NotRead {
                    file: name.clone(),
                    error: String::from("its path is not UTF-8"),
                });
            }
        }
        let mut used: BTreeMap<&str, (usize, &str)> = BTreeMap::new();
        for file in files.names() {
            if let Some((directory, rank)) = source.directory_and_rank(file) {
                let first = used.entry(directory).or_insert((rank, file));
                *first = (*first).min((rank, file));
            }
        }
        for (directory, (_, file)) in used {
            let place = Place { files, directory };
            let contents = files.text(file).and_then(|text| {
                text.map(|text| read(&source.read, &place, &text))
                    .transpose()
            });
            match contents {
                Ok(None) => {}
                Ok(Some(contents)) => {
                    if source.runner == Runner::Package {
                        found
                            .packages
                            .insert(directory.to_owned(), contents.package.clone());
                    }
                    if source.runner == Runner::Make {
                        found
                            .other_targets
                            .insert(file.to_owned(), contents.other_targets);
                    }
                    if source.runner == Runner::Just {
                        found
                            .other_recipes
                            .insert(file.to_owned(), contents.other_recipes);
                    }
                    let named = |error| NotRead {
                        file: file.to_owned(),
                        error,
                    };
                    found
                        .not_read
                        .extend(contents.left_out.into_iter().map(named));
                    found
                        .no_command
                        .extend(contents.missing.map(|missing| NoCommand {
                            file: file.to_owned(),
                            missing,
                        }));
                    found
                        .entries
                        .extend(contents.declared.into_iter().map(|declared| Entry {
                            runner: source.runner,
                            file: file.to_owned(),
                            directory: directory.to_owned(),
                            package: contents.package.clone(),
                            declared,
                        }));
                }
                Err(error) => found.not_read.push(NotRead {
                    file: file.to_owned(),
                    error,
                }),
            }
        }
    }
    found.not_read.sort();
    found
}

pub fn toml_table(text: &str) -> Result<toml::Table, String> {
    text.parse().map_err(|error: toml::de::Error| {
        let line = error
            .span()
            .and_then(|at| text.get(..at.start))
            .map_or(1, |before| before.matches('\n').count() + 1);
        format!("line {line}: {}", error.message())
    })
}

fn without_its_marks(line: &str, marks: &[char]) -> String {
    let command = line.trim_start_matches(marks);
    let given = &line[..line.len() - command.len()];
    let may_fail = given.contains('-') && !command.is_empty();
    let or_not = if may_fail { " || true" } else { "" };
    format!("{command}{or_not}")
}

const LONGEST_EXPANDED: usize = 1 << 16;
const DEEPEST_EXPANDED: usize = 8;

type NextVariable = fn(&str) -> Option<(std::ops::Range<usize>, &str)>;

fn expanded<'a>(
    text: &str,
    value_of: impl Fn(&str) -> Option<&'a str>,
    next: NextVariable,
) -> String {
    let mut text = text.to_owned();
    for _ in 0..DEEPEST_EXPANDED {
        let mut out = String::new();
        let mut rest = text.as_str();
        let mut changed = false;
        while let Some((at, name)) = next(rest) {
            out.push_str(&rest[..at.start]);
            match value_of(name) {
                Some(value) => {
                    out.push_str(value);
                    changed = true;
                }
                None => out.push_str(&rest[at.clone()]),
            }
            rest = &rest[at.end..];
            if out.len() > LONGEST_EXPANDED {
                return text;
            }
        }
        out.push_str(rest);
        text = out;
        if !changed {
            break;
        }
    }
    text
}

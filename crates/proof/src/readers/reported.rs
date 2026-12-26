use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::{ReadsTests, Runs, reading_of};
use crate::new_tests::{Added, EVERY_TEST, Reading, Why};
use crate::result_lines::Result as Line;
use crate::test_files::ChangedTests;
use crate::tests_seen::ReadTest;

pub const TOOLS: &[&dyn Tool] = &[&super::script::VitestOrJest, &super::pytest::Pytest];

pub trait Tool: Sync {
    fn reads(&self, path: &Path) -> bool;

    fn finds_by_default(&self, path: &Path) -> bool;

    fn keeps_beside_tests(&self, path: &Path) -> bool;

    fn tests_in(&self, source: &str) -> Vec<ReadTest>;

    fn name_in_the_source<'n>(&self, reported: &'n str) -> &'n str;

    fn report(&self, output: &str, checkout: &Checkout) -> Report;
}

pub struct Checkout {
    pub top: PathBuf,
    pub dir: PathBuf,
    pub files: BTreeSet<PathBuf>,
}

#[derive(Debug, Default)]
pub struct Report {
    pub is_there: bool,
    pub not_loaded: BTreeSet<PathBuf>,
    pub not_told_apart: BTreeSet<PathBuf>,
    tests: BTreeMap<PathBuf, BTreeMap<String, Vec<Line>>>,
}

impl Report {
    pub fn saw(&mut self, file: PathBuf, name: String, result: Line) {
        let of_the_file = self.tests.entry(file).or_default();
        of_the_file.entry(name).or_default().push(result);
    }

    #[cfg(test)]
    pub fn holds_test(&self, file: &str, name: &str) -> bool {
        !self.of(Path::new(file), name).is_empty()
    }

    fn holds(&self, file: &Path) -> bool {
        self.tests.contains_key(file)
    }

    fn of(&self, file: &Path, name: &str) -> &[Line] {
        self.tests
            .get(file)
            .and_then(|tests| tests.get(name))
            .map_or(&[], Vec::as_slice)
    }
}

pub struct ReportedTests<'c> {
    pub tool: &'static dyn Tool,
    pub changed: Vec<&'c ChangedTests>,
    pub checkout: &'c Checkout,
}

enum IsNew {
    Yes,
    No,
    CouldNotTell(Why),
}

impl ReadsTests for ReportedTests<'_> {
    fn asks_for_the_base(&self, with: &str) -> bool {
        let with = self.tool.report(with, self.checkout);
        self.changed
            .iter()
            .any(|file| file.is_edited() && with.holds(&file.path))
    }

    fn added(&self, runs: &Runs<'_>) -> Vec<Added> {
        let report = |output| self.tool.report(output, self.checkout);
        let with = report(runs.with);
        let base = runs.base.map(report);
        let without = runs.without.map(report);
        let mut added = Vec::new();
        for file in &self.changed {
            let Some(after) = &file.after else {
                continue;
            };
            let mut push = |name: &str, reading| {
                added.push(Added {
                    file: file.path.clone(),
                    name: name.to_owned(),
                    reading,
                });
            };
            let Some(tests) = with.tests.get(&file.path) else {
                if file.may_add_tests() {
                    push(EVERY_TEST, Reading::CouldNotTell(with.why_none_of(file)));
                }
                continue;
            };
            for (name, results) in tests {
                let is_new = match self.is_new(file, name, results.len(), base.as_ref()) {
                    IsNew::Yes if self.only_moved(file, after, name) => IsNew::No,
                    is_new => is_new,
                };
                match is_new {
                    IsNew::No => {}
                    IsNew::CouldNotTell(why) => push(name, Reading::CouldNotTell(why)),
                    IsNew::Yes if results.iter().any(|result| *result != Line::Ok) => {
                        push(name, Reading::CouldNotTell(Why::DoesNotPassWithTheChange));
                    }
                    IsNew::Yes => push(
                        name,
                        without
                            .as_ref()
                            .map_or(Reading::PassesEitherWay, |without| {
                                without.reading(&file.path, name, results.len())
                            }),
                    ),
                }
            }
        }
        added
    }
}

impl Report {
    fn why_none_of(&self, file: &ChangedTests) -> Why {
        if self.not_loaded.contains(&file.path) {
            Why::DoesNotPassWithTheChange
        } else if self.not_told_apart.contains(&file.path) {
            Why::SeveralFilesOfThatName
        } else {
            Why::NoResultWithTheChange
        }
    }

    fn reading(&self, file: &Path, name: &str, times: usize) -> Reading {
        reading_of(times, self.of(file, name)).unwrap_or_else(|| {
            match self.not_loaded.contains(file) {
                true => Reading::DoesNotBuildWithout,
                false => Reading::CouldNotTell(Why::UnclearWithoutTheChange),
            }
        })
    }
}

impl ReportedTests<'_> {
    fn is_new(
        &self,
        file: &ChangedTests,
        name: &str,
        times: usize,
        base: Option<&Report>,
    ) -> IsNew {
        let Some(before) = &file.before else {
            return IsNew::Yes;
        };
        if file.before == file.after {
            return IsNew::No;
        }
        let Some(base) = base else {
            return IsNew::CouldNotTell(Why::NamesAtTheBaseUnknown);
        };
        let names_are_known = base.holds(&file.path)
            || base.is_there
                && !base.not_loaded.contains(&file.path)
                && !base.not_told_apart.contains(&file.path)
                && self.tool.tests_in(before).is_empty();
        if !names_are_known {
            return IsNew::CouldNotTell(Why::NamesAtTheBaseUnknown);
        }
        match base.of(&file.path, name).len() {
            0 => IsNew::Yes,
            before if before < times => IsNew::CouldNotTell(Why::SeveralOfThatName),
            _ => IsNew::No,
        }
    }

    fn only_moved(&self, file: &ChangedTests, after: &str, name: &str) -> bool {
        let name = self.tool.name_in_the_source(name);
        let code_in = |source: &str| {
            let tests = self.tool.tests_in(source);
            let found = tests.into_iter().find(|test| test.name == name);
            found.map(|test| test.code)
        };
        self.changed
            .iter()
            .filter(|other| other.path != file.path)
            .any(|other| {
                let Some(before) = &other.before else {
                    return false;
                };
                if other.after.is_none() && before == after {
                    return true;
                }
                let was = code_in(before);
                was.is_some()
                    && was == code_in(after)
                    && other.after.as_deref().and_then(code_in).is_none()
            })
    }
}

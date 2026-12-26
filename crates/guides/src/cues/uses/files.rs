use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use wf::first_look::WorkTree;

use super::imports::Language;
use super::locks::{self, Importer, Lock};
use super::manifests;
use super::versions::Package;

#[derive(Clone)]
pub struct Files {
    top: PathBuf,
    were_edited_since_head: bool,
    read: Rc<RefCell<AlreadyRead>>,
}

#[derive(Default)]
struct AlreadyRead {
    names: BTreeMap<(PathBuf, When), Rc<BTreeSet<String>>>,
    locks: BTreeMap<PathBuf, Option<Rc<Lock>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum When {
    Now,
    AtHead,
}

impl Files {
    pub fn just_edited(top: &Path) -> Files {
        Files {
            were_edited_since_head: true,
            ..Files::as_they_stand(top)
        }
    }

    pub fn as_they_stand(top: &Path) -> Files {
        Files {
            top: top.to_path_buf(),
            were_edited_since_head: false,
            read: Rc::default(),
        }
    }

    pub fn use_there(&self, file: &Path, package: &Package<'_>) -> bool {
        let had = |name: &str| {
            self.were_edited_since_head && self.names_in(file, When::AtHead).contains(name)
        };
        if let Some(language) = manifests::language_of(file) {
            let name = language.same_name(package.name);
            return self.were_edited_since_head
                && self.names_in(file, When::Now).contains(&name)
                && !had(&name);
        }
        let Some(language) = Language::of(file) else {
            return false;
        };
        let name = language.same_name(package.imported_as);
        self.names_in(file, When::Now).contains(&name)
            || (self.top.join(file).is_file() && had(&name))
    }

    pub fn versions_there(&self, file: &Path, name: &str) -> Vec<String> {
        let Some(language) = Language::of(file).or_else(|| manifests::language_of(file)) else {
            return Vec::new();
        };
        let folders = || file.ancestors().skip(1);
        for folder in folders() {
            let locks: Vec<Rc<Lock>> = locks::files_of(language)
                .iter()
                .filter_map(|lock| self.lock(&folder.join(lock)))
                .collect();
            if locks.is_empty() {
                continue;
            }
            let importers: Vec<Importer<'_>> = folders()
                .filter_map(|its| Some((its, its.strip_prefix(folder).ok()?)))
                .map(|(its, within)| {
                    let manifest = its.join(manifests::file_of(language));
                    let text = std::fs::read_to_string(self.top.join(&manifest)).ok();
                    Importer {
                        folder: within,
                        package: text.and_then(|text| manifests::name_in(language, &text)),
                        asks_for_it: self
                            .names_in(&manifest, When::Now)
                            .contains(&language.same_name(name)),
                    }
                })
                .collect();
            return locks
                .iter()
                .map(|lock| lock.versions_for(&importers, name))
                .find(|versions| !versions.is_empty())
                .unwrap_or_default();
        }
        Vec::new()
    }

    pub fn versions_in(&self, file: &Path, for_folder: &Path, name: &str) -> Vec<String> {
        let folder = file.parent().unwrap_or(Path::new(""));
        let concerns_it = folder.starts_with(for_folder) || for_folder.starts_with(folder);
        if !Lock::is_one(file) || !concerns_it {
            return Vec::new();
        }
        self.lock(file)
            .map(|lock| lock.every_version_of(name))
            .unwrap_or_default()
    }

    fn lock(&self, file: &Path) -> Option<Rc<Lock>> {
        if let Some(read) = self.read.borrow().locks.get(file) {
            return read.clone();
        }
        let text = std::fs::read_to_string(self.top.join(file)).ok();
        let lock = text.and_then(|text| Lock::read(file, &text)).map(Rc::new);
        let mut read = self.read.borrow_mut();
        read.locks.insert(file.to_path_buf(), lock.clone());
        lock
    }

    fn names_in(&self, file: &Path, when: When) -> Rc<BTreeSet<String>> {
        let key = (file.to_path_buf(), when);
        if let Some(names) = self.read.borrow().names.get(&key) {
            return Rc::clone(names);
        }
        let text = match when {
            When::Now => std::fs::read_to_string(self.top.join(file)).ok(),
            When::AtHead => self.at_head(file),
        }
        .unwrap_or_default();
        let names = Rc::new(match manifests::language_of(file) {
            Some(language) => manifests::asked_for_in(language, &text)
                .into_iter()
                .collect(),
            None => Language::of(file)
                .map(|language| language.imported_in(&text))
                .unwrap_or_default(),
        });
        let mut read = self.read.borrow_mut();
        read.names.insert(key, Rc::clone(&names));
        names
    }

    fn at_head(&self, file: &Path) -> Option<String> {
        let tree = WorkTree::around(&self.top)?;
        let object = format!("HEAD:{}", file.to_str()?);
        let text = tree.git(&["cat-file", "blob", &object], None, None).ok()?;
        String::from_utf8(text).ok()
    }
}

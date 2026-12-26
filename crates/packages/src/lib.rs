mod cargo;
mod javascript;
mod reach;

use std::collections::BTreeSet;
use std::path::Path;

pub use reach::{BothEnds, BuiltFrom, Reached};

const ROOT: &str = "";
const ROOT_SHOWN: &str = ".";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Workspace {
    Cargo,
    JavaScript,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reads {
    ItsText,
    ThatItIsThere,
    Nothing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    pub(crate) directory: String,
    pub(crate) holds: BTreeSet<String>,
    pub(crate) depends_on: BTreeSet<String>,
}

impl Package {
    pub(crate) fn in_directory(name: String, directory: &str) -> Package {
        Package {
            name,
            directory: directory.to_owned(),
            holds: BTreeSet::from([directory.to_owned()]),
            depends_on: BTreeSet::new(),
        }
    }

    pub fn directory(&self) -> &str {
        match self.directory.as_str() {
            ROOT => ROOT_SHOWN,
            directory => directory,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Files<'a> {
    pub root: &'a Path,
    pub paths: &'a [String],
}

impl<'a> Files<'a> {
    pub(crate) fn text(&self, path: &str) -> Result<String, String> {
        std::fs::read_to_string(self.root.join(path))
            .map_err(|error| format!("{path} cannot be read: {error}"))
    }

    pub(crate) fn hold(&self, path: &str) -> bool {
        self.paths.iter().any(|held| held == path)
    }

    pub(crate) fn manifests(self, workspace: Workspace) -> impl Iterator<Item = &'a str> {
        self.paths
            .iter()
            .map(String::as_str)
            .filter(move |path| workspace.is_a_manifest(path))
    }
}

impl Workspace {
    pub fn manifest(self) -> &'static str {
        match self {
            Workspace::Cargo => cargo::MANIFEST,
            Workspace::JavaScript => javascript::MANIFEST,
        }
    }

    pub fn reads(self, path: &str) -> Reads {
        match self {
            Workspace::Cargo => cargo::reads(path),
            Workspace::JavaScript => javascript::reads(path),
        }
    }

    pub fn packages(self, files: Files<'_>) -> Result<Vec<Package>, String> {
        if !files.hold(self.manifest()) {
            return Err(format!(
                "there is no {} at the top of the repository",
                self.manifest()
            ));
        }
        match self {
            Workspace::Cargo => cargo::packages(files),
            Workspace::JavaScript => javascript::packages(files),
        }
    }

    pub fn packages_or_every_manifests(self, files: Files<'_>) -> Vec<Package> {
        self.packages(files)
            .unwrap_or_else(|_| self.of_every_manifest(files))
    }

    pub(crate) fn of_every_manifest(self, files: Files<'_>) -> Vec<Package> {
        let mut packages: Vec<Package> = files
            .manifests(self)
            .filter_map(|manifest| {
                let directory = directory_of(manifest);
                let text = files.text(manifest).unwrap_or_default();
                let name = match self {
                    Workspace::Cargo => cargo::name_in(&text, directory)?,
                    Workspace::JavaScript => javascript::name_in(&text, directory),
                };
                Some(Package::in_directory(name, directory))
            })
            .collect();
        if self == Workspace::JavaScript && packages.len() > 1 {
            packages.retain(|package| package.directory != ROOT);
        }
        packages
    }

    fn is_a_manifest(self, path: &str) -> bool {
        name_of(path) == self.manifest() && self.reads(path) == Reads::ItsText
    }
}

pub(crate) fn directory_of(path: &str) -> &str {
    path.rsplit_once('/')
        .map_or(ROOT, |(directory, _)| directory)
}

pub(crate) fn name_of(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

pub(crate) fn directory_shown(directory: &str) -> String {
    match directory {
        ROOT => ROOT_SHOWN.to_owned(),
        directory => directory.to_owned(),
    }
}

pub(crate) fn lies_in(path: &str, held: &str) -> bool {
    held == ROOT
        || path
            .strip_prefix(held)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

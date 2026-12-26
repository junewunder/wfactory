use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use harness_file::{FILE, HarnessFile};

use crate::Hand;
use crate::script_tools::tool_declared_in;

#[derive(Debug, Clone, Default)]
pub(crate) struct ReadFromFiles {
    pub(crate) script_folders: Vec<PathBuf>,
    pub(crate) reads_a_harness_file: bool,
    pub(crate) checks: BTreeSet<String>,
    pub(crate) jobs: BTreeSet<String>,
    pub(crate) guards: BTreeSet<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeclaredNames {
    pub checks: BTreeSet<String>,
    pub jobs: BTreeSet<String>,
    pub tools: BTreeSet<String>,
    pub guards: BTreeSet<String>,
}

fn from_the_top(path: &Path) -> PathBuf {
    path.components()
        .filter(|part| *part != Component::CurDir)
        .collect()
}

impl ReadFromFiles {
    fn script_tools_among<'f>(
        &self,
        files: &'f BTreeSet<String>,
        folder_there: Option<&Path>,
    ) -> impl Iterator<Item = String> + 'f {
        let folders: BTreeSet<PathBuf> = self
            .script_folders
            .iter()
            .map(PathBuf::as_path)
            .chain(folder_there)
            .map(from_the_top)
            .collect();
        files
            .iter()
            .map(Path::new)
            .filter(move |file| file.parent().is_some_and(|folder| folders.contains(folder)))
            .filter_map(tool_declared_in)
    }
}

impl<S> Hand<'_, S> {
    pub fn names_declared_in(
        &self,
        files: &BTreeSet<String>,
        text_of: impl FnOnce(&str) -> anyhow::Result<String>,
    ) -> anyhow::Result<DeclaredNames> {
        let from_files = &self.offers.from_files;
        let there = if from_files.reads_a_harness_file && files.contains(FILE) {
            HarnessFile::parse(&text_of(FILE)?).unwrap_or_default()
        } else {
            HarnessFile::default()
        };
        let checks = self.owner_checks.iter().map(|check| &check.run.name);
        let jobs = self.owner_jobs.iter().map(|job| &job.name);
        let guards = self.guards().iter().map(|guard| &guard.name);
        let compiled = self.offers.tools.iter().cloned();
        Ok(DeclaredNames {
            checks: checks
                .filter(|name| !from_files.checks.contains(*name))
                .cloned()
                .chain(there.checks.into_iter().map(|check| check.name))
                .collect(),
            jobs: jobs
                .filter(|name| !from_files.jobs.contains(*name))
                .cloned()
                .chain(there.jobs.into_iter().map(|job| job.name))
                .collect(),
            tools: compiled
                .chain(crate::harness_tools().map(str::to_owned))
                .chain(from_files.script_tools_among(files, there.tool_folder.as_deref()))
                .chain(there.tools.into_iter().map(|tool| tool.name))
                .collect(),
            guards: guards
                .filter(|name| !from_files.guards.contains(*name))
                .cloned()
                .chain(there.guards.into_iter().map(|guard| guard.name))
                .collect(),
        })
    }
}

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use wf::first_look::WorkTree;

use super::name_of;
use crate::checkout::{blob_text, guides_files_at, is_a_guides_file};
use crate::default_branch::{Shared, commit_shared_with};
use crate::guide::Guide;

pub enum Compared<'a> {
    NothingIsCommitted,
    CannotTell(String),
    With(OnTheDefaultBranch<'a>),
}

pub struct OnTheDefaultBranch<'a> {
    tree: &'a WorkTree,
    blobs: BTreeMap<PathBuf, String>,
}

impl<'a> OnTheDefaultBranch<'a> {
    pub fn seen_from(tree: &'a WorkTree, repo: &lane::Repo) -> anyhow::Result<Compared<'a>> {
        let shared = match commit_shared_with(tree, repo) {
            Shared::NothingIsCommitted => return Ok(Compared::NothingIsCommitted),
            Shared::CannotTell(why) => {
                return Ok(Compared::CannotTell(format!(
                    "Which guides are gone was not checked, since {why}"
                )));
            }
            Shared::At(shared) => shared,
        };
        let blobs = guides_files_at(tree, &shared)?;
        Ok(Compared::With(OnTheDefaultBranch { tree, blobs }))
    }

    pub fn gone_from(&self, files: &[PathBuf]) -> anyhow::Result<Vec<PathBuf>> {
        let here: Vec<&PathBuf> = files.iter().filter(|file| is_a_guides_file(file)).collect();
        let names: BTreeSet<String> = here.iter().map(|file| name_of(file)).collect();
        let missing: Vec<(&PathBuf, &String)> = self
            .blobs
            .iter()
            .filter(|(file, blob)| !names.contains(&name_of(file)) && self.was_a_guide(file, blob))
            .collect();
        if missing.is_empty() {
            return Ok(Vec::new());
        }
        let mut new = BTreeSet::new();
        for file in here.iter().filter(|file| !self.blobs.contains_key(**file)) {
            new.insert(self.blob_of(file)?);
        }
        Ok(missing
            .into_iter()
            .filter(|(_, blob)| !new.contains(*blob))
            .map(|(file, _)| file.clone())
            .collect())
    }

    fn was_a_guide(&self, file: &Path, blob: &str) -> bool {
        blob_text(self.tree, blob).map_or(true, |text| Guide::is_one(file, &text))
    }

    fn blob_of(&self, file: &Path) -> anyhow::Result<String> {
        let blob = self.tree.git(&["hash-object"], Some(file), None)?;
        Ok(String::from_utf8_lossy(&blob).trim().to_owned())
    }
}

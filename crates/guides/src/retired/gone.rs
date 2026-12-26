use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use wf::first_look::WorkTree;

use super::name_of;
use crate::checkout::is_a_guides_file;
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
        if commit_at(tree, "HEAD").is_none() {
            return Ok(Compared::NothingIsCommitted);
        }
        let lane::Repo { remote, branch, .. } = repo;
        let places = [
            format!("refs/remotes/{remote}/{branch}"),
            format!("refs/heads/{branch}"),
        ];
        let tip = places.iter().find_map(|place| commit_at(tree, place));
        let Some(tip) = tip else {
            return Ok(Compared::CannotTell(format!(
                "Which guides are gone was not checked, since this clone does not have the branch {branch}. Get it with git fetch {remote} {branch}:refs/remotes/{remote}/{branch}, or in a workflow check out with fetch-depth: 0"
            )));
        };
        let Ok(shared) = tree.git(&["merge-base", "HEAD", &tip], None, None) else {
            return Ok(Compared::CannotTell(format!(
                "Which guides are gone was not checked, since this clone holds no commit that HEAD and {branch} share. Get the rest with git fetch --unshallow, or in a workflow check out with fetch-depth: 0"
            )));
        };
        let shared = String::from_utf8_lossy(&shared).trim().to_owned();
        let listed = tree.git(&["ls-tree", "-r", "-z", "--full-tree", &shared], None, None)?;
        let blobs = listed
            .split(|byte| *byte == 0)
            .filter_map(|line| {
                let tab = line.iter().position(|byte| *byte == b'\t')?;
                let file = PathBuf::from(OsStr::from_bytes(&line[tab + 1..]));
                let blob = std::str::from_utf8(&line[..tab]).ok()?.rsplit(' ').next()?;
                is_a_guides_file(&file).then(|| (file, blob.to_owned()))
            })
            .collect();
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
        self.tree
            .git(&["cat-file", "blob", blob], None, None)
            .map_or(true, |text| {
                Guide::is_one(file, &String::from_utf8_lossy(&text))
            })
    }

    fn blob_of(&self, file: &Path) -> anyhow::Result<String> {
        let blob = self.tree.git(&["hash-object"], Some(file), None)?;
        Ok(String::from_utf8_lossy(&blob).trim().to_owned())
    }
}

fn commit_at(tree: &WorkTree, revision: &str) -> Option<String> {
    let commit = format!("{revision}^{{commit}}");
    let answer = tree.git(&["rev-parse", "--verify", "--quiet", &commit], None, None);
    Some(String::from_utf8_lossy(&answer.ok()?).trim().to_owned())
}

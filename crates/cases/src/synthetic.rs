use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail, ensure};

use crate::check::OWNER_MAY_RUN;
use crate::git::{self, FileAt};
use crate::given::Given;
use crate::journal::Assignment;
use crate::owner_choice::OwnerChoice;
use crate::{ASSIGNMENT_DIR, CASES_DIR};

const BASE_DIR: &str = "base";
const SEALED_DIR: &str = "sealed";

#[derive(Debug)]
pub(crate) struct Synthetic {
    id: String,
    gate: Option<Vec<String>>,
    owner_choice: Option<OwnerChoice>,
}

impl Synthetic {
    pub(crate) fn called(
        id: &str,
        gate: Option<Vec<String>>,
        owner_choice: Option<OwnerChoice>,
    ) -> Synthetic {
        Synthetic {
            id: id.to_owned(),
            gate,
            owner_choice,
        }
    }

    pub(crate) fn owner_choice(&self) -> Option<&OwnerChoice> {
        self.owner_choice.as_ref()
    }

    pub(crate) fn gate(&self) -> Option<&[String]> {
        self.gate.as_deref()
    }

    pub(crate) fn folder(&self) -> PathBuf {
        Path::new(CASES_DIR).join(&self.id)
    }

    pub(crate) fn assignment(&self, root: &Path) -> anyhow::Result<Assignment> {
        let dir = self.folder().join(ASSIGNMENT_DIR);
        let mut files = BTreeMap::new();
        for name in files_in(root, &dir)? {
            let path = root.join(&dir).join(&name);
            let shown = dir.join(&name);
            let is_file = path
                .symlink_metadata()
                .with_context(|| format!("cannot look at {}", path.display()))?
                .is_file();
            let one_name = name
                .to_str()
                .filter(|_| is_file && name.components().count() == 1)
                .with_context(|| {
                    format!(
                        "{} is not a file directly in {} with a UTF-8 name, as a gathered file is",
                        shown.display(),
                        dir.display()
                    )
                })?;
            let content = std::fs::read_to_string(&path)
                .with_context(|| format!("cannot read {} as text", shown.display()))?;
            files.insert(one_name.to_owned(), content);
        }
        Ok(Assignment {
            files,
            given: Given::to_a_synthetic_case(),
        })
    }

    pub(crate) fn make_repository(&self, root: &Path, repo: &Path) -> anyhow::Result<()> {
        let dir = self.folder().join(BASE_DIR);
        let files = files_in(root, &dir)?;
        std::fs::create_dir_all(repo)
            .with_context(|| format!("cannot create {}", repo.display()))?;
        for name in files {
            copy(&root.join(&dir).join(&name), &repo.join(&name))
                .with_context(|| format!("cannot copy {}", dir.join(&name).display()))?;
        }
        git::commit_all_in_a_new_repository(root, repo)
    }

    pub(crate) fn base_tree(&self, root: &Path) -> anyhow::Result<String> {
        let scratch = tempfile::Builder::new()
            .prefix("case-base-")
            .tempdir()
            .context("cannot write in the temporary directory")?;
        let repo = scratch.path().join("repo");
        self.make_repository(root, &repo)?;
        git::tree_of(&repo, "HEAD")
    }

    pub(crate) fn sealed_files(
        &self,
        root: &Path,
        paths: &[String],
    ) -> anyhow::Result<Vec<FileAt>> {
        let dir = self.folder().join(SEALED_DIR);
        let files = files_in(root, &dir)?;
        paths
            .iter()
            .map(|name| {
                ensure!(
                    files.iter().any(|file| file.as_os_str() == name.as_str()),
                    "{} has no file {name}: write its path from the top of that directory, where it also goes in the candidate",
                    dir.display()
                );
                let path = root.join(&dir).join(name);
                let cannot = || format!("cannot read {}", path.display());
                let found = path.symlink_metadata().with_context(cannot)?;
                ensure!(found.is_file(), "{} is not a file", path.display());
                Ok(FileAt {
                    content: std::fs::read(&path).with_context(cannot)?,
                    executable: found.permissions().mode() & OWNER_MAY_RUN != 0,
                })
            })
            .collect()
    }
}

fn files_in(root: &Path, dir: &Path) -> anyhow::Result<BTreeSet<PathBuf>> {
    let mut files = BTreeSet::new();
    for path in git::tracked_or_new(root, dir)? {
        let at = root.join(&path);
        match at.symlink_metadata() {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("cannot look at {}", at.display()));
            }
        }
        let name = path
            .strip_prefix(dir)
            .ok()
            .filter(|name| !name.as_os_str().is_empty())
            .with_context(|| format!("{} is not a directory", dir.display()))?;
        files.insert(name.to_path_buf());
    }
    ensure!(
        !files.is_empty(),
        "it is synthetic, and {} holds no file that git tracks or would add",
        dir.display()
    );
    Ok(files)
}

fn copy(from: &Path, to: &Path) -> anyhow::Result<()> {
    if let Some(directory) = to.parent() {
        std::fs::create_dir_all(directory)?;
    }
    let found = from.symlink_metadata()?;
    if found.is_symlink() {
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)?;
    } else if found.is_file() {
        std::fs::copy(from, to)?;
    } else {
        bail!("it is neither a file nor a symbolic link");
    }
    Ok(())
}

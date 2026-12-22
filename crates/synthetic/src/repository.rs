use std::path::{Path, PathBuf};

use crate::change::write;
use crate::git::git;
use crate::{Error, Script};

pub const BRANCH: &str = "main";
const REMOTE_DIR: &str = "origin.git";
const CLONE_DIR: &str = "clone";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    pub remote: PathBuf,
    pub clone: PathBuf,
    pub base_commit: String,
}

impl Script {
    pub fn create_repository_in(&self, dir: &Path) -> Result<Repository, Error> {
        let dir = dir.canonicalize().map_err(|source| Error::Io {
            what: "find",
            path: dir.to_owned(),
            source,
        })?;
        let remote = dir.join(REMOTE_DIR);
        let clone = dir.join(CLONE_DIR);
        initialize(&remote, &["--bare"])?;
        initialize(&clone, &[])?;
        for (path, text) in &self.base {
            write(&clone.join(path), text)?;
        }
        git(&clone, &["add", "--all"])?;
        git(&clone, &["commit", "-q", "-m", "Start the repository"])?;
        let url = remote.to_str().ok_or_else(|| Error::NotUtf8 {
            path: remote.clone(),
        })?;
        git(&clone, &["remote", "add", "origin", url])?;
        git(&clone, &["push", "-q", "--set-upstream", "origin", BRANCH])?;
        git(&clone, &["remote", "set-head", "origin", BRANCH])?;
        let base_commit = git(&clone, &["rev-parse", "HEAD"])?;
        Ok(Repository {
            remote,
            clone,
            base_commit,
        })
    }
}

fn initialize(at: &Path, options: &[&str]) -> Result<(), Error> {
    std::fs::create_dir(at).map_err(|source| Error::Io {
        what: "create",
        path: at.to_owned(),
        source,
    })?;
    let branch = format!("--initial-branch={BRANCH}");
    let init = [
        "init",
        "-q",
        "--template=",
        "--object-format=sha1",
        branch.as_str(),
    ];
    git(at, &[&init[..], options].concat())?;
    git(at, &["config", "maintenance.auto", "false"])?;
    git(at, &["config", "receive.autogc", "false"])?;
    Ok(())
}

use std::path::Path;
use std::process::Command;

use wf::Workspace;
use wf::anyhow::{self, Context, bail};

pub struct Committed<'a> {
    pub tree: &'a Path,
    pub commit: &'a str,
}

impl Committed<'_> {
    pub fn landed(workspace: &Workspace) -> Committed<'_> {
        Committed {
            tree: &workspace.path,
            commit: &workspace.base,
        }
    }

    pub fn write_to(&self, folder: &Path) -> anyhow::Result<()> {
        let index = folder.with_extension("index");
        let into = format!("--prefix={}/", folder.display());
        self.git_with_index(Some(&index), &["read-tree", self.commit])?;
        self.git_with_index(Some(&index), &["checkout-index", "--all", &into])?;
        Ok(())
    }

    fn git(&self, args: &[&str]) -> anyhow::Result<String> {
        self.git_with_index(None, args)
    }

    fn git_with_index(&self, index: Option<&Path>, args: &[&str]) -> anyhow::Result<String> {
        let output = Command::new("git")
            .args(args)
            .current_dir(self.tree)
            .envs(index.map(|index| ("GIT_INDEX_FILE", index)))
            .output()
            .context("git")?;
        if !output.status.success() {
            bail!(
                "git {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        String::from_utf8(output.stdout).with_context(|| format!("git {}", args.join(" ")))
    }

    pub fn read_if_there(&self, path: &str) -> anyhow::Result<Option<String>> {
        if self
            .git(&["ls-tree", "--name-only", self.commit, "--", path])?
            .is_empty()
        {
            return Ok(None);
        }
        self.git(&["cat-file", "blob", &format!("{}:{path}", self.commit)])
            .map(Some)
    }

    pub fn read(&self, path: &str) -> anyhow::Result<String> {
        self.read_if_there(path)?
            .with_context(|| format!("{} holds no {path}", self.commit))
    }
}

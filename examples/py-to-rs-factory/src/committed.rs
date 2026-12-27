use std::path::{Component, Path, PathBuf};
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

    pub fn git(&self, args: &[&str]) -> anyhow::Result<String> {
        let output = Command::new("git")
            .args(["-c", "log.showSignature=false"])
            .args(args)
            .current_dir(self.tree)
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

    pub fn files_in(&self, folder: &str) -> anyhow::Result<Vec<String>> {
        let inside = format!("{folder}/");
        let listed = self.git(&["ls-tree", "-z", "--name-only", self.commit, "--", &inside])?;
        Ok(listed.split_terminator('\0').map(String::from).collect())
    }

    pub fn changes_to(&self, paths: &[String]) -> anyhow::Result<Vec<String>> {
        let mut log = vec!["log", "--first-parent", "--format=%H", self.commit, "--"];
        log.extend(paths.iter().map(String::as_str));
        Ok(self.git(&log)?.lines().map(String::from).collect())
    }

    pub fn unpack(&self, folder: &str, into: &Path) -> anyhow::Result<PathBuf> {
        let stays_inside = |part| matches!(part, Component::Normal(_) | Component::CurDir);
        if !Path::new(folder).components().all(stays_inside) {
            bail!(
                "{folder} is not a path in the repo: write it from the repo's root, such as python/kit"
            );
        }
        let packed = into.join("committed.tar");
        let output = format!("--output={}", packed.display());
        self.git(&[
            "archive",
            "--format=tar",
            &output,
            self.commit,
            "--",
            folder,
        ])?;
        let unpacked = Command::new("tar")
            .arg("-xf")
            .arg(&packed)
            .arg("-C")
            .arg(into)
            .output()
            .context("tar")?;
        if !unpacked.status.success() {
            bail!(
                "tar could not unpack {folder} of {}: {}",
                self.commit,
                String::from_utf8_lossy(&unpacked.stderr).trim()
            );
        }
        Ok(into.join(folder))
    }

    pub fn read(&self, path: &str) -> anyhow::Result<String> {
        self.read_if_there(path)?
            .with_context(|| format!("{} holds no {path}", self.commit))
    }
}

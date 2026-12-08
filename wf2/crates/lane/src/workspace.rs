use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::git::Git;
use crate::{Cx, Error, Stop, landing_tree, task_branch, work_tree};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub path: PathBuf,
    pub branch: String,
    pub base: String,
    pub head: String,
}

pub const DETACHED: &str = "HEAD";

#[derive(Serialize)]
struct LandingWorkspaceInput<'a> {
    commit: &'a str,
}

#[derive(Serialize)]
struct WorkspaceInput<'a> {
    remote: &'a str,
    branch: &'a str,
}

impl Cx<'_> {
    pub fn workspace(&mut self) -> Result<Workspace, Stop> {
        let repo = self.repo;
        let input = WorkspaceInput {
            remote: &repo.remote,
            branch: &repo.branch,
        };
        self.step("workspace", &input, |cx, in_flight| {
            Ok(cx.make_workspace(in_flight.resuming)?)
        })
    }

    pub(crate) fn landing_workspace(&mut self, commit: &str) -> Result<Workspace, Stop> {
        let input = LandingWorkspaceInput { commit };
        self.step("landing_workspace", &input, |cx, _| {
            Ok(cx.make_landing_workspace(commit)?)
        })
    }

    fn make_landing_workspace(&self, commit: &str) -> Result<Workspace, Error> {
        let git = self.git();
        let root = &self.repo.root;
        let path = landing_tree(self.state_dir, self.task.id, self.attempt);
        remove_work_tree(&git, root, &path)?;
        git.run(root, &["worktree", "prune"])?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| Error::Io {
                what: "create",
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let shown = path.to_string_lossy().into_owned();
        git.run(root, &["worktree", "add", "-q", "--detach", &shown, commit])?;
        let upstream = format!("{}/{}", self.repo.remote, self.repo.branch);
        Ok(Workspace {
            base: git.run(root, &["rev-parse", &upstream])?,
            head: git.head(&path)?,
            path,
            branch: String::from(DETACHED),
        })
    }

    fn make_workspace(&self, resuming: bool) -> Result<Workspace, Error> {
        let git = self.git();
        let root = &self.repo.root;
        let branch = task_branch(self.task.id);
        let path = work_tree(self.state_dir, self.task.id, self.attempt);
        let upstream = format!("{}/{}", self.repo.remote, self.repo.branch);
        if resuming && on_branch(&git, &path, &branch) {
            return Ok(Workspace {
                base: git.run(root, &["rev-parse", &upstream])?,
                head: git.head(&path)?,
                path,
                branch,
            });
        }
        git.run(root, &["fetch", "-q", &self.repo.remote])?;
        let base = git.run(root, &["rev-parse", &upstream])?;
        let local = format!("refs/heads/{branch}");
        let exists = git
            .ran(root, &["rev-parse", "--verify", "--quiet", &local])?
            .code
            == Some(0);
        if !exists {
            git.run(root, &["branch", &branch, &upstream])?;
        }
        git.run(root, &["worktree", "prune"])?;
        for holder in holders(
            &git.run(root, &["worktree", "list", "--porcelain"])?,
            &local,
        ) {
            git.run(root, &["worktree", "remove", "--force", &holder])?;
        }
        if path.exists() {
            std::fs::remove_dir_all(&path).map_err(|source| Error::Io {
                what: "remove",
                path: path.clone(),
                source,
            })?;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| Error::Io {
                what: "create",
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let shown = path.to_string_lossy().into_owned();
        git.run(root, &["worktree", "add", "-q", &shown, &branch])?;
        Ok(Workspace {
            head: git.head(&path)?,
            path,
            branch,
            base,
        })
    }
}

fn on_branch(git: &Git, path: &Path, branch: &str) -> bool {
    path.is_dir()
        && git
            .run(path, &["rev-parse", "--abbrev-ref", "HEAD"])
            .is_ok_and(|current| current == branch)
}

fn holders(porcelain: &str, local: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut current: Option<&str> = None;
    for line in porcelain.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            current = Some(path);
        } else if line.strip_prefix("branch ") == Some(local)
            && let Some(path) = current
        {
            found.push(path.to_owned());
        }
    }
    found
}

pub fn remove_work_tree(git: &Git, root: &Path, path: &Path) -> Result<(), Error> {
    if !path.exists() {
        return Ok(());
    }
    let shown = path.to_string_lossy().into_owned();
    if git
        .run(root, &["worktree", "remove", "--force", &shown])
        .is_err()
        && path.exists()
    {
        std::fs::remove_dir_all(path).map_err(|source| Error::Io {
            what: "remove",
            path: path.to_path_buf(),
            source,
        })?;
        git.run(root, &["worktree", "prune"])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::holders;

    #[test]
    fn only_work_trees_on_the_branch_hold_it() {
        let porcelain = "worktree /repo\nHEAD 1\nbranch refs/heads/main\n\nworktree /w/a1\nHEAD 2\nbranch refs/heads/wf/task-1\n\nworktree /w/other\nHEAD 3\nbranch refs/heads/wf/task-12\n\nworktree /w/detached\nHEAD 4\ndetached\n";
        assert_eq!(holders(porcelain, "refs/heads/wf/task-1"), vec!["/w/a1"]);
    }
}

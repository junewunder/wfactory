use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::git::Git;
use crate::workspace::{holders, prepare_with, remove_work_tree};
use crate::{DEFAULT_GIT_LIMIT, Error, Prepare, ToolError, hold_trees};

const GIT: Git<'static> = Git::limited_to(DEFAULT_GIT_LIMIT);
const PREPARED: &str = "wf-prepared";
const KEPT: &str = "wf-kept";

pub struct PersonsTrees<'a> {
    pub main: &'a Path,
    pub state_dir: &'a Path,
    pub prepare: Option<Prepare>,
}

pub struct NewTree<'a> {
    pub branch: &'a str,
    pub from: Option<&'a str>,
    pub asked_in: &'a Path,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MadeTree {
    pub path: PathBuf,
    pub commit: String,
    pub branch_is_new: bool,
    pub prepared: Prepared,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prepared {
    Now,
    Before { noted_in: PathBuf },
    FactoryNamesNothing,
}

#[derive(Debug, thiserror::Error)]
pub enum TreeRefused {
    #[error("{0:?} cannot be the name of a git branch: give another one")]
    NotABranchName(String),
    #[error("{0:?} names no commit of this repository")]
    NoSuchCommit(String),
    #[error(
        "branch {branch} already has a work tree at {}: work there, or give another name",
        tree.display()
    )]
    HasATree { branch: String, tree: PathBuf },
    #[error(
        "branch {branch} is already there and is used as it is, not from {from}: leave --from out, or give another name"
    )]
    WouldNotStartFrom { branch: String, from: String },
    #[error("{} is already there, and the work tree would go in its place: give another name, or move it away", .0.display())]
    FolderTaken(PathBuf),
    #[error(
        "{} would lie in the state directory {}, where wf takes a work tree for a lane's: name a state directory that does not hold the checkout",
        tree.display(),
        state_dir.display()
    )]
    InTheStateDir { tree: PathBuf, state_dir: PathBuf },
    #[error(
        "{} is the main checkout, which others are prepared from: run this in a work tree, or make one with trees new NAME",
        .0.display()
    )]
    MainCheckout(PathBuf),
    #[error("preparing {} failed: {why}", tree.display())]
    NotPrepared { tree: PathBuf, why: String },
    #[error("{why}\nNothing is left of the new work tree")]
    TakenBack { why: Box<TreeRefused> },
    #[error("{why}\nThe new work tree at {} could not be taken away again: {left}", tree.display())]
    LeftBehind {
        why: Box<TreeRefused>,
        tree: PathBuf,
        left: Box<TreeRefused>,
    },
    #[error("cannot {what} {}: {source}", path.display())]
    Io {
        what: &'static str,
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(transparent)]
    Git(#[from] ToolError),
    #[error(transparent)]
    Lane(Box<Error>),
}

impl From<Error> for TreeRefused {
    fn from(error: Error) -> TreeRefused {
        TreeRefused::Lane(Box::new(error))
    }
}

impl PersonsTrees<'_> {
    pub fn make(&self, asked: &NewTree<'_>) -> Result<MadeTree, TreeRefused> {
        let (branch, path) = (asked.branch, self.place_of(asked.branch)?);
        let trees = hold_trees(self.state_dir)?;
        GIT.run(self.main, &["worktree", "prune"])?;
        let local = format!("refs/heads/{branch}");
        let listed = GIT.run(self.main, &["worktree", "list", "--porcelain"])?;
        if let Some(tree) = holders(&listed, &local).pop() {
            return Err(TreeRefused::HasATree {
                branch: branch.to_owned(),
                tree: PathBuf::from(tree),
            });
        }
        let there = commit_of(self.main, &local)?;
        if let (Some(_), Some(from)) = (&there, asked.from) {
            return Err(TreeRefused::WouldNotStartFrom {
                branch: branch.to_owned(),
                from: from.to_owned(),
            });
        }
        if path.symlink_metadata().is_ok() {
            return Err(TreeRefused::FolderTaken(path));
        }
        let branch_is_new = there.is_none();
        let commit = match there {
            Some(commit) => commit,
            None => {
                let from = asked.from.unwrap_or("HEAD");
                commit_of(asked.asked_in, from)?
                    .ok_or_else(|| TreeRefused::NoSuchCommit(from.to_owned()))?
            }
        };
        let shown = path.to_string_lossy();
        let mut add = vec!["worktree", "add", "-q"];
        if branch_is_new {
            add.extend(["--no-track", "-b", branch, &shown, &commit]);
        } else {
            add.extend([&shown, branch]);
        }
        let added = GIT.run(self.main, &add);
        drop(trees);
        let prepared = added
            .map_err(TreeRefused::from)
            .and_then(|_| self.prepare(&path));
        match prepared {
            Ok(prepared) => {
                tracing::info!(
                    name: "tree.made",
                    tree = %path.display(),
                    branch,
                    branch_is_new,
                    commit,
                    "tree.made"
                );
                Ok(MadeTree {
                    path,
                    commit,
                    branch_is_new,
                    prepared,
                })
            }
            Err(why) => {
                let made_at = branch_is_new.then_some(commit.as_str());
                let why = Box::new(why);
                Err(match self.take_back(&path, &local, made_at) {
                    Ok(()) => TreeRefused::TakenBack { why },
                    Err(left) => TreeRefused::LeftBehind {
                        why,
                        tree: path,
                        left: Box::new(left),
                    },
                })
            }
        }
    }

    pub fn prepare(&self, tree: &Path) -> Result<Prepared, TreeRefused> {
        if resolved(tree)? == resolved(self.main)? {
            return Err(TreeRefused::MainCheckout(tree.to_path_buf()));
        }
        let Some(prepare) = self.prepare else {
            return Ok(Prepared::FactoryNamesNothing);
        };
        let asked = ["rev-parse", "--path-format=absolute", "--git-dir"];
        let own = PathBuf::from(GIT.run(tree, &asked)?);
        let noted_in = own.join(PREPARED);
        let io = |what| {
            let path = noted_in.clone();
            move |source| TreeRefused::Io { what, path, source }
        };
        let mut note = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&noted_in)
            .map_err(io("open"))?;
        note.lock().map_err(io("lock"))?;
        let mut noted = String::new();
        note.read_to_string(&mut noted).map_err(io("read"))?;
        if !noted.is_empty() {
            return Ok(Prepared::Before { noted_in });
        }
        prepare_with(prepare, self.main, tree, &own.join(KEPT)).map_err(|why| {
            TreeRefused::NotPrepared {
                tree: tree.to_path_buf(),
                why,
            }
        })?;
        note.write_all(b"prepared\n").map_err(io("write"))?;
        tracing::info!(name: "tree.prepared", tree = %tree.display(), "tree.prepared");
        Ok(Prepared::Now)
    }

    pub(crate) fn place_of(&self, branch: &str) -> Result<PathBuf, TreeRefused> {
        let checked = GIT.ran(self.main, &["check-ref-format", "--branch", branch])?;
        let (Some(0), true) = (checked.code, checked.stdout.trim_end() == branch) else {
            return Err(TreeRefused::NotABranchName(branch.to_owned()));
        };
        let main = resolved(self.main)?;
        let mut folder = main.file_name().unwrap_or_default().to_os_string();
        folder.push(format!("-{}", branch.replace('/', "-")));
        let tree = main.with_file_name(folder);
        let state_dir = resolved(self.state_dir).unwrap_or_else(|_| self.state_dir.to_path_buf());
        if tree.starts_with(&state_dir) {
            return Err(TreeRefused::InTheStateDir { tree, state_dir });
        }
        Ok(tree)
    }

    pub(crate) fn take_back(
        &self,
        tree: &Path,
        local: &str,
        made_at: Option<&str>,
    ) -> Result<(), TreeRefused> {
        let trees = hold_trees(self.state_dir)?;
        remove_work_tree(&trees, &GIT, self.main, tree)?;
        GIT.run(self.main, &["worktree", "prune"])?;
        if let Some(commit) = made_at
            && commit_of(self.main, local)?.is_some()
        {
            GIT.run(self.main, &["update-ref", "-d", local, commit])?;
        }
        tracing::info!(name: "tree.taken_back", tree = %tree.display(), "tree.taken_back");
        Ok(())
    }
}

fn commit_of(dir: &Path, rev: &str) -> Result<Option<String>, TreeRefused> {
    let commit = format!("{rev}^{{commit}}");
    let ran = GIT.ran(dir, &["rev-parse", "--verify", "--quiet", &commit])?;
    Ok((ran.code == Some(0)).then(|| ran.stdout.trim_end().to_owned()))
}

fn resolved(path: &Path) -> Result<PathBuf, TreeRefused> {
    path.canonicalize().map_err(|source| TreeRefused::Io {
        what: "find",
        path: path.to_path_buf(),
        source,
    })
}

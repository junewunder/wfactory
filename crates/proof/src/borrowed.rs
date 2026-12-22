use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, bail};

use crate::command::HeldSignals;
use crate::git;

const SUBMODULE: &str = "160000";

pub struct Tree {
    top: PathBuf,
    candidate: String,
    head: String,
    index: SavedIndex,
}

pub struct Borrowed {
    tree: Tree,
    absent_before: BTreeSet<PathBuf>,
}

struct SavedIndex {
    at: PathBuf,
    content: Vec<u8>,
    modified: SystemTime,
    permissions: std::fs::Permissions,
}

struct Differences {
    only_in_base: Vec<PathBuf>,
    only_in_candidate: BTreeSet<PathBuf>,
}

impl Tree {
    pub fn clean(dir: &Path) -> anyhow::Result<Tree> {
        let top = git::path(dir, &["rev-parse", "--show-toplevel"])?;
        refuse_unwatched(&top)?;
        let changed = git::status(&top)?;
        if !changed.is_empty() {
            bail!(
                "{} is not clean, so it could not be put back: commit or remove these first\n{changed}",
                top.display()
            );
        }
        Ok(Tree {
            candidate: git::commit(&top, "HEAD")?,
            head: git::head_names(&top)?,
            index: SavedIndex::read(&top)?,
            top,
        })
    }

    pub fn top(&self) -> &Path {
        &self.top
    }

    pub fn candidate(&self) -> &str {
        &self.candidate
    }

    pub fn borrows(self, dir: &Path, base: &str, paths: &[OsString]) -> anyhow::Result<Borrowed> {
        let mut absent_before = BTreeSet::new();
        if !paths.is_empty() {
            let differences = Differences::between(dir, base, paths)?;
            for path in &differences.only_in_base {
                absent_before.extend(self.room_for(path, &differences.only_in_candidate)?);
            }
        }
        Ok(Borrowed {
            tree: self,
            absent_before,
        })
    }

    fn room_for(
        &self,
        path: &Path,
        leaving: &BTreeSet<PathBuf>,
    ) -> anyhow::Result<Option<PathBuf>> {
        let mut at = PathBuf::new();
        for part in path {
            at.push(part);
            let full = self.top.join(&at);
            match full.symlink_metadata() {
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Some(full)),
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("cannot look at {}", full.display()));
                }
                Ok(found) if found.is_dir() => {}
                Ok(_) if leaving.contains(&at) => return Ok(None),
                Ok(_) => bail!(
                    "the base's {} would overwrite {}, which git ignores or no --path names: move it away or name it too",
                    path.display(),
                    at.display()
                ),
            }
        }
        let inside = git::bytes(
            &self.top,
            &["ls-files", "--others", "-z"],
            &[path.as_os_str().to_owned()],
        )?;
        if let Some(ignored) = git::fields(&inside).next() {
            bail!(
                "the base's {} would replace a directory holding {}, which git ignores: move it away first",
                path.display(),
                ignored.display()
            );
        }
        Ok(None)
    }
}

impl Borrowed {
    pub fn while_changed<T>(
        &self,
        work: impl FnOnce(&mut HeldSignals) -> anyhow::Result<T>,
        shown: impl FnOnce(&T) -> String,
    ) -> anyhow::Result<T> {
        let mut signals = HeldSignals::hold()?;
        let ran = work(&mut signals);
        let put_back = self.put_back();
        let how = match &ran {
            Ok(done) => shown(done),
            Err(error) => format!("{error:#}"),
        };
        tracing::debug!(name: "proof.put_back", ran = how, put_back = put_back.is_ok(), "proof.put_back");
        put_back.with_context(|| {
            format!(
                "could not put the tree back at the candidate {} (before that, {how})",
                self.tree.candidate
            )
        })?;
        ran
    }

    pub fn write(&self, dir: &Path, base: &str, paths: &[OsString]) -> anyhow::Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        git::done(
            dir,
            &[
                "restore",
                "--quiet",
                "--no-overlay",
                "--staged",
                "--worktree",
                &format!("--source={base}"),
            ],
            paths,
        )
    }

    fn put_back(&self) -> anyhow::Result<()> {
        let Tree {
            top,
            candidate,
            head,
            index,
        } = &self.tree;
        for path in &self.absent_before {
            remove(path)?;
        }
        index.write()?;
        git::done(top, &["read-tree", "--reset", "-u", candidate], &[])?;
        let left = git::bytes(
            top,
            &[
                "ls-files",
                "--others",
                "--exclude-standard",
                "--directory",
                "--no-empty-directory",
                "-z",
            ],
            &[],
        )?;
        let left: Vec<OsString> = git::fields(&left).map(OsString::from).collect();
        if !left.is_empty() {
            git::done(top, &["clean", "-q", "-ff", "-d"], &left)?;
        }
        let (now, named) = (git::commit(top, "HEAD")?, git::head_names(top)?);
        if (&now, &named) != (candidate, head) {
            bail!(
                "the command moved HEAD from {candidate} ({head}) to {now} ({named}): the files are the candidate's again, and HEAD is where the command left it"
            );
        }
        refuse_unwatched(top)?;
        let changed = git::status(top)?;
        if !changed.is_empty() {
            bail!("these still differ from {candidate}\n{changed}");
        }
        Ok(())
    }
}

impl SavedIndex {
    fn read(top: &Path) -> anyhow::Result<SavedIndex> {
        let at = git::path(
            top,
            &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        )?;
        let read = || {
            let metadata = at.metadata()?;
            Ok::<_, std::io::Error>((
                std::fs::read(&at)?,
                metadata.modified()?,
                metadata.permissions(),
            ))
        };
        let (content, modified, permissions) =
            read().with_context(|| format!("cannot keep a copy of {}", at.display()))?;
        Ok(SavedIndex {
            at,
            content,
            modified,
            permissions,
        })
    }

    fn write(&self) -> anyhow::Result<()> {
        let lock = self.at.with_extension("lock");
        let mut file = std::fs::File::create_new(&lock).with_context(|| {
            format!(
                "cannot take git's lock {}: if no git is running there, remove it",
                lock.display()
            )
        })?;
        let written = file
            .write_all(&self.content)
            .and_then(|()| file.set_permissions(self.permissions.clone()))
            .and_then(|()| file.set_modified(self.modified))
            .and_then(|()| std::fs::rename(&lock, &self.at));
        if written.is_err() {
            let _ = std::fs::remove_file(&lock);
        }
        written.with_context(|| format!("cannot put back {}", self.at.display()))
    }
}

impl Differences {
    fn between(dir: &Path, base: &str, paths: &[OsString]) -> anyhow::Result<Differences> {
        let answer = git::bytes(
            dir,
            &[
                "diff-index",
                "--cached",
                "--raw",
                "--no-renames",
                "--no-relative",
                "--ignore-submodules=none",
                "-z",
                base,
            ],
            paths,
        )?;
        let mut differences = Differences {
            only_in_base: Vec::new(),
            only_in_candidate: BTreeSet::new(),
        };
        let mut fields = git::fields(&answer);
        while let (Some(how), Some(path)) = (fields.next(), fields.next()) {
            let how = how.to_string_lossy();
            let path = PathBuf::from(path);
            if how.split([':', ' ']).any(|part| part == SUBMODULE) {
                bail!(
                    "{} is a submodule that differs from the base's, and its files cannot be written as they were: name paths without it",
                    path.display()
                );
            }
            match how.chars().last() {
                Some('D') => differences.only_in_base.push(path),
                Some('A') => {
                    differences.only_in_candidate.insert(path);
                }
                _ => {}
            }
        }
        Ok(differences)
    }
}

fn refuse_unwatched(top: &Path) -> anyhow::Result<()> {
    let listed = git::bytes(top, &["ls-files", "-v", "-z"], &[])?;
    let unwatched = git::fields(&listed)
        .map(|entry| entry.to_string_lossy())
        .find(|entry| !entry.starts_with("H "));
    match unwatched {
        Some(entry) => bail!(
            "git is told not to look for changes in {}, so nothing shows whether the tree is clean: undo it with git update-index --no-assume-unchanged --no-skip-worktree, or git sparse-checkout disable",
            entry.get(2..).unwrap_or(&entry)
        ),
        None => Ok(()),
    }
}

fn remove(path: &Path) -> anyhow::Result<()> {
    let removed = match path.symlink_metadata() {
        Ok(found) if found.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(error) => Err(error),
    };
    match removed {
        Err(error) if !matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Err(error).with_context(|| format!("cannot remove the base's {}", path.display()))
        }
        _ => Ok(()),
    }
}

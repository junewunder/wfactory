use std::path::{Path, PathBuf};

use jobs::{Job, JobId};
use machines::Machine;
use rusqlite::params;
use sha2::{Digest, Sha256};

use super::{CopiedFor, CopyOf, FilesCopy, FilesToCopy, GIT, TREE, io, unless_missing};
use crate::Error;
use crate::files_here::{FilesHere, files_as_they_stand, git_tree_of, submodules_of};
use crate::needed_checks::{called_for_in_words, files_that_differ};
use crate::owner::{OwnerJobTag, OwnerScope};
use crate::session_build::prepare_tree;
use crate::tools::{CheckRunner, resolve};
use crate::work::{NameGuard, hold};
use crate::workspace::{hold_trees, is_whole_work_tree, is_work_tree_root, remove_work_tree};

pub const CHECK_COPIES_DIR: &str = "check-copies";
const LEFT_ON: &str = "left-on";
const NAME_CHARS: usize = 40;
const MARK_BYTES: usize = 8;

#[derive(Debug)]
pub(crate) struct CheckCopy {
    pub(crate) copy: FilesCopy,
    _held: NameGuard,
}

enum Written {
    AsAsked,
    NotPrepared(String),
    Differs(String),
}

impl FilesCopy {
    pub(crate) fn of_the_check_run_as(job: &Job) -> Option<FilesCopy> {
        let dir = &job.spec.dir;
        let copy = dir.parent()?;
        let under = copy.parent()?;
        if !dir.ends_with(TREE) || !under.ends_with(CHECK_COPIES_DIR) {
            return None;
        }
        Some(FilesCopy {
            state_dir: under.parent()?.to_path_buf(),
            under: CHECK_COPIES_DIR,
            id: copy.file_name()?.to_str()?.to_owned(),
        })
    }

    pub(crate) fn files_a_check_left(
        &self,
        job: JobId,
        server: &str,
    ) -> Result<Option<String>, Error> {
        let read = self.files_now(server);
        let path = self.left_on(job);
        match std::fs::read_to_string(&path) {
            Ok(files) => Ok(Some(files).filter(|files| !files.is_empty())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => read,
            Err(error) => Err(io("read", &path)(error)),
        }
    }

    pub(crate) fn forget_what_a_check_left(&self, job: JobId) -> Result<(), Error> {
        let path = self.left_on(job);
        unless_missing(std::fs::remove_file(&path), &path)
    }

    fn left_on(&self, job: JobId) -> PathBuf {
        self.dir().join(LEFT_ON).join(job.to_string())
    }

    fn files_now(&self, server: &str) -> Result<Option<String>, Error> {
        let tree = self.tree();
        if !is_work_tree_root(&GIT, &tree) {
            return Ok(None);
        }
        files_as_they_stand(&tree, server).map(Some)
    }

    fn keep_what_its_last_run_left(
        &self,
        runner: &CheckRunner<'_>,
        job: JobId,
        server: &str,
    ) -> Result<(), Error> {
        let not_heard: bool = runner.store.sql()?.query_row(
            "SELECT EXISTS (SELECT 1 FROM owner_check_run WHERE job = ?1 AND verdict IS NULL)",
            params![job.0],
            |row| row.get(0),
        )?;
        let path = self.left_on(job);
        if !not_heard || path.exists() {
            return Ok(());
        }
        let files = self.files_now(server).unwrap_or_else(|error| {
            tracing::warn!(name: "copy.files_unread", copy = self.id, why = %error, "copy.files_unread");
            None
        });
        let dir = self.dir().join(LEFT_ON);
        std::fs::create_dir_all(&dir).map_err(io("create", &dir))?;
        let partial = path.with_extension("partial");
        std::fs::write(&partial, files.unwrap_or_default())
            .and_then(|()| std::fs::rename(&partial, &path))
            .map_err(io("write", &path))
    }

    fn last_run_unless_in_use(
        &self,
        runner: &mut CheckRunner<'_>,
    ) -> Result<Result<Option<JobId>, JobId>, Error> {
        let mut last = None;
        for job in runner.jobs().tagged_from(OwnerJobTag::PREFIX)? {
            if !self.is_worked_by(&job) {
                continue;
            }
            let now = runner.clock.now();
            let job = match job.state.is_final() {
                true => job,
                false => runner.jobs().observe(job.id, now)?,
            };
            if !job.state.is_final() || runner.jobs().may_still_start(&job, now)? {
                return Ok(Err(job.id));
            }
            last = last.max(Some(job.id));
        }
        Ok(Ok(last))
    }

    fn put_files_in(&self, checkout: &Path, commit: &str) -> Result<(), Error> {
        let tree = self.tree();
        let trees = hold_trees(&self.state_dir)?;
        if is_whole_work_tree(&GIT, checkout, &tree)? {
            GIT.run(&tree, &["reset", "-q", "--hard", commit])?;
            GIT.run(&tree, &["clean", "-q", "-f", "-f", "-d"])?;
            return Ok(());
        }
        remove_work_tree(&trees, &GIT, checkout, &tree)?;
        let dir = self.dir();
        std::fs::create_dir_all(&dir).map_err(io("create", &dir))?;
        let shown = tree.to_string_lossy();
        GIT.run(
            checkout,
            &[
                "worktree", "add", "-q", "--force", "--detach", &shown, commit,
            ],
        )?;
        Ok(())
    }
}

fn name_of_copies(checkout: &Path, check: &str) -> Result<String, Error> {
    let repository = GIT.run(
        checkout,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let digest = Sha256::digest(format!("{repository}\0{check}").as_bytes());
    let mark: String = digest[..MARK_BYTES]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let readable: String = check
        .chars()
        .take(NAME_CHARS)
        .map(|c| match c.is_ascii_alphanumeric() || c == '-' {
            true => c,
            false => '_',
        })
        .collect();
    Ok(format!("{readable}-{mark}"))
}

impl OwnerScope {
    pub(crate) fn copy_for_a_check(
        &self,
        runner: &mut CheckRunner<'_>,
        check: &str,
        files: &FilesHere,
    ) -> Result<Result<CheckCopy, String>, Error> {
        let edited = submodules_of(&files.files).edited;
        if !edited.is_empty() {
            let edited: Vec<String> = edited.into_iter().collect();
            return Ok(Err(format!(
                "it runs on a copy of the files, and no copy holds the changed or new files in {}. Commit them in the submodule, or undo them, and ask for this check again",
                called_for_in_words(&edited)
            )));
        }
        let commit =
            CopiedFor::Owner(Box::new(self.clone())).commit_of(CopyOf::Files(&FilesToCopy {
                as_they_stand: git_tree_of(&files.files).to_owned(),
                tree: files.tree_naming_commits.clone(),
            }))?;
        let held = self.hold_a_copy(runner, check)?;
        let copy = &held.copy;
        let was_there = copy.tree().exists();
        let mut written = self.write_check_copy(runner, copy, &commit, files);
        if was_there && matches!(written, Err(_) | Ok(Written::Differs(_))) {
            let why = match &written {
                Err(error) => error.to_string(),
                Ok(_) => String::from("its files are not those asked about"),
            };
            tracing::warn!(name: "copy.made_anew", copy = copy.id, why, "copy.made_anew");
            copy.remove_tree_of(&self.checkout)?;
            written = self.write_check_copy(runner, copy, &commit, files);
        }
        Ok(match written? {
            Written::AsAsked => {
                tracing::info!(
                    name: "copy.made",
                    owner_session = self.server,
                    copy = copy.id,
                    files = files.files,
                    "copy.made"
                );
                Ok(held)
            }
            Written::NotPrepared(why) => Err(format!(
                "it runs on a copy of the files, and preparing that copy failed, which says nothing about the change: {why}"
            )),
            Written::Differs(files) => Err(format!(
                "it runs on a copy of the files, and once prepared the copy in {} is not the same as the files here. These differ: {files}. Have the factory's prepare check out each submodule at its commit and leave no file that git does not ignore",
                copy.tree().display()
            )),
        })
    }

    fn hold_a_copy(&self, runner: &mut CheckRunner<'_>, check: &str) -> Result<CheckCopy, Error> {
        let name = name_of_copies(&self.checkout, check)?;
        let mut nth = 1;
        loop {
            let copy = FilesCopy {
                state_dir: resolve(runner.state_dir.to_path_buf())?,
                under: CHECK_COPIES_DIR,
                id: format!("{name}-{nth}"),
            };
            nth += 1;
            if !copy.is_let_go()? {
                continue;
            }
            let held = match hold(&copy.state_dir, copy.under, &copy.id) {
                Ok(held) => held,
                Err(Error::NameTaken { .. }) => continue,
                Err(other) => return Err(other),
            };
            match copy.last_run_unless_in_use(runner)? {
                Err(job) => {
                    tracing::debug!(name: "copy.in_use", copy = copy.id, job = job.0, "copy.in_use");
                }
                Ok(last) => {
                    if let Some(job) = last {
                        copy.keep_what_its_last_run_left(runner, job, &self.server)?;
                    }
                    return Ok(CheckCopy { copy, _held: held });
                }
            }
        }
    }

    fn write_check_copy(
        &self,
        runner: &CheckRunner<'_>,
        copy: &FilesCopy,
        commit: &str,
        files: &FilesHere,
    ) -> Result<Written, Error> {
        copy.put_files_in(&self.checkout, commit)?;
        match prepare_tree(runner, &self.checkout, &copy.tree(), &copy.kept()) {
            Ok(()) => {}
            Err(Error::PrepareFailed { why, .. }) => return Ok(Written::NotPrepared(why)),
            Err(other) => return Err(other),
        }
        let there = copy.files_now(&self.server)?.unwrap_or_default();
        if there == files.files {
            return Ok(Written::AsAsked);
        }
        let differ = match there.is_empty() {
            true => None,
            false => files_that_differ(&self.checkout, &files.files, &there)?,
        };
        let differ: Vec<String> = differ.into_iter().flatten().collect();
        Ok(Written::Differs(match differ.is_empty() {
            true => String::from("git cannot name them"),
            false => called_for_in_words(&differ),
        }))
    }
}

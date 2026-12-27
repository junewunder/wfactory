use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jobs::Jobs;
use machines::Machine;
use rusqlite::{Connection, params};
use tracker::{UnitId, WaitingSince};

use crate::build::{PLACE_STEP, Placed};
use crate::gather::GATHERED_DIR;
use crate::git::{Git, ToolError};
use crate::work::attempt_of_job;
use crate::workspace::{hold_trees, is_work_tree_root};
use crate::{Cx, Error, Stop, base_tree, work_tree};

const GAVE_BACK_NOTE: &str = "wf-gave-back-builds";
const NESTED_REPOSITORY_ENDS: &[u8] = b"/";

pub fn give_back_builds(jobs: &Jobs<'_>, git_limit: Duration) -> Result<Vec<PathBuf>, Error> {
    let mut gave_back = Vec::new();
    if !jobs.disk().needs_operator() {
        return Ok(gave_back);
    }
    let state_dir = jobs.store().state_dir();
    let git = Git::limited_to(git_limit);
    for waiting in tracker::waiting_since(jobs.store().sql()?)? {
        let WaitingSince { unit, attempt, .. } = waiting;
        for tree in [
            work_tree(state_dir, unit, attempt),
            base_tree(state_dir, unit, attempt),
        ] {
            if !tree.exists() {
                continue;
            }
            let _trees = hold_trees(state_dir)?;
            let before = jobs.disk();
            if !before.needs_operator() {
                return Ok(gave_back);
            }
            let still_waits = tracker::waiting_since(jobs.store().sql()?)?.contains(&waiting);
            if !still_waits || has_a_running_job(jobs, unit, attempt)? {
                break;
            }
            let kept = placed_files(jobs.store().sql()?, unit, attempt)?;
            match remove_ignored(&git, &tree, &kept) {
                Ok(false) => {}
                Ok(true) => {
                    tracing::info!(
                        name: "tidy.gave_back",
                        unit = unit.0,
                        attempt,
                        waiting_since = %waiting.since,
                        path = %tree.display(),
                        before = %before,
                        after = %jobs.disk(),
                        "tidy.gave_back"
                    );
                    gave_back.push(tree);
                }
                Err(error) => tracing::warn!(
                    name: "tidy.not_given_back",
                    unit = unit.0,
                    attempt,
                    path = %tree.display(),
                    why = %error,
                    "tidy.not_given_back"
                ),
            }
        }
    }
    Ok(gave_back)
}

pub fn give_back_builds_for_room(jobs: &Jobs<'_>, no_room: &jobs::NoRoom, git_limit: Duration) {
    if !no_room.room.disk.refuses() {
        return;
    }
    if let Err(error) = give_back_builds(jobs, git_limit) {
        tracing::warn!(name: "job.no_builds_given_back", why = %error, "job.no_builds_given_back");
    }
}

fn has_a_running_job(jobs: &Jobs<'_>, unit: UnitId, attempt: u32) -> Result<bool, Error> {
    Ok(jobs.list(None)?.iter().any(|job| {
        !job.state.is_final()
            && job.tag.as_deref().and_then(attempt_of_job) == Some((unit, attempt))
    }))
}

fn placed_files(conn: &Connection, unit: UnitId, attempt: u32) -> Result<Vec<String>, Error> {
    let placed: Vec<(i64, String)> = conn
        .prepare(
            "SELECT id, result FROM effect
             WHERE unit = ?1 AND attempt = ?2 AND kind = ?3 AND result IS NOT NULL",
        )?
        .query_map(params![unit.0, attempt, PLACE_STEP], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<Result<_, _>>()?;
    let mut kept = Vec::new();
    for (effect, result) in placed {
        match serde_json::from_str(&result) {
            Ok(Placed::Files { files }) => kept.extend(files),
            Ok(Placed::Refused { .. }) => {}
            Err(_) => {
                return Err(Error::Corrupt {
                    effect,
                    column: "result",
                    value: result,
                });
            }
        }
    }
    Ok(kept)
}

fn remove_ignored(git: &Git<'_>, tree: &Path, placed: &[String]) -> Result<bool, Error> {
    if !is_work_tree_root(git, tree) {
        return Ok(false);
    }
    let kept: BTreeSet<&Path> = placed.iter().map(Path::new).collect();
    let listed = git.bytes(
        tree,
        &["ls-files", "-z", "-o", "-i", "--exclude-standard"],
        None,
    )?;
    let ignored: Vec<PathBuf> = listed
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty() && !path.ends_with(NESTED_REPOSITORY_ENDS))
        .map(|path| Path::new(OsStr::from_bytes(path)))
        .filter(|path| !path.starts_with(GATHERED_DIR) && !kept.contains(path))
        .map(|path| tree.join(path))
        .collect();
    if ignored.is_empty() {
        return Ok(false);
    }
    have_it_prepared_again(git, tree)?;
    let mut failed = None;
    for path in ignored {
        match std::fs::remove_file(&path) {
            Ok(()) => remove_emptied_dirs_above(tree, &path),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(source) => {
                failed.get_or_insert(Error::Io {
                    what: "remove",
                    path,
                    source,
                });
            }
        }
    }
    failed.map_or(Ok(true), Err)
}

fn remove_emptied_dirs_above(tree: &Path, removed: &Path) {
    for dir in removed.ancestors().skip(1) {
        if dir == tree || std::fs::remove_dir(dir).is_err() {
            return;
        }
    }
}

pub(crate) fn have_it_prepared_again(git: &Git<'_>, tree: &Path) -> Result<(), Error> {
    let note = note_in(git, tree)?;
    std::fs::write(&note, "").map_err(|source| Error::Io {
        what: "write",
        path: note,
        source,
    })
}

fn note_in(git: &Git<'_>, tree: &Path) -> Result<PathBuf, ToolError> {
    Ok(PathBuf::from(git.run(
        tree,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            GAVE_BACK_NOTE,
        ],
    )?))
}

impl Cx<'_> {
    pub(crate) fn prepare_trees_given_back(&self) -> Result<(), Stop> {
        for tree in [
            work_tree(self.state_dir, self.unit.id, self.attempt),
            base_tree(self.state_dir, self.unit.id, self.attempt),
        ] {
            if !tree.exists() {
                continue;
            }
            drop(hold_trees(self.state_dir)?);
            let git = self.git();
            if !is_work_tree_root(&git, &tree) {
                continue;
            }
            let note = note_in(&git, &tree).map_err(Error::from)?;
            if !note.exists() {
                continue;
            }
            self.prepare_tree(&tree)?;
            std::fs::remove_file(&note).map_err(|source| Error::Io {
                what: "remove",
                path: note,
                source,
            })?;
            tracing::info!(
                name: "workspace.prepared_again",
                unit = self.unit.id.0,
                attempt = self.attempt,
                path = %tree.display(),
                "workspace.prepared_again"
            );
        }
        Ok(())
    }
}

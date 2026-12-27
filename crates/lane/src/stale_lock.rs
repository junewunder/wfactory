use std::fs::File;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use store::Store;
use tracker::UnitId;

use crate::git::Git;
use crate::start::jobs_of_attempt;
use crate::work::work_tree_of;
use crate::{BASE_DIR, DEFAULT_GIT_LIMIT, Error, LANDING_DIR, WORK_DIR, held_by_a_session};

const LINKED_TREES: &str = "worktrees";
const INDEX_LOCK: &str = "index.lock";

#[derive(Clone, Copy)]
pub struct TreesOf<'s> {
    store: &'s Store,
    unit: UnitId,
    attempt: u32,
}

impl TreesOf<'_> {
    fn idle_now(self) -> bool {
        only_lanes_held(self.store, self.unit, self.attempt).is_ok_and(|only_lanes| only_lanes)
            && jobs_of_attempt(self.store, self.unit, self.attempt)
                .is_ok_and(|running| running.is_empty())
    }

    fn include(self, tree: &Path) -> bool {
        let name = |path: Option<&Path>| {
            path.and_then(Path::file_name)
                .and_then(|name| name.to_str())
                .map(String::from)
        };
        name(Some(tree)).and_then(|name| work_tree_of(&name)) == Some((self.unit, self.attempt))
            && name(tree.parent())
                .is_some_and(|dir| [WORK_DIR, LANDING_DIR, BASE_DIR].contains(&dir.as_str()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StaleOnce {
    Found,
    OlderThan(Duration),
}

impl StaleOnce {
    fn why(self) -> String {
        match self {
            StaleOnce::Found => String::from(
                "it is in the work tree of an attempt only lanes held and none of whose jobs is running, so no git holds it",
            ),
            StaleOnce::OlderThan(limit) => {
                format!("it is older than {limit:?}, the longest a git that wf started can run")
            }
        }
    }
}

struct GitDirs {
    own: PathBuf,
    common: PathBuf,
}

impl<'g> Git<'g> {
    pub(crate) fn in_trees_of<'s>(self, store: &'s Store, unit: UnitId, attempt: u32) -> Git<'s>
    where
        'g: 's,
    {
        Git {
            limit: self.limit,
            commits: self.commits,
            trees_of: Some(TreesOf {
                store,
                unit,
                attempt,
            }),
        }
    }

    pub(crate) fn removed_a_stale_lock(&self, dir: &Path, args: &[&str], stderr: &str) -> bool {
        let locks = locks_named_in(stderr);
        if locks.is_empty() {
            return false;
        }
        let Some(dirs) = self.git_dirs(dir) else {
            return false;
        };
        let mut removed = false;
        for lock in locks {
            let Some(stale) = self.stale_once(dir, &dirs, &lock) else {
                continue;
            };
            match remove_if_stale(&dirs.common, &lock, stale) {
                Ok(false) => {}
                Ok(true) => {
                    removed = true;
                    tracing::warn!(
                        name: "git.stale_lock_removed",
                        path = %lock.display(),
                        why = stale.why(),
                        args = crate::git::shown(args),
                        dir = %dir.display(),
                        "git.stale_lock_removed"
                    );
                }
                Err(error) if error.kind() == ErrorKind::NotFound => removed = true,
                Err(error) => tracing::warn!(
                    name: "git.stale_lock_kept",
                    path = %lock.display(),
                    why = %error,
                    "git.stale_lock_kept"
                ),
            }
        }
        removed
    }

    fn git_dirs(&self, dir: &Path) -> Option<GitDirs> {
        let asked = [
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
        ];
        let ran = self.ran_with(dir, &asked, &[]).ok()?;
        let mut lines = ran.stdout.lines();
        Some(GitDirs {
            own: std::fs::canonicalize(lines.next()?).ok()?,
            common: std::fs::canonicalize(lines.next()?).ok()?,
        })
    }

    fn stale_once(&self, dir: &Path, dirs: &GitDirs, lock: &Path) -> Option<StaleOnce> {
        let within = std::fs::canonicalize(lock.parent()?).ok()?;
        if within.starts_with(dirs.common.join(LINKED_TREES)) {
            let of_an_idle_attempt = dirs.own != dirs.common
                && within.starts_with(&dirs.own)
                && self
                    .trees_of
                    .is_some_and(|trees| trees.include(dir) && trees.idle_now());
            return of_an_idle_attempt.then_some(StaleOnce::Found);
        }
        let index_of_the_main_checkout =
            within == dirs.common && lock.file_name().is_some_and(|name| name == INDEX_LOCK);
        (within.starts_with(&dirs.common) && !index_of_the_main_checkout)
            .then(|| StaleOnce::OlderThan(self.limit.max(DEFAULT_GIT_LIMIT)))
    }
}

fn only_lanes_held(store: &Store, unit: UnitId, attempt: u32) -> Result<bool, Error> {
    let holders = tracker::holders_of_attempt(store.sql()?, unit, attempt)?;
    Ok(!holders.iter().any(|holder| held_by_a_session(holder)))
}

fn remove_if_stale(common: &Path, lock: &Path, stale: StaleOnce) -> std::io::Result<bool> {
    let one_remover_at_a_time = File::open(common)?;
    one_remover_at_a_time.lock()?;
    let written = std::fs::symlink_metadata(lock)?.modified()?;
    let is_stale = match stale {
        StaleOnce::Found => true,
        StaleOnce::OlderThan(limit) => now().duration_since(written).is_ok_and(|age| age > limit),
    };
    if is_stale {
        std::fs::remove_file(lock)?;
    }
    Ok(is_stale)
}

#[expect(
    clippy::disallowed_methods,
    reason = "a lock file's time is the filesystem's, so its age is read against the wall clock and never a lane's virtual one"
)]
fn now() -> SystemTime {
    SystemTime::now()
}

fn locks_named_in(stderr: &str) -> Vec<PathBuf> {
    stderr
        .lines()
        .filter_map(|line| {
            line.split_once("Unable to create '")?
                .1
                .split_once("': File exists")
        })
        .map(|(path, _)| PathBuf::from(path))
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "lock")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use super::locks_named_in;
    use crate::DEFAULT_GIT_LIMIT;
    use crate::git::Git;

    #[test]
    fn an_old_index_lock_in_the_owners_checkout_is_left_to_the_owner() {
        let checkout = tempfile::tempdir().unwrap();
        let git = Git::limited_to(DEFAULT_GIT_LIMIT);
        git.run(checkout.path(), &["init", "-q"]).unwrap();
        std::fs::write(checkout.path().join("greeting.txt"), "hello").unwrap();
        let lock = checkout.path().join(".git/index.lock");
        let file = std::fs::File::create(&lock).unwrap();
        let written = file.metadata().unwrap().modified().unwrap();
        file.set_modified(written - DEFAULT_GIT_LIMIT - Duration::from_secs(1))
            .unwrap();
        let refused = git.run(checkout.path(), &["add", "-A"]).unwrap_err();
        assert!(refused.to_string().contains("index.lock"), "{refused}");
        assert!(lock.exists());
    }

    #[test]
    fn every_lock_file_an_error_names_is_found_and_a_moved_ref_names_none() {
        assert_eq!(
            locks_named_in(
                "error: cannot lock ref 'refs/a': Unable to create '/r/.git/refs/a.lock': File exists.\n\nAnother git process seems to be running\nfatal: Unable to create '/r/.git/index.lock': File exists.\n"
            ),
            [
                PathBuf::from("/r/.git/refs/a.lock"),
                PathBuf::from("/r/.git/index.lock")
            ]
        );
        assert!(
            locks_named_in(
                "error: cannot lock ref 'refs/remotes/origin/main': is at abc but expected def"
            )
            .is_empty()
        );
    }
}

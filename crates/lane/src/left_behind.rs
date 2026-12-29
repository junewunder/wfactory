use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use jobs::{Job, Jobs};
use machines::Machine;
use machines::unit::{State, is_held};
use os::Os;
use rusqlite::{OptionalExtension, params};
use store::Store;
use tracker::{Tracker, Unit, UnitId};

use crate::commit_title::left_work_title;
use crate::files_copy::FilesCopy;
use crate::git::{Commits, Git};
use crate::keyed::{KEYED_DIR, KEYED_TREE, TreeLock, hold_tree};
use crate::session::{SESSION_STEP, left_work_message};
use crate::session_build::{SessionBuildTag, session_build_place_of};
use crate::tools::session_place_of;
use crate::work::{
    CheckRunTag, attempt_of_job, being_landed, live, step_may_come_back, work_tree_of,
};
use crate::workspace::{
    TreesHeld, is_half_made, is_whole_work_tree, is_work_tree_root, remove_work_tree,
};
use crate::{BASE_DIR, Error, LANDING_DIR, WORK_DIR};

pub(crate) struct Look {
    pub(crate) units: Vec<Unit>,
    pub(crate) open_sessions: BTreeSet<i64>,
    running: Vec<Job>,
    unfinished: BTreeSet<(UnitId, u32)>,
    running_in_places: BTreeSet<String>,
}

impl Look {
    pub(crate) fn now(store: &mut Store, os: &dyn Os) -> Result<Look, Error> {
        let units = Tracker::new(store).list(None)?;
        let open_sessions = open_sessions(store)?;
        let running: Vec<Job> = Jobs::new(store, os)
            .list(None)?
            .into_iter()
            .filter(|job| !job.state.is_final())
            .collect();
        let tags = || running.iter().filter_map(|job| job.tag.as_deref());
        Ok(Look {
            units,
            open_sessions,
            unfinished: tags().filter_map(attempt_of_job).collect(),
            running_in_places: tags().filter_map(place_of_job).collect(),
            running,
        })
    }

    pub(crate) fn once_every_claim_ended(mut self) -> Look {
        for unit in &mut self.units {
            if is_held(unit.state) {
                unit.state = State::Queued;
            }
        }
        self
    }

    pub(crate) fn unit(&self, id: UnitId) -> Option<&Unit> {
        self.units.iter().find(|unit| unit.id == id)
    }

    pub(crate) fn uses(&self, left: &LeftPlace) -> bool {
        is_open(left.session(), &self.units, &self.open_sessions)
            || match left {
                LeftPlace::Copy(_, copy) => self.running.iter().any(|job| copy.is_worked_by(job)),
                LeftPlace::Keyed(place, _) => self.running_in_places.contains(&place.prefix()),
            }
    }

    fn still_needs_the_work_in(&self, left: &LeftTree) -> bool {
        left.dir == WORK_DIR
            && self
                .unit(left.unit)
                .is_some_and(|unit| !matches!(unit.state, State::Done | State::Dropped))
    }

    pub(crate) fn work_out_of_reach(
        &self,
        store: &Store,
        git: &Git<'_>,
        root: &Path,
        left: &LeftTree,
    ) -> Option<Error> {
        if !self.still_needs_the_work_in(left) || !left.path.join(".git").exists() {
            return None;
        }
        match is_half_made(git, root, &left.path) {
            Ok(false) => {}
            Ok(true) => return None,
            Err(error) => return Some(error),
        }
        if !is_work_tree_root(git, &left.path) {
            return Some(Error::WorkOutOfReach {
                path: left.path.clone(),
            });
        }
        can_remove_after_commit(store, git, left.unit, &left.path).err()
    }
}

pub(crate) fn can_remove_after_commit(
    store: &Store,
    git: &Git<'_>,
    unit: UnitId,
    path: &Path,
) -> Result<(), Error> {
    let branch = crate::unit_branch(store, unit)?;
    if crate::workspace::on_branch(git, path, &branch) {
        return Ok(());
    }
    if git.is_clean(path)?
        && git
            .run(
                path,
                &[
                    "rev-list",
                    "-1",
                    "HEAD",
                    "--not",
                    "--branches",
                    "--remotes",
                    "--tags",
                ],
            )?
            .is_empty()
    {
        return Ok(());
    }
    Err(Error::WorkOffBranch {
        path: path.to_owned(),
        branch,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct LeftTree {
    pub(crate) unit: UnitId,
    pub(crate) attempt: u32,
    pub(crate) path: PathBuf,
    pub(crate) dir: &'static str,
}

pub(crate) fn trees_of_units(state_dir: &Path) -> Result<Vec<LeftTree>, Error> {
    let mut found = Vec::new();
    for dir in [WORK_DIR, LANDING_DIR, BASE_DIR] {
        for (unit, attempt, path) in trees_in(&state_dir.join(dir))? {
            found.push(LeftTree {
                unit,
                attempt,
                path,
                dir,
            });
        }
    }
    found.sort();
    Ok(found)
}

impl LeftTree {
    pub(crate) fn is_needed_by(&self, units: &[Unit]) -> bool {
        match self.dir {
            WORK_DIR => live(units, self.unit, self.attempt),
            BASE_DIR => step_may_come_back(units, self.unit, self.attempt),
            _ => being_landed(units, self.unit, self.attempt),
        }
    }
}

pub(crate) fn left_trees(state_dir: &Path, units: &[Unit]) -> Result<Vec<LeftTree>, Error> {
    let mut left = trees_of_units(state_dir)?;
    left.retain(|tree| !tree.is_needed_by(units));
    Ok(left)
}

#[derive(Debug, Default)]
pub(crate) struct Swept {
    pub(crate) removed: Vec<PathBuf>,
    pub(crate) kept: Vec<TreeKept>,
}

#[derive(Debug)]
pub(crate) struct TreeKept {
    pub(crate) path: PathBuf,
    pub(crate) because: Because,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Because {
    #[error("a job of its attempt still runs")]
    JobRuns,
    #[error(transparent)]
    ForNow(Error),
    #[error(transparent)]
    Failed(Error),
}

impl TreeKept {
    pub(crate) fn failure(self) -> Option<Error> {
        match self.because {
            Because::Failed(error) => Some(error),
            Because::JobRuns | Because::ForNow(_) => None,
        }
    }
}

pub(crate) fn remove_left_trees(
    store: &mut Store,
    os: &dyn Os,
    state_dir: &Path,
    root: &Path,
    git: &Git<'_>,
    trees: &TreesHeld,
) -> Result<Swept, Error> {
    let look = Look::now(store, os)?;
    let mut swept = Swept::default();
    for left in left_trees(state_dir, &look.units)? {
        let git = git.in_trees_of(store, left.unit, left.attempt);
        match remove_left_tree(&look, store, &git, root, trees, &left) {
            Ok(()) => {
                left.log_removed();
                swept.removed.push(left.path);
            }
            Err(because) => {
                left.log_left_for_later(&because);
                swept.kept.push(TreeKept {
                    path: left.path,
                    because,
                });
            }
        }
    }
    Ok(swept)
}

impl LeftTree {
    fn log_left_for_later(&self, because: &Because) {
        let (unit, attempt, path) = (self.unit.0, self.attempt, self.path.display());
        match because {
            Because::JobRuns => {
                tracing::info!(name: "tidy.left_for_later", unit, attempt, %path, why = %because, "tidy.left_for_later");
            }
            Because::ForNow(_) | Because::Failed(_) => {
                tracing::warn!(name: "tidy.left_for_later", unit, attempt, %path, why = %because, "tidy.left_for_later");
            }
        }
    }

    fn log_removed(&self) {
        tracing::info!(
            name: "tidy.removed",
            unit = self.unit.0,
            attempt = self.attempt,
            path = %self.path.display(),
            "tidy.removed"
        );
    }
}

fn remove_left_tree(
    look: &Look,
    store: &Store,
    git: &Git<'_>,
    root: &Path,
    trees: &TreesHeld,
    left: &LeftTree,
) -> Result<(), Because> {
    if look.unfinished.contains(&(left.unit, left.attempt)) {
        return Err(Because::JobRuns);
    }
    if let Some(out_of_reach) = look.work_out_of_reach(store, git, root, left) {
        return Err(Because::ForNow(out_of_reach));
    }
    if look.still_needs_the_work_in(left)
        && is_whole_work_tree(git, root, &left.path).map_err(Because::ForNow)?
        && let Some(unit) = look.unit(left.unit)
    {
        commit_left_work(store, git, unit, left)?;
    }
    remove_work_tree(trees, git, root, &left.path).map_err(Because::Failed)
}

impl Commits {
    pub(crate) fn for_left_work(
        &self,
        store: &Store,
        unit: UnitId,
        attempt: u32,
    ) -> Result<Self, Error> {
        let mut commits = self.clone();
        let Self::Operator { model, .. } = &mut commits else {
            return Ok(Self::Wf);
        };
        let conn = store.sql()?;
        let last: Option<(i64, String)> = conn
            .query_row(
                "SELECT id, coalesce(json_extract(input, '$.worker.model'),
                                     json_extract(result, '$.owner.provider'),
                                     json_extract(input, '$.provider'), ?4) FROM effect
                 WHERE unit = ?1 AND attempt = ?2 AND kind = ?3 ORDER BY seq DESC LIMIT 1",
                params![
                    unit.0,
                    attempt,
                    SESSION_STEP,
                    crate::sessions_ran::DEFAULT_PROVIDER
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((effect, requested_or_provider)) = last {
            *model = match tracker::started_at(conn, effect)? {
                Some(started) => started.at.model.value.unwrap_or(started.provider),
                None => tracker::started_with(conn, effect)?
                    .model()
                    .map_or(requested_or_provider, str::to_owned),
            };
        }
        Ok(commits)
    }
}

fn commit_left_work(
    store: &Store,
    git: &Git<'_>,
    unit: &Unit,
    left: &LeftTree,
) -> Result<(), Because> {
    let failed = |error: crate::git::ToolError| Because::Failed(error.into());
    if git.is_clean(&left.path).map_err(failed)? {
        return Ok(());
    }
    let title =
        left_work_title(store, git, &left.path, unit, left.attempt).map_err(Because::Failed)?;
    let message = left_work_message(&title, left.attempt, "whose claim ended");
    let commits = git
        .commits
        .for_left_work(store, left.unit, left.attempt)
        .map_err(Because::Failed)?;
    let git = git.with_commits(&commits);
    let committed = git.commit_all(&left.path, &message).map_err(|error| {
        if error.is_a_lock_another_git_holds() {
            Because::ForNow(error.into())
        } else {
            failed(error)
        }
    })?;
    if !committed {
        return Ok(());
    }
    tracing::info!(
        name: "tidy.kept_left_work",
        unit = left.unit.0,
        attempt = left.attempt,
        commit = git.head(&left.path).map_err(failed)?,
        "tidy.kept_left_work"
    );
    Ok(())
}

#[derive(Debug)]
pub(crate) enum LeftPlace {
    Copy((UnitId, u32, i64), FilesCopy),
    Keyed(Place, PathBuf),
}

impl LeftPlace {
    pub(crate) fn session(&self) -> (UnitId, u32, i64) {
        match self {
            LeftPlace::Copy(session, _) => *session,
            LeftPlace::Keyed(place, _) => place.session(),
        }
    }

    pub(crate) fn path(&self) -> PathBuf {
        match self {
            LeftPlace::Copy(_, copy) => copy.dir(),
            LeftPlace::Keyed(_, path) => path.clone(),
        }
    }

    pub(crate) fn remove(&self, root: &Path) -> Result<(), Error> {
        match self {
            LeftPlace::Copy(_, copy) => copy.remove(root)?,
            LeftPlace::Keyed(_, path) => {
                let _alone = hold_tree(&path.join(KEYED_TREE), TreeLock::Exclusive)?;
                std::fs::remove_dir_all(path).map_err(|source| Error::Io {
                    what: "remove",
                    path: path.clone(),
                    source,
                })?;
            }
        }
        let (unit, attempt, effect) = self.session();
        tracing::info!(
            name: "tidy.removed",
            unit = unit.0,
            attempt,
            effect,
            path = %self.path().display(),
            "tidy.removed"
        );
        Ok(())
    }
}

pub(crate) fn left_places(
    state_dir: &Path,
    units: &[Unit],
    open_sessions: &BTreeSet<i64>,
) -> Result<Vec<LeftPlace>, Error> {
    let copies = FilesCopy::of_units(state_dir)?
        .into_iter()
        .filter_map(|copy| Some(LeftPlace::Copy(copy.session()?, copy)));
    let keyed = session_places(state_dir)?
        .into_iter()
        .map(|(place, path)| LeftPlace::Keyed(place, path));
    Ok(copies
        .chain(keyed)
        .filter(|left| !is_open(left.session(), units, open_sessions))
        .collect())
}

fn is_open(
    (unit, attempt, effect): (UnitId, u32, i64),
    units: &[Unit],
    open_sessions: &BTreeSet<i64>,
) -> bool {
    live(units, unit, attempt) && open_sessions.contains(&effect)
}

fn place_of_job(tag: &str) -> Option<String> {
    let place = CheckRunTag::parse(tag).map(Place::Check).or_else(|| {
        SessionBuildTag::parse(tag)
            .map(|built| Place::Builds(built.unit, built.attempt, built.effect))
    })?;
    Some(place.prefix())
}

pub(crate) fn open_sessions(store: &Store) -> Result<BTreeSet<i64>, Error> {
    Ok(store
        .sql()?
        .prepare("SELECT id FROM effect WHERE kind IN ('session', 'review') AND result IS NULL")?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

#[derive(Debug)]
pub(crate) enum Place {
    Check(CheckRunTag),
    Builds(UnitId, u32, i64),
}

impl Place {
    fn session(&self) -> (UnitId, u32, i64) {
        match self {
            Place::Check(run) => (run.unit, run.attempt, run.effect),
            Place::Builds(unit, attempt, effect) => (*unit, *attempt, *effect),
        }
    }

    fn prefix(&self) -> String {
        match self {
            Place::Check(run) => {
                CheckRunTag::of_check(run.unit, run.attempt, run.effect, run.check)
            }
            Place::Builds(unit, attempt, effect) => {
                SessionBuildTag::of_session(*unit, *attempt, *effect)
            }
        }
    }
}

fn session_places(state_dir: &Path) -> Result<Vec<(Place, PathBuf)>, Error> {
    let dir = state_dir.join(KEYED_DIR);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(Error::Io {
                what: "read",
                path: dir,
                source,
            });
        }
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| Error::Io {
            what: "read",
            path: dir.clone(),
            source,
        })?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if let Some(run) = session_place_of(name) {
            found.push((Place::Check(run), entry.path()));
        } else if let Some((unit, attempt, effect)) = session_build_place_of(name) {
            found.push((Place::Builds(unit, attempt, effect), entry.path()));
        }
    }
    found.sort_by(|left, right| left.1.cmp(&right.1));
    Ok(found)
}

pub(crate) fn trees_in(dir: &Path) -> Result<Vec<(UnitId, u32, PathBuf)>, Error> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(Error::Io {
                what: "read",
                path: dir.to_path_buf(),
                source,
            });
        }
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| Error::Io {
            what: "read",
            path: dir.to_path_buf(),
            source,
        })?;
        if let Some((unit, attempt)) = entry.file_name().to_str().and_then(work_tree_of) {
            found.push((unit, attempt, entry.path()));
        }
    }
    Ok(found)
}

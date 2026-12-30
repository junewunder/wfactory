use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use jobs::{JobId, Jobs, Policy};
use machines::Machine;
use machines::unit::is_held;
use os::Os;
use serde::Serialize;
use store::Store;
use tracker::{RunId, Runs, Tracker, Unit, UnitId};

use crate::git::Git;
use crate::give_back::have_it_prepared_again;
use crate::keyed::KEYED_DIR;
use crate::left_behind::{LeftTree, Look, left_places, remove_left_trees, trees_of_units};
use crate::session_build::session_build_place_of;
use crate::tools::session_place_of;
use crate::work::{any_lander_runs, expire_claims_of_gone_holders, holder_gone, session_is_served};
use crate::workspace::{hold_trees, is_work_tree_root};
use crate::{Error, KEPT_DIR, LANDER_HOLDER, LANDING_DIR};

const BEING_CLEARED: &str = ".being-cleared";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "in_use_by", rename_all = "snake_case")]
pub enum InTheWay {
    Run {
        run: RunId,
    },
    Unit {
        unit: UnitId,
        title: String,
        holder: String,
        until: Option<Timestamp>,
    },
    Job {
        job: JobId,
        command: String,
    },
}

impl std::fmt::Display for InTheWay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InTheWay::Run { run } => {
                write!(
                    f,
                    "run {run} is open (down ends it once its lanes are done)"
                )
            }
            InTheWay::Unit {
                unit,
                title,
                holder,
                until,
            } => {
                write!(f, "{holder} holds unit {unit} {title:?}")?;
                match until {
                    Some(until) => write!(
                        f,
                        " (if nothing works on it any more, its claim ends at {until})"
                    ),
                    None => Ok(()),
                }
            }
            InTheWay::Job { job, command } => {
                write!(f, "job {job} is running {command} (job stop {job} ends it)")
            }
        }
    }
}

pub(crate) fn listed(by: &[InTheWay]) -> String {
    by.iter()
        .map(InTheWay::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Left {
    pub path: PathBuf,
    pub unit: Option<UnitId>,
    pub name: Option<String>,
}

impl Left {
    fn of_unit(path: PathBuf, id: UnitId, look: &Look) -> Left {
        Left {
            path,
            unit: Some(id),
            name: look.unit(id).map(|unit| unit.title.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stays {
    pub path: PathBuf,
    pub why: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WouldGo {
    pub goes: Vec<Left>,
    pub stays: Vec<Stays>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cleared {
    pub removed: Vec<PathBuf>,
    pub stays: Vec<Stays>,
}

impl Cleared {
    fn note(&mut self, path: PathBuf, removed: Result<(), Error>) {
        match removed {
            Ok(()) => self.removed.push(path),
            Err(error) => {
                let why = error.to_string();
                tracing::warn!(name: "clean.kept", path = %path.display(), why, "clean.kept");
                self.stays.push(Stays { path, why });
            }
        }
    }
}

#[derive(Default)]
struct OfHolders {
    goes: Vec<PathBuf>,
    stays: Vec<Stays>,
}

pub struct Clean<'a> {
    pub store: &'a mut Store,
    pub os: &'a dyn Os,
    pub state_dir: &'a Path,
    pub root: &'a Path,
    pub git_limit: std::time::Duration,
    pub max_attempts: u32,
    pub cache: bool,
}

impl Clean<'_> {
    pub fn would_go(&mut self, now: Timestamp) -> Result<WouldGo, Error> {
        self.refuse_while_in_use(now)?;
        let look = Look::now(self.store, self.os)?.once_every_claim_ended();
        let git = Git::limited_to(self.git_limit);
        let mut found = WouldGo::default();
        for tree in trees_of_units(self.state_dir)? {
            let why = if tree.is_needed_by(&look.units) {
                Some(why_needed(&tree, &look))
            } else {
                look.work_out_of_reach(self.store, &git, self.root, &tree)
                    .map(|error| error.to_string())
            };
            match why {
                Some(why) => found.stays.push(Stays {
                    path: tree.path,
                    why,
                }),
                None => found.goes.push(Left::of_unit(tree.path, tree.unit, &look)),
            }
        }
        for place in left_places(self.state_dir, &look.units, &look.open_sessions)? {
            let (unit, ..) = place.session();
            found.goes.push(Left::of_unit(place.path(), unit, &look));
        }
        let of_holders = self.of_holders(&look.units)?;
        found.stays.extend(of_holders.stays);
        found
            .goes
            .extend(of_holders.goes.into_iter().map(|path| Left {
                path,
                unit: None,
                name: None,
            }));
        found.goes.extend(self.cached(now)?);
        Ok(found)
    }

    pub fn clear(&mut self, now: Timestamp) -> Result<Cleared, Error> {
        self.clear_with(now, &crate::Commits::Wf)
    }

    pub fn clear_with(
        &mut self,
        now: Timestamp,
        commits: &crate::Commits,
    ) -> Result<Cleared, Error> {
        self.refuse_while_in_use(now)?;
        expire_claims_of_gone_holders(self.store, self.state_dir, self.max_attempts, now)?;
        Jobs::new(self.store, self.os).observe_all(now)?;
        let mut cleared = Cleared::default();
        self.clear_places(&mut cleared)?;
        self.clear_trees(&mut cleared, commits)?;
        self.clear_what_holders_kept(&mut cleared)?;
        self.clear_cache(&mut cleared, now)?;
        tracing::info!(
            name: "clean.cleared",
            removed = cleared.removed.len(),
            stays = cleared.stays.len(),
            "clean.cleared"
        );
        Ok(cleared)
    }

    pub fn in_the_way(&mut self, now: Timestamp) -> Result<Vec<InTheWay>, Error> {
        let mut by = Vec::new();
        if let Some(run) = Runs::new(self.store).open_run()? {
            by.push(InTheWay::Run { run: run.id });
        }
        for unit in Tracker::new(self.store).list(None)? {
            if let Some(holder) = self.still_held_by(&unit, now)? {
                by.push(InTheWay::Unit {
                    unit: unit.id,
                    title: unit.title,
                    holder,
                    until: unit.lease_until,
                });
            }
        }
        for job in Jobs::new(self.store, self.os).list(None)? {
            if !job.state.is_final() && !self.has_ended(&job, now) {
                by.push(InTheWay::Job {
                    job: job.id,
                    command: jobs::command_in_brief(&job.spec.command),
                });
            }
        }
        Ok(by)
    }

    fn refuse_while_in_use(&mut self, now: Timestamp) -> Result<(), Error> {
        let by = self.in_the_way(now)?;
        if by.is_empty() {
            Ok(())
        } else {
            Err(Error::InUse { by })
        }
    }

    fn still_held_by(&self, unit: &Unit, now: Timestamp) -> Result<Option<String>, Error> {
        if !is_held(unit.state) {
            return Ok(None);
        }
        let holder = unit.holder.clone().unwrap_or_default();
        let has_lapsed = unit.lease_until.is_none_or(|until| until <= now);
        let is_gone =
            holder_gone(self.state_dir, &holder)? && !session_is_served(self.state_dir, &holder)?;
        Ok((!has_lapsed || !is_gone).then_some(holder))
    }

    fn has_ended(&self, job: &jobs::Job, now: Timestamp) -> bool {
        let observed = job.observed_by(self.os);
        let since_launch = now
            .duration_since(job.launched_at)
            .max(SignedDuration::ZERO);
        jobs::next_event(job.state, &observed, since_launch, &Policy::default())
            .and_then(|event| job.state.on(event))
            .is_some_and(|next| next.is_final())
    }

    fn of_holders(&self, units: &[Unit]) -> Result<OfHolders, Error> {
        let a_landing_goes_on = trees_of_units(self.state_dir)?
            .iter()
            .any(|tree| tree.dir == LANDING_DIR && tree.is_needed_by(units));
        let a_lander_runs = any_lander_runs(self.state_dir)?;
        let mut found = OfHolders::default();
        for under in [KEPT_DIR, KEYED_DIR] {
            for (name, path) in folders_in(&self.state_dir.join(under))? {
                let of_a_session = under == KEYED_DIR
                    && (session_place_of(&name).is_some()
                        || session_build_place_of(&name).is_some());
                if of_a_session {
                    continue;
                }
                let of_a_lander = name == LANDER_HOLDER
                    || name
                        .strip_prefix(LANDER_HOLDER)
                        .is_some_and(|scope| scope.starts_with('.'));
                let why = if of_a_lander && a_lander_runs {
                    Some(String::from("a lander is running"))
                } else if of_a_lander && a_landing_goes_on {
                    Some(String::from(
                        "a landing that began goes on when a lander starts, and its tree may use this",
                    ))
                } else if !holder_gone(self.state_dir, &name)? {
                    Some(format!("lane {name} is running"))
                } else {
                    None
                };
                match why {
                    Some(why) => found.stays.push(Stays { path, why }),
                    None => found.goes.push(path),
                }
            }
        }
        Ok(found)
    }

    fn cached(&self, now: Timestamp) -> Result<Vec<Left>, Error> {
        if !self.cache {
            return Ok(Vec::new());
        }
        let conn = self.store.sql()?;
        let mut left = Vec::new();
        for (key, path) in cache::unused(self.store, self.state_dir, now)?.folders(self.state_dir) {
            left.push(Left {
                path,
                unit: None,
                name: cache::entry_of(conn, &key)?
                    .and_then(|row| row.recorded)
                    .map(|recorded| recorded.name),
            });
        }
        Ok(left)
    }

    fn clear_places(&mut self, cleared: &mut Cleared) -> Result<(), Error> {
        let look = Look::now(self.store, self.os)?;
        for place in left_places(self.state_dir, &look.units, &look.open_sessions)? {
            if look.uses(&place) {
                cleared.stays.push(Stays {
                    path: place.path(),
                    why: String::from("a job works in it"),
                });
                continue;
            }
            cleared.note(place.path(), place.remove(self.root));
        }
        Ok(())
    }

    fn clear_trees(
        &mut self,
        cleared: &mut Cleared,
        commits: &crate::Commits,
    ) -> Result<(), Error> {
        let git = Git::limited_to(self.git_limit).with_commits(commits);
        let trees = hold_trees(self.state_dir)?;
        let swept =
            remove_left_trees(self.store, self.os, self.state_dir, self.root, &git, &trees)?;
        cleared.removed.extend(swept.removed);
        let kept = swept.kept.into_iter().map(|kept| Stays {
            path: kept.path,
            why: kept.because.to_string(),
        });
        cleared.stays.extend(kept);
        git.run(self.root, &["worktree", "prune"])?;
        let look = Look::now(self.store, self.os)?;
        for tree in trees_of_units(self.state_dir)? {
            if tree.is_needed_by(&look.units) {
                cleared.stays.push(Stays {
                    why: why_needed(&tree, &look),
                    path: tree.path,
                });
            }
        }
        Ok(())
    }

    fn clear_what_holders_kept(&mut self, cleared: &mut Cleared) -> Result<(), Error> {
        let look = Look::now(self.store, self.os)?;
        let of_holders = self.of_holders(&look.units)?;
        cleared.stays.extend(of_holders.stays);
        if of_holders.goes.is_empty() {
            return Ok(());
        }
        let git = Git::limited_to(self.git_limit);
        let trees = hold_trees(self.state_dir)?;
        for tree in trees_of_units(self.state_dir)? {
            if tree.dir != LANDING_DIR
                && tree.is_needed_by(&look.units)
                && is_work_tree_root(&git, &tree.path)
            {
                have_it_prepared_again(&git, &tree.path)?;
            }
        }
        drop(trees);
        for path in of_holders.goes {
            let removed = remove_at_once(&path);
            cleared.note(path, removed);
        }
        Ok(())
    }

    fn clear_cache(&mut self, cleared: &mut Cleared, now: Timestamp) -> Result<(), Error> {
        let asked = self.cached(now)?;
        if asked.is_empty() {
            return Ok(());
        }
        let pruned = crate::entries::prune(self.store, self.state_dir, SignedDuration::ZERO, now);
        let why = match pruned {
            Ok(_) => String::from("something uses it now"),
            Err(error) => error.to_string(),
        };
        for left in asked {
            if left.path.exists() {
                cleared.stays.push(Stays {
                    path: left.path,
                    why: why.clone(),
                });
            } else {
                cleared.removed.push(left.path);
            }
        }
        Ok(())
    }
}

fn why_needed(tree: &LeftTree, look: &Look) -> String {
    match look.unit(tree.unit) {
        Some(unit) => format!("unit {} is {} and goes on in it", unit.id, unit.state),
        None => format!("the state knows no unit {}", tree.unit),
    }
}

fn folders_in(dir: &Path) -> Result<Vec<(String, PathBuf)>, Error> {
    let read = |source| Error::Io {
        what: "read",
        path: dir.to_path_buf(),
        source,
    };
    let listing = match std::fs::read_dir(dir) {
        Ok(listing) => listing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => return Err(read(source)),
    };
    let mut found = Vec::new();
    for listed in listing {
        let listed = listed.map_err(read)?;
        if listed.file_type().map_err(read)?.is_dir() {
            let name = listed.file_name().to_string_lossy().into_owned();
            found.push((name, listed.path()));
        }
    }
    found.sort();
    Ok(found)
}

fn remove_at_once(folder: &Path) -> Result<(), Error> {
    let mut aside = folder.as_os_str().to_owned();
    aside.push(BEING_CLEARED);
    let aside = PathBuf::from(aside);
    let io = |what, path: &Path| {
        let path = path.to_path_buf();
        move |source| Error::Io { what, path, source }
    };
    if aside.exists() {
        std::fs::remove_dir_all(&aside).map_err(io("remove", &aside))?;
    }
    std::fs::rename(folder, &aside).map_err(io("move aside", folder))?;
    std::fs::remove_dir_all(&aside).map_err(io("remove", &aside))
}

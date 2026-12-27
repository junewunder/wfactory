use std::collections::BTreeMap;
use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::{SignedDuration, Timestamp, Unit};
use jobs::Jobs;
use lane::Git;
use machines::planned_command::{Event, State};
use os::{Observed, Os};
use serde::Serialize;
use store::{MovedFolder, NewIds, Store};
use tracker::{Acting, HandedBack, OWNER_ACTOR, PlannedCommands};
use uuid::Uuid;

use crate::backup::{
    ABOUT_FILE, About, BRANCHES, BUNDLE_FILE, GIT_LIMIT, Refs, WF_REFS, one_a_line, refs_in,
    remove_if_there,
};
use crate::commands::{DATABASE_FILE, open_store_being_restored};
use crate::logging::{IGNORE_FILE, LOG_FILE};
use crate::move_back::SET_ASIDE_DIR;
use crate::output::Render;

const STAGING: &str = ".restoring";
const LOCK_FILE: &str = "restore.lock";
const BEING_SET_ASIDE: &str = ".being-set-aside";
const CUT_OFF: &str = "-cut-off";
const LOOKED_AT: &str = "looked-at.db";
pub(crate) const REFS_SET_ASIDE: &str = "refs/wf-set-aside";
const REFS: &str = "refs/";
const RESTORE_ACTOR: &str = "restore";
const WRITTEN_BESIDE: [&str; 2] = ["-wal", "-shm"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotKept {
    pub id: i64,
    pub at: Timestamp,
    pub words: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RefSetAside {
    pub name: String,
    pub kept_as: String,
}

#[derive(Debug, Serialize)]
pub struct Restored {
    #[serde(skip)]
    factory: String,
    pub backup: PathBuf,
    pub made_at: Timestamp,
    pub age_seconds: i64,
    pub state_dir: PathBuf,
    pub store: String,
    pub new_id: bool,
    pub handed_back: Vec<HandedBack>,
    pub planned_not_kept: Vec<NotKept>,
    pub branches_ahead: Vec<String>,
    pub refs_set_aside: Vec<RefSetAside>,
    pub set_aside: Option<PathBuf>,
}

impl Render for Restored {
    fn human(&self) -> String {
        let mut lines = vec![
            format!(
                "restored {} into {} from {}",
                self.factory,
                self.state_dir.display(),
                self.backup.display()
            ),
            format!(
                "the backup is {} old, made at {}: what the factory did after that is not in it",
                age_in_words(self.age_seconds),
                crate::up::local_time(self.made_at)
            ),
        ];
        if !self.handed_back.is_empty() {
            lines.push(String::from(
                "in flight at the time, and handed back with the attempt not counted:",
            ));
        }
        for unit in &self.handed_back {
            lines.push(format!(
                "  unit {} {:?}: was {}, is {} now",
                unit.unit, unit.title, unit.was, unit.now
            ));
        }
        if !self.planned_not_kept.is_empty() {
            lines.push(String::from(
                "planned commands that will not run (plan them again with at):",
            ));
        }
        for planned in &self.planned_not_kept {
            lines.push(format!(
                "  {} at {}",
                lane::shell_join(&planned.words),
                crate::up::local_time(planned.at)
            ));
        }
        for branch in &self.branches_ahead {
            lines.push(format!(
                "{branch} here holds more than the backup's, and stays as it is"
            ));
        }
        for aside in &self.refs_set_aside {
            lines.push(format!(
                "what {} was here is kept as {}",
                aside.name, aside.kept_as
            ));
        }
        if let Some(aside) = &self.set_aside {
            lines.push(format!(
                "what the state directory held is set aside in {}: start again any session opened here before, since its tools still read that one",
                aside.display()
            ));
        }
        lines.push(String::from(
            "the original must not run on: both would work the same units and push to the same branches, and this command stops no factory on another machine. Run down where the original runs, then up here",
        ));
        lines.join("\n")
    }
}

fn age_in_words(seconds: i64) -> String {
    let age = SignedDuration::from_secs(seconds.max(0));
    let rounded = if seconds < 60 {
        age
    } else {
        age.round(Unit::Minute).unwrap_or(age)
    };
    format!("{rounded:#}")
}

pub struct Restore<'a> {
    pub factory: &'a str,
    pub os: &'a dyn Os,
    pub backup: &'a Path,
    pub state_dir: &'a Path,
    pub root: &'a Path,
    pub replace: bool,
    pub moved: bool,
}

struct OneAtATime(File);

impl Drop for OneAtATime {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

struct Replaced {
    store: Uuid,
    planned: Vec<i64>,
}

pub struct Prepared {
    _one_at_a_time: OneAtATime,
    staging: tempfile::TempDir,
    about: About,
    replaced: Option<Replaced>,
}

impl Prepared {
    pub fn dir(&self) -> &Path {
        self.staging.path()
    }
}

pub struct Settled {
    at: Timestamp,
    store: Uuid,
    handed_back: Vec<HandedBack>,
    planned_not_kept: Vec<NotKept>,
    refs: RefsMoved,
}

#[derive(Default)]
struct RefsMoved {
    ahead: Vec<String>,
    set_aside: Vec<RefSetAside>,
}

impl Restore<'_> {
    pub fn prepare(&self, now: Timestamp) -> anyhow::Result<Prepared> {
        let about = self.about()?;
        let live = self.state_dir.join(DATABASE_FILE);
        anyhow::ensure!(
            self.replace || !live.exists(),
            "restored nothing: {} holds a state already. Add --replace to set it aside whole and put the backup in its place",
            self.state_dir.display()
        );
        self.refuse_beside_the_original(&about)?;
        crate::logging::create_state_dir(self.state_dir)?;
        let one_at_a_time = self.lock()?;
        remove_if_there(&self.state_dir.join(STAGING))?;
        let staging = tempfile::Builder::new()
            .prefix(STAGING)
            .rand_bytes(0)
            .tempdir_in(self.state_dir)?;
        let replaced = if live.exists() {
            Some(self.look_at_the_state_here(&live, staging.path(), now)?)
        } else {
            None
        };
        store::copy_to(&self.backup.join(LOG_FILE), &staging.path().join(LOG_FILE))
            .context("restored nothing: cannot copy the log of the backup")?;
        crate::backup::copy_pictures(self.backup, staging.path())
            .context("restored nothing: cannot copy the pictures of the backup")?;
        Ok(Prepared {
            _one_at_a_time: one_at_a_time,
            staging,
            about,
            replaced,
        })
    }

    fn about(&self) -> anyhow::Result<About> {
        let path = self.backup.join(ABOUT_FILE);
        let read = fs::read(&path).with_context(|| {
            format!(
                "restored nothing: cannot read {}. Name one of the folders that backup made, not the folder they are in",
                path.display()
            )
        })?;
        let about: About = serde_json::from_slice(&read)
            .with_context(|| format!("restored nothing: {} is not whole", path.display()))?;
        anyhow::ensure!(
            about.factory == self.factory,
            "restored nothing: this is a backup of {}, and this is {}: run restore with that factory's command, in its checkout",
            about.factory,
            self.factory
        );
        let state = self.backup.join(DATABASE_FILE);
        let found = store::identify(&state)
            .with_context(|| format!("restored nothing: cannot read {}", state.display()))?;
        anyhow::ensure!(
            found.id.to_string() == about.store && found.schema == about.schema,
            "restored nothing: {} and {ABOUT_FILE} beside it are not of one backup",
            state.display()
        );
        Ok(about)
    }

    fn refuse_beside_the_original(&self, about: &About) -> anyhow::Result<()> {
        if self.moved {
            return Ok(());
        }
        let keeper = crate::up::keeper_of(about.store.parse()?)?;
        anyhow::ensure!(
            !matches!(
                self.os.observe(&keeper),
                Observed::Starting | Observed::Running { .. }
            ),
            "restored nothing: the factory this backup was made of runs on this account ({keeper}). Run down where it runs, or add --moved to give the copy an id of its own"
        );
        Ok(())
    }

    fn lock(&self) -> anyhow::Result<OneAtATime> {
        let path = self.state_dir.join(LOCK_FILE);
        let file =
            File::create(&path).with_context(|| format!("cannot open {}", path.display()))?;
        match file.try_lock() {
            Ok(()) => Ok(OneAtATime(file)),
            Err(TryLockError::WouldBlock) => anyhow::bail!(
                "restored nothing: another restore into {} is running",
                self.state_dir.display()
            ),
            Err(TryLockError::Error(error)) => {
                Err(error).with_context(|| format!("cannot lock {}", path.display()))
            }
        }
    }

    fn look_at_the_state_here(
        &self,
        live: &Path,
        staging: &Path,
        now: Timestamp,
    ) -> anyhow::Result<Replaced> {
        let copy = staging.join(LOOKED_AT);
        let mut here = Store::read_a_copy(live, &copy).with_context(|| {
            format!(
                "restored nothing: the state here cannot be read, so whether a run is open in it cannot be told. If nothing of this factory runs here, move {} away yourself and run this again without --replace",
                self.state_dir.display()
            )
        })?;
        let in_the_way = lane::Clean {
            store: &mut here,
            os: self.os,
            state_dir: self.state_dir,
            root: self.root,
            git_limit: GIT_LIMIT,
            max_attempts: 1,
            cache: false,
        }
        .in_the_way(now)?;
        if !in_the_way.is_empty() {
            let listed: Vec<String> = in_the_way.iter().map(ToString::to_string).collect();
            anyhow::bail!(
                "restored nothing: the state here is in use: {}",
                listed.join("; ")
            );
        }
        let planned = PlannedCommands::new(&mut here)
            .all()?
            .into_iter()
            .filter(|command| !command.state.has_ended())
            .map(|command| command.id)
            .collect();
        let store = here.id();
        drop(here);
        for left in with_what_is_written_beside(&copy) {
            if left.exists() {
                fs::remove_file(left)?;
            }
        }
        Ok(Replaced { store, planned })
    }

    pub fn settle(&self, prepared: &Prepared, now: Timestamp) -> anyhow::Result<Settled> {
        let about = &prepared.about;
        let copy = prepared.dir().join(DATABASE_FILE);
        let ids = NewIds {
            store: self.moved.then(|| crate::uuid_v7(now)),
            sessions_from: crate::uuid_v7(now),
        };
        store::restore_copy(
            &self.backup.join(DATABASE_FILE),
            &copy,
            &self.moved_folders(about)?,
            ids,
        )
        .context("restored nothing: cannot copy the state of the backup")?;
        let mut store = open_store_being_restored(prepared.dir(), now)?;
        let note = format!(
            "restored from the backup made at {}: what ran then does not go on",
            crate::up::local_time(about.made_at)
        );
        let handed_back = tracker::settle_restored(&mut store, &note, now)?;
        Jobs::new(&mut store, self.os).end_unseen(&note, now)?;
        cache::forget_every_entry(&mut store, RESTORE_ACTOR, &note, now)?;
        let planned_not_kept = cancel_planned(&mut store, &note, now)?;
        let restored = store.id();
        store::write_back(&copy)?;
        drop(store);

        let refs = self.move_refs(about, now)?;
        self.remove_timers(prepared, &planned_not_kept)?;
        tracing::info!(
            name: "restore.settled",
            backup = %self.backup.display(),
            made_at = %about.made_at,
            handed_back = handed_back.len(),
            refs_set_aside = refs.set_aside.len(),
            "restore.settled"
        );
        Ok(Settled {
            at: now,
            store: restored,
            handed_back,
            planned_not_kept,
            refs,
        })
    }

    fn moved_folders(&self, about: &About) -> anyhow::Result<Vec<MovedFolder>> {
        let folders = about.folders.as_ref().with_context(|| {
            format!(
                "restored nothing: the wf that made this backup did not write down where the factory was. Add it to {}, with the folders of the original: \"folders\": {{\"checkout\": [\"/path/of/the/checkout\"], \"state_dir\": [\"/path/of/the/checkout/.wf\"]}}",
                self.backup.join(ABOUT_FILE).display()
            )
        })?;
        let to = |from: &[PathBuf], to: &Path| -> Vec<MovedFolder> {
            from.iter()
                .map(|from| MovedFolder {
                    from: from.clone(),
                    to: to.to_path_buf(),
                })
                .collect()
        };
        let mut moved = to(&folders.state_dir, self.state_dir);
        moved.extend(to(&folders.checkout, self.root));
        Ok(moved)
    }

    fn move_refs(&self, about: &About, now: Timestamp) -> anyhow::Result<RefsMoved> {
        let git = Git::limited_to(GIT_LIMIT);
        if !about.refs.is_empty() {
            let bundle = self.backup.join(BUNDLE_FILE);
            git.run(
                self.root,
                &["bundle", "unbundle", &bundle.to_string_lossy()],
            )
            .context("restored nothing: cannot read the commits of the backup")?;
        }
        let here = refs_in(self.root, &git)?;
        let (moved, changes) = self.changes_of_refs(&git, &here, &about.refs, now)?;
        if !changes.is_empty() {
            git.bytes(
                self.root,
                &["update-ref", "--stdin"],
                Some(one_a_line(changes).as_bytes()),
            )
            .context("restored nothing: cannot move the branches here to the backup's")?;
        }
        Ok(moved)
    }

    fn changes_of_refs(
        &self,
        git: &Git<'_>,
        here: &Refs,
        backed_up: &Refs,
        now: Timestamp,
    ) -> anyhow::Result<(RefsMoved, Vec<String>)> {
        let checked_out = self.checked_out_elsewhere(git)?;
        let mut moved = RefsMoved::default();
        let mut changes = Vec::new();
        let mut set_aside = |name: &str, commit: &str, changes: &mut Vec<String>| {
            let kept_as = format!(
                "{REFS_SET_ASIDE}/{}/{}",
                folder_time(now),
                name.strip_prefix(REFS).unwrap_or(name)
            );
            changes.push(format!("create {kept_as} {commit}"));
            moved.set_aside.push(RefSetAside {
                name: name.to_owned(),
                kept_as,
            });
        };
        for (name, commit) in backed_up {
            let Some(stands) = here.get(name) else {
                changes.push(format!("create {name} {commit}"));
                continue;
            };
            if stands == commit {
                continue;
            }
            if name.starts_with(BRANCHES) {
                let holds = git.ran(self.root, &["merge-base", "--is-ancestor", commit, stands])?;
                if holds.code == Some(0) {
                    moved.ahead.push(name.replacen(BRANCHES, "", 1));
                    continue;
                }
                if let Some(tree) = checked_out.get(name) {
                    anyhow::bail!(
                        "restored nothing: {name} has to move to the backup's commit, and {} has it checked out: check out something else there and run this again",
                        tree.display()
                    );
                }
            }
            set_aside(name, stands, &mut changes);
            changes.push(format!("update {name} {commit} {stands}"));
        }
        for (name, stands) in here {
            if name.starts_with(WF_REFS) && !backed_up.contains_key(name) {
                set_aside(name, stands, &mut changes);
                changes.push(format!("delete {name} {stands}"));
            }
        }
        Ok((moved, changes))
    }

    fn checked_out_elsewhere(&self, git: &Git<'_>) -> anyhow::Result<BTreeMap<String, PathBuf>> {
        let of_the_state = self.state_dir.canonicalize()?;
        let listed = git.run(self.root, &["worktree", "list", "--porcelain"])?;
        let mut found = BTreeMap::new();
        let mut tree = PathBuf::new();
        for line in listed.lines() {
            if let Some(path) = line.strip_prefix("worktree ") {
                tree = PathBuf::from(path);
            } else if let Some(branch) = line.strip_prefix("branch ")
                && !tree.starts_with(&of_the_state)
            {
                found.insert(branch.to_owned(), tree.clone());
            }
        }
        Ok(found)
    }

    fn remove_timers(&self, prepared: &Prepared, planned: &[NotKept]) -> anyhow::Result<()> {
        let mut timers = Vec::new();
        if let Some(replaced) = &prepared.replaced {
            timers.extend(replaced.planned.iter().map(|id| (replaced.store, *id)));
        }
        if !self.moved {
            let original: Uuid = prepared.about.store.parse()?;
            timers.extend(planned.iter().map(|planned| (original, planned.id)));
        }
        for (store, id) in timers {
            let name = crate::up::planned_command_of(store, id)?;
            if let Err(error) = self.os.remove_timer(&name) {
                tracing::warn!(name: "restore.timer_left", timer = %name, why = %error, "restore.timer_left: it finds its command ended and runs nothing");
            }
        }
        Ok(())
    }

    pub fn place(&self, prepared: Prepared, settled: Settled) -> anyhow::Result<Restored> {
        let live = self.state_dir.join(DATABASE_FILE);
        if live.exists() {
            let opened_since = store::find(&live)?.run;
            anyhow::ensure!(
                opened_since.is_none(),
                "restored nothing: a run was opened here meanwhile: run down, then this again"
            );
            let _ = store::write_back(&live);
            let log = self.state_dir.join(LOG_FILE);
            if log.exists() {
                let _ = logdb::write_back(&log);
            }
        }
        let set_aside = self.set_aside_what_is_here(settled.at)?;
        move_all(prepared.dir(), self.state_dir, &[])?;
        File::open(self.state_dir)?.sync_all()?;
        let _ = Git::limited_to(GIT_LIMIT).run(self.root, &["worktree", "prune"]);
        let about = &prepared.about;
        Ok(Restored {
            factory: about.factory.clone(),
            backup: self.backup.to_path_buf(),
            made_at: about.made_at,
            age_seconds: settled.at.duration_since(about.made_at).as_secs(),
            state_dir: self.state_dir.to_path_buf(),
            store: settled.store.to_string(),
            new_id: self.moved,
            handed_back: settled.handed_back,
            planned_not_kept: settled.planned_not_kept,
            branches_ahead: settled.refs.ahead,
            refs_set_aside: settled.refs.set_aside,
            set_aside,
        })
    }

    fn set_aside_what_is_here(&self, now: Timestamp) -> anyhow::Result<Option<PathBuf>> {
        const STAYS: &[&str] = &[STAGING, LOCK_FILE, SET_ASIDE_DIR, IGNORE_FILE];
        let folder = self.state_dir.join(SET_ASIDE_DIR);
        let going = folder.join(BEING_SET_ASIDE);
        let here = names_in(self.state_dir, STAYS)?;
        if going.exists() && here.iter().any(|name| going.join(name).exists()) {
            fs::rename(
                &going,
                folder.join(format!("{}{CUT_OFF}", folder_time(now))),
            )?;
        }
        if here.is_empty() && !going.exists() {
            return Ok(None);
        }
        fs::create_dir_all(&going)?;
        move_all(self.state_dir, &going, STAYS)?;
        let aside = folder.join(folder_time(now));
        fs::rename(&going, &aside)
            .with_context(|| format!("cannot set the state here aside as {}", aside.display()))?;
        Ok(Some(aside))
    }
}

fn cancel_planned(store: &mut Store, note: &str, now: Timestamp) -> anyhow::Result<Vec<NotKept>> {
    let acting = Acting::new(OWNER_ACTOR, note)?;
    let mut commands = PlannedCommands::new(store).acting(&acting);
    let mut not_kept = Vec::new();
    for command in commands.all()? {
        match command.state {
            State::Planned => {
                commands.cancel(command.id, now)?;
            }
            State::Running => {
                commands.end(command.id, Event::CutOff, note, now)?;
            }
            _ => continue,
        }
        not_kept.push(NotKept {
            id: command.id,
            at: command.at,
            words: command.words,
        });
    }
    Ok(not_kept)
}

fn folder_time(at: Timestamp) -> String {
    at.strftime("%Y-%m-%dT%H%M%S%.3fZ").to_string()
}

fn with_what_is_written_beside(database: &Path) -> Vec<PathBuf> {
    std::iter::once("")
        .chain(WRITTEN_BESIDE)
        .map(|suffix| {
            let mut name = database.as_os_str().to_owned();
            name.push(suffix);
            PathBuf::from(name)
        })
        .collect()
}

fn names_in(dir: &Path, but: &[&str]) -> anyhow::Result<Vec<std::ffi::OsString>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        if !but.iter().any(|stays| name == *stays) {
            names.push(name);
        }
    }
    names.sort_by_key(|name| {
        let name = name.to_string_lossy();
        (name.starts_with(DATABASE_FILE), name.into_owned())
    });
    Ok(names)
}

fn move_all(from: &Path, to: &Path, but: &[&str]) -> anyhow::Result<()> {
    for name in names_in(from, but)? {
        let (was, becomes) = (from.join(&name), to.join(&name));
        fs::rename(&was, &becomes).with_context(|| {
            format!(
                "cannot move {} to {}: run restore again once that works, and it goes on from here",
                was.display(),
                becomes.display()
            )
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;

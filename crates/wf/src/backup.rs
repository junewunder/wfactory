use std::collections::BTreeMap;
use std::fs::{self, File, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use jiff::Timestamp;
use jobs::bytes_in_words;
use lane::Git;
use machines::unit::State;
use os::Os;
use serde::{Deserialize, Serialize};
use store::Store;
use tracker::Tracker;

use crate::commands::DATABASE_FILE;
use crate::logging::LOG_FILE;
use crate::output::Render;

pub const BACKUP_FUNCTION: &str = "backup";
pub const ABOUT_FILE: &str = "backup.json";
pub const BUNDLE_FILE: &str = "git.bundle";
const LOCK_FILE: &str = "backup.lock";
const SCRATCH: &str = "scratch";
pub const WF_REFS: &str = "refs/wf/";
pub const KEPT_REFS: &str = "refs/wf/kept/";
pub const BRANCHES: &str = "refs/heads/";
const MARGIN: u64 = 10;
pub const GIT_LIMIT: Duration = Duration::from_secs(60 * 60);
const LEFT_OUT: [&str; 3] = [
    "work trees, with any work in them that is not committed",
    "job output",
    "the build cache",
];

pub type Refs = BTreeMap<String, String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MadeBy {
    Command,
    Schedule,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folders {
    pub checkout: Vec<PathBuf>,
    pub state_dir: Vec<PathBuf>,
}

impl Folders {
    pub fn of(checkout: &Path, state_dir: &Path) -> anyhow::Result<Folders> {
        Ok(Folders {
            checkout: spellings(checkout)?,
            state_dir: spellings(state_dir)?,
        })
    }
}

fn spellings(folder: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let as_named = std::path::absolute(folder)?;
    let resolved = folder
        .canonicalize()
        .with_context(|| format!("cannot resolve {}", folder.display()))?;
    let mut all = vec![as_named];
    if !all.contains(&resolved) {
        all.push(resolved);
    }
    Ok(all)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct About {
    pub factory: String,
    pub store: String,
    pub schema: i64,
    pub wf_revision: String,
    pub made_at: Timestamp,
    pub made_by: MadeBy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folders: Option<Folders>,
    pub refs: Refs,
}

#[derive(Debug, Serialize)]
pub struct Made {
    pub path: PathBuf,
    pub bytes: u64,
    pub left_out: [&'static str; 3],
    pub backup: About,
}

impl Render for Made {
    fn human(&self) -> String {
        let of_wf = self
            .backup
            .refs
            .keys()
            .filter(|name| name.starts_with(WF_REFS))
            .count();
        let branches = self.backup.refs.len() - of_wf;
        let git = if self.backup.refs.is_empty() {
            String::from("no commits, since no unit has a branch and wf keeps no ref")
        } else {
            format!("{BUNDLE_FILE} with {branches} branches of units and {of_wf} refs of wf")
        };
        format!(
            "backed up {} to {} ({})\nit holds {DATABASE_FILE}, {LOG_FILE} and {git}\nleft out: {}\n",
            self.backup.factory,
            self.path.display(),
            bytes_in_words(self.bytes),
            self.left_out.join("; ")
        )
    }
}

struct OneAtATime {
    file: File,
}

impl Drop for OneAtATime {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

pub struct Backup<'a> {
    pub factory: &'a str,
    pub os: &'a dyn Os,
    pub state_dir: &'a Path,
    pub root: &'a Path,
    pub into: &'a Path,
}

impl Backup<'_> {
    pub fn make(&self, now: Timestamp) -> anyhow::Result<Made> {
        let _one_at_a_time = self.lock()?;
        self.make_locked(now, MadeBy::Command)
    }

    pub fn make_and_keep(&self, keep: u32, now: Timestamp) -> anyhow::Result<Made> {
        let _one_at_a_time = self.lock()?;
        let made = self.make_locked(now, MadeBy::Schedule)?;
        self.remove_older(&made, keep).with_context(|| {
            format!(
                "{} is complete, but an older backup could not be removed",
                made.path.display()
            )
        })?;
        Ok(made)
    }

    fn lock(&self) -> anyhow::Result<OneAtATime> {
        let path = self.state_dir.join(LOCK_FILE);
        let file =
            File::create(&path).with_context(|| format!("cannot open {}", path.display()))?;
        match file.try_lock() {
            Ok(()) => Ok(OneAtATime { file }),
            Err(TryLockError::WouldBlock) => anyhow::bail!(
                "another backup of this factory is being made: run this again once it is done"
            ),
            Err(TryLockError::Error(error)) => {
                Err(error).with_context(|| format!("cannot lock {}", path.display()))
            }
        }
    }

    fn make_locked(&self, now: Timestamp, made_by: MadeBy) -> anyhow::Result<Made> {
        let state = self.state_dir.join(DATABASE_FILE);
        anyhow::ensure!(
            state.exists(),
            "nothing to back up: {} holds no {DATABASE_FILE}",
            self.state_dir.display()
        );
        let git = Git::limited_to(GIT_LIMIT);
        self.refuse_a_shallow_clone(&git)?;
        let found = store::identify(&state)?;
        let store = found.id.to_string();
        for left in [partial_name(&store), leaving_name(&store)] {
            remove_if_there(&self.into.join(left))?;
        }
        let refs_before = self.refs(&git)?;
        self.refuse_without_room(self.needed(&git, found.schema, &refs_before)?)?;
        self.make_the_folder()?;

        let partial = tempfile::Builder::new()
            .prefix(&partial_name(&store))
            .rand_bytes(0)
            .tempdir_in(self.into)?;
        let scratch = partial.path().join(SCRATCH);
        fs::create_dir(&scratch)?;
        let state_copy = partial.path().join(DATABASE_FILE);
        store::copy_to(&state, &state_copy).context("cannot copy the state")?;
        copy_pictures(self.state_dir, partial.path())?;
        let copied = store::identify(&state_copy)?;
        let mut refs = refs_before;
        refs.extend(self.refs(&git)?);
        let refs = refs_kept(&state_copy, copied.schema, &scratch, refs)?;
        store::copy_to(
            &self.state_dir.join(LOG_FILE),
            &partial.path().join(LOG_FILE),
        )
        .context("cannot copy the log")?;
        self.bundle(&git, &scratch, &refs, &partial.path().join(BUNDLE_FILE))?;
        fs::remove_dir_all(&scratch)?;

        let about = About {
            factory: self.factory.to_owned(),
            store: copied.id.to_string(),
            schema: copied.schema,
            wf_revision: store::wfactory_rev().to_owned(),
            made_at: now,
            made_by,
            folders: Some(Folders::of(self.root, self.state_dir)?),
            refs,
        };
        fs::write(
            partial.path().join(ABOUT_FILE),
            serde_json::to_string_pretty(&about)? + "\n",
        )?;
        let bytes = synced_bytes(partial.path())?;
        let path = self.into.join(folder_name(self.factory, now));
        anyhow::ensure!(
            !path.exists(),
            "{} is there already: run this again",
            path.display()
        );
        fs::rename(partial.path(), &path)?;
        let _ = partial.keep();
        File::open(self.into)?.sync_all()?;
        tracing::info!(name: "backup.made", path = %path.display(), bytes, refs = about.refs.len(), "backup.made");
        Ok(Made {
            path,
            bytes,
            left_out: LEFT_OUT,
            backup: about,
        })
    }

    fn refuse_a_shallow_clone(&self, git: &Git<'_>) -> anyhow::Result<()> {
        let shallow = git.run(self.root, &["rev-parse", "--is-shallow-repository"])?;
        anyhow::ensure!(
            shallow != "true",
            "{} is a shallow clone, so a bundle of its branches could not be read back: run git fetch --unshallow there first",
            self.root.display()
        );
        Ok(())
    }

    fn refs(&self, git: &Git<'_>) -> anyhow::Result<Refs> {
        refs_in(self.root, git)
    }

    fn needed(&self, git: &Git<'_>, schema: i64, refs: &Refs) -> anyhow::Result<u64> {
        let state = database_bytes(&self.state_dir.join(DATABASE_FILE))?;
        let moved_copy = if schema == store::SCHEMA_VERSION {
            0
        } else {
            state
        };
        let commits = one_a_line(refs.values());
        let bundle = if commits.is_empty() {
            0
        } else {
            let printed = git.bytes(
                self.root,
                &["rev-list", "--disk-usage", "--objects", "--stdin"],
                Some(commits.as_bytes()),
            )?;
            String::from_utf8_lossy(&printed)
                .trim()
                .parse::<u64>()
                .context("git did not say how large the units' commits are")?
        };
        let mut pictures = 0;
        for picture in kept_pictures(self.state_dir)? {
            pictures += picture.metadata()?.len();
        }
        let copies = pictures
            + state
            + moved_copy
            + database_bytes(&self.state_dir.join(LOG_FILE))?
            + bundle;
        Ok(copies + copies / MARGIN)
    }

    fn refuse_without_room(&self, needed: u64) -> anyhow::Result<()> {
        let on_disk = if self.into.exists() {
            self.into
        } else {
            self.parent()?
        };
        let disk = self.os.disk(on_disk).map_err(anyhow::Error::msg)?;
        anyhow::ensure!(
            disk.free >= needed,
            "backed up nothing: the copy needs {} ({needed} bytes) and {} has {} ({} bytes) free: free some space, or name a folder on another disk",
            bytes_in_words(needed),
            self.into.display(),
            bytes_in_words(disk.free),
            disk.free
        );
        Ok(())
    }

    fn parent(&self) -> anyhow::Result<&Path> {
        self.into
            .parent()
            .filter(|parent| parent.is_dir())
            .with_context(|| {
                format!(
                    "neither {} nor the folder it would be in exists: if it is on a disk that is not mounted, mount it, or else make the folder",
                    self.into.display()
                )
            })
    }

    fn make_the_folder(&self) -> anyhow::Result<()> {
        if self.into.is_dir() {
            return Ok(());
        }
        fs::create_dir(self.into)
            .with_context(|| format!("cannot make {}", self.into.display()))?;
        File::open(self.parent()?)?.sync_all()?;
        Ok(())
    }

    fn bundle(
        &self,
        git: &Git<'_>,
        scratch: &Path,
        refs: &Refs,
        bundle: &Path,
    ) -> anyhow::Result<()> {
        if refs.is_empty() {
            return Ok(());
        }
        let objects = git.run(
            self.root,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "objects",
            ],
        )?;
        let format = git.run(self.root, &["rev-parse", "--show-object-format"])?;
        let format = format!("--object-format={format}");
        git.run(
            scratch,
            &["init", "-q", "--bare", "--template=", &format, "."],
        )?;
        let info = scratch.join("objects/info");
        fs::create_dir_all(&info)?;
        fs::write(info.join("alternates"), format!("{objects}\n"))?;
        let created = one_a_line(
            refs.iter()
                .map(|(name, commit)| format!("create {name} {commit}")),
        );
        git.bytes(
            scratch,
            &["update-ref", "--stdin"],
            Some(created.as_bytes()),
        )?;
        git.run(
            scratch,
            &[
                "bundle",
                "create",
                "-q",
                &std::path::absolute(bundle)?.to_string_lossy(),
                "--all",
            ],
        )?;
        Ok(())
    }

    fn remove_older(&self, made: &Made, keep: u32) -> anyhow::Result<()> {
        let mut older = Vec::new();
        for entry in fs::read_dir(self.into)? {
            let path = entry?.path();
            if path == made.path || is_hidden(&path) {
                continue;
            }
            let of_this_schedule = about(&path).filter(|about| {
                about.store == made.backup.store && about.made_by == MadeBy::Schedule
            });
            if let Some(about) = of_this_schedule {
                older.push((about.made_at, path));
            }
        }
        older.sort();
        let stay = usize::try_from(keep.saturating_sub(1))?;
        let go = older.len().saturating_sub(stay);
        let leaving = self.into.join(leaving_name(&made.backup.store));
        for (_, path) in older.drain(..go) {
            fs::rename(&path, &leaving)?;
            fs::remove_dir_all(&leaving)?;
            tracing::info!(name: "backup.removed", path = %path.display(), "backup.removed");
        }
        Ok(())
    }
}

pub fn refs_in(root: &Path, git: &Git<'_>) -> anyhow::Result<Refs> {
    let of_units = format!("{BRANCHES}{}", tracker::BRANCH_PREFIX);
    let listed = git.run(
        root,
        &[
            "for-each-ref",
            "--format=%(objectname) %(refname)",
            &of_units,
            WF_REFS,
        ],
    )?;
    Ok(listed
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(commit, name)| (name.to_owned(), commit.to_owned()))
        .collect())
}

fn refs_kept(state_copy: &Path, schema: i64, scratch: &Path, refs: Refs) -> anyhow::Result<Refs> {
    let units = if schema == store::SCHEMA_VERSION {
        Store::open_to_read(state_copy)?
    } else {
        Store::read_a_copy(state_copy, &scratch.join("units.db"))?
    };
    kept_for_units(units, refs)
}

fn kept_for_units(mut store: Store, refs: Refs) -> anyhow::Result<Refs> {
    let owners = tracker::branch_owners(store.sql()?)?;
    let units: BTreeMap<_, _> = Tracker::new(&mut store)
        .list(None)?
        .into_iter()
        .map(|unit| (unit.id, unit.state))
        .collect();
    let mut kept = Refs::new();
    for (name, commit) in refs {
        let stays = match name.strip_prefix(BRANCHES) {
            None => true,
            Some(branch) => match owners.get(branch) {
                None => false,
                Some(owner) => {
                    units.get(owner) != Some(&State::Done)
                        || tracker::landed_commit(store.sql()?, *owner)?.is_none()
                }
            },
        };
        if stays {
            kept.insert(name, commit);
        }
    }
    Ok(kept)
}

pub fn one_a_line(lines: impl IntoIterator<Item = impl AsRef<str>>) -> String {
    lines
        .into_iter()
        .flat_map(|line| [line.as_ref().to_owned(), String::from("\n")])
        .collect()
}

fn partial_name(store: &str) -> String {
    format!(".{store}.partial")
}

fn leaving_name(store: &str) -> String {
    format!(".{store}.leaving")
}

fn folder_name(factory: &str, made_at: Timestamp) -> String {
    let plain: String = factory
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect();
    format!("{plain}-{}", made_at.strftime("%Y-%m-%dT%H%M%S%.3fZ"))
}

fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with('.'))
}

fn about(folder: &Path) -> Option<About> {
    serde_json::from_slice(&fs::read(folder.join(ABOUT_FILE)).ok()?).ok()
}

pub fn remove_if_there(dir: &Path) -> anyhow::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error).with_context(|| {
            format!(
                "cannot remove {}, which an earlier command left",
                dir.display()
            )
        }),
        _ => Ok(()),
    }
}

fn database_bytes(database: &Path) -> anyhow::Result<u64> {
    let mut write_ahead = database.as_os_str().to_owned();
    write_ahead.push("-wal");
    let main = fs::metadata(database)
        .with_context(|| format!("cannot read {}", database.display()))?
        .len();
    Ok(main + fs::metadata(PathBuf::from(write_ahead)).map_or(0, |file| file.len()))
}

fn kept_pictures(state: &Path) -> anyhow::Result<Vec<fs::DirEntry>> {
    let folder = state.join(lane::PICTURES_DIR);
    match folder.symlink_metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        metadata => anyhow::ensure!(
            metadata?.is_dir(),
            "expected a picture directory at {}",
            folder.display()
        ),
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry.path().extension().is_some_and(|ext| ext == "partial") {
            continue;
        }
        anyhow::ensure!(
            entry.file_type()?.is_file(),
            "expected a regular picture file at {}",
            entry.path().display()
        );
        files.push(entry);
    }
    Ok(files)
}

pub(crate) fn copy_pictures(from: &Path, into: &Path) -> anyhow::Result<()> {
    let files = kept_pictures(from)?;
    if files.is_empty() {
        return Ok(());
    }
    let folder = into.join(lane::PICTURES_DIR);
    fs::create_dir(&folder)?;
    for entry in files {
        let path = entry.path();
        fs::copy(&path, folder.join(entry.file_name()))
            .with_context(|| format!("cannot copy picture {}", path.display()))?;
    }
    Ok(())
}

fn synced_bytes(folder: &Path) -> anyhow::Result<u64> {
    let mut bytes = 0;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            bytes += synced_bytes(&entry.path())?;
            continue;
        }
        let file = File::open(entry.path())?;
        file.sync_all()?;
        bytes += file.metadata()?.len();
    }
    File::open(folder)?.sync_all()?;
    Ok(bytes)
}

#[cfg(test)]
mod tests;

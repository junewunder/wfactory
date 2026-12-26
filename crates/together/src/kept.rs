use std::fs::{DirBuilder, File};
use std::io::ErrorKind;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::on_disk::{changed_at, look_at};

pub const DIR: &str = "together";
const KEPT: &str = ".json";
const LOCK: &str = "lock";
const LOCK_OF_MOVES: &str = "move-out.lock";
const OWNER_ONLY: u32 = 0o700;

#[derive(Clone)]
pub struct Folder {
    state_dir: PathBuf,
    dir: PathBuf,
}

pub struct Locked<'folder> {
    folder: &'folder Folder,
    _until_dropped: File,
}

impl Folder {
    pub fn of(state_dir: &Path) -> Folder {
        Folder {
            state_dir: state_dir.to_path_buf(),
            dir: state_dir.join(DIR),
        }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn open_lock(&self, name: &str) -> anyhow::Result<File> {
        make(&self.dir)?;
        let path = self.dir.join(name);
        File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("cannot open {}", path.display()))
    }

    pub fn lock_moves(&self) -> anyhow::Result<File> {
        let lock = self.open_lock(LOCK_OF_MOVES)?;
        lock.try_lock()
            .context("another sessions move-out runs here: run this again once it has ended")?;
        Ok(lock)
    }

    pub fn lock(&self) -> anyhow::Result<Locked<'_>> {
        let lock = self.open_lock(LOCK)?;
        lock.lock()
            .with_context(|| format!("cannot lock {}", self.dir.join(LOCK).display()))?;
        Ok(Locked {
            folder: self,
            _until_dropped: lock,
        })
    }

    pub fn read<T: DeserializeOwned>(&self, name: &str) -> anyhow::Result<Option<T>> {
        let path = self.path(name);
        let unread = || format!("cannot read {}", path.display());
        match std::fs::read(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            read => serde_json::from_slice(&read.with_context(unread)?)
                .map(Some)
                .with_context(unread),
        }
    }

    pub fn read_all<T: DeserializeOwned>(&self, folder: &str) -> anyhow::Result<Vec<T>> {
        self.read_all_written_since(folder, i64::MIN)
    }

    pub fn read_all_written_since<T: DeserializeOwned>(
        &self,
        folder: &str,
        since: i64,
    ) -> anyhow::Result<Vec<T>> {
        let dir = self.path(folder);
        let unread = || format!("cannot list {}", dir.display());
        let entries = match dir.read_dir() {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries.with_context(unread)?,
        };
        let mut all = Vec::new();
        for entry in entries {
            let entry = entry.with_context(unread)?;
            let name = entry.file_name();
            let Some(name) = name.to_str().filter(|name| name.ends_with(KEPT)) else {
                continue;
            };
            if look_at(&entry.path())?.is_some_and(|there| changed_at(&there) >= since) {
                all.extend(self.read(&format!("{folder}/{name}"))?);
            }
        }
        Ok(all)
    }
}

impl Locked<'_> {
    pub fn read<T: DeserializeOwned>(&self, name: &str) -> anyhow::Result<Option<T>> {
        self.folder.read(name)
    }

    pub fn read_all<T: DeserializeOwned>(&self, folder: &str) -> anyhow::Result<Vec<T>> {
        self.folder.read_all(folder)
    }

    pub fn write(&self, name: &str, kept: &impl Serialize) -> anyhow::Result<()> {
        let path = self.folder.path(name);
        let dir = path.parent().unwrap_or(&self.folder.dir);
        make(dir)?;
        let partial = tempfile::NamedTempFile::new_in(dir)?;
        std::fs::write(partial.path(), serde_json::to_vec(kept)?)
            .with_context(|| format!("cannot write {}", partial.path().display()))?;
        partial
            .persist(&path)
            .with_context(|| format!("cannot write {}", path.display()))?;
        Ok(())
    }

    pub fn keeps_nothing_of(&self, session: &str) -> bool {
        lane::forgotten_on_request(&self.folder.state_dir, session).is_some()
    }

    pub fn is_a_units_tree(&self, tree: &Path) -> bool {
        self.folder.state_dir.canonicalize().is_ok_and(|state| {
            [lane::WORK_DIR, lane::LANDING_DIR, lane::BASE_DIR]
                .iter()
                .any(|trees| tree.starts_with(state.join(trees)))
        })
    }

    pub fn remove(&self, name: &str) -> anyhow::Result<bool> {
        let path = self.folder.path(name);
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            removed => {
                removed.with_context(|| format!("cannot remove {}", path.display()))?;
                Ok(true)
            }
        }
    }

    pub fn time_files_get_now(&self) -> anyhow::Result<i64> {
        let made = tempfile::tempfile_in(&self.folder.dir)
            .and_then(|file| file.metadata())
            .with_context(|| format!("cannot make a file in {}", self.folder.dir.display()))?;
        Ok(changed_at(&made))
    }
}

fn make(dir: &Path) -> anyhow::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(OWNER_ONLY)
        .create(dir)
        .with_context(|| format!("cannot create {}", dir.display()))
}

pub fn as_file_name(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' => char::from(byte).to_string(),
            other => format!("%{other:02x}"),
        })
        .collect()
}

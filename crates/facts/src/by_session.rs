use std::collections::BTreeMap;
use std::fs::{DirBuilder, File};
use std::io::{ErrorKind, Write};
use std::marker::PhantomData;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::kept::{Goes, Held};

const KEPT: &str = "json";
const OWNER_ONLY_FOLDER: u32 = 0o700;

pub trait OfASession: Serialize + DeserializeOwned {
    const FOLDER: &'static str;

    fn session(&self) -> &str;
    fn first(&self) -> Option<Timestamp>;
    fn last(&self) -> Option<Timestamp>;
}

pub struct Folder<T> {
    folder: PathBuf,
    _locked_folder: File,
    holds: PhantomData<T>,
}

impl<T: OfASession> Folder<T> {
    pub fn open(state_dir: &Path) -> anyhow::Result<Folder<T>> {
        let folder = state_dir.join(T::FOLDER);
        DirBuilder::new()
            .recursive(true)
            .mode(OWNER_ONLY_FOLDER)
            .create(&folder)
            .with_context(|| format!("cannot create {}", folder.display()))?;
        Folder::at(folder)
    }

    fn at(folder: PathBuf) -> anyhow::Result<Folder<T>> {
        let locked_folder = File::open(&folder)
            .and_then(|opened| opened.lock().map(|()| opened))
            .with_context(|| format!("cannot lock {}", folder.display()))?;
        Ok(Folder {
            folder,
            _locked_folder: locked_folder,
            holds: PhantomData,
        })
    }

    pub fn every(&self) -> anyhow::Result<BTreeMap<String, T>> {
        Ok(files_in(&self.folder)?
            .iter()
            .filter(|path| is_kept(path))
            .filter_map(|path| read::<T>(path))
            .map(|kept| (kept.session().to_owned(), kept))
            .collect())
    }

    pub fn keep(&self, kept: &T) -> anyhow::Result<()> {
        let path = self.path_of(kept.session());
        let unwritten = || format!("cannot write {}", path.display());
        let mut partial = tempfile::NamedTempFile::new_in(&self.folder).with_context(unwritten)?;
        partial
            .write_all(&serde_json::to_vec(kept)?)
            .with_context(unwritten)?;
        partial.persist(&path).with_context(unwritten)?;
        Ok(())
    }

    pub fn of(&self, session: &str) -> Option<T> {
        let path = self.path_of(session);
        path.exists().then(|| read(&path)).flatten()
    }

    fn path_of(&self, session: &str) -> PathBuf {
        self.folder.join(session).with_added_extension(KEPT)
    }
}

fn read<T: OfASession>(path: &Path) -> Option<T> {
    std::fs::read(path)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| {
            serde_json::from_slice(&bytes).map_err(|error| {
                anyhow::anyhow!("not in this build's form at column {}", error.column())
            })
        })
        .inspect_err(|error| {
            tracing::warn!(
                name: "kept_of_session.unread",
                path = %path.display(),
                error = format!("{error:#}"),
                "kept_of_session.unread"
            );
        })
        .ok()
}

fn is_kept(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == KEPT)
}

fn files_in(folder: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let unread = || format!("cannot list {}", folder.display());
    let entries = match folder.read_dir() {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.with_context(unread)?,
    };
    entries
        .map(|entry| Ok(entry.with_context(unread)?.path()))
        .collect()
}

pub fn count<T: OfASession>(state_dir: &Path) -> anyhow::Result<Vec<Held>> {
    let mut held = Vec::new();
    for path in files_in(&state_dir.join(T::FOLDER))? {
        if !is_kept(&path) {
            continue;
        }
        let session = path
            .file_stem()
            .map(|session| session.to_string_lossy().into_owned());
        let Some(of_file) = Held::of_file(&path, session.into_iter().collect(), None)? else {
            continue;
        };
        let (first, last) =
            read::<T>(&path).map_or((None, None), |kept| (kept.first(), kept.last()));
        held.push(Held {
            first: first.or(of_file.first),
            last: last.or(of_file.last),
            ..of_file
        });
    }
    Ok(held)
}

pub fn remove<T: OfASession>(state_dir: &Path, goes: &Goes<'_>) -> anyhow::Result<()> {
    let folder = state_dir.join(T::FOLDER);
    if !folder.try_exists()? {
        return Ok(());
    }
    let kept = Folder::<T>::at(folder)?;
    let left_by_a_killed_writer = files_in(&kept.folder)?
        .into_iter()
        .filter(|path| !is_kept(path));
    let going = count::<T>(state_dir)?
        .into_iter()
        .filter(goes)
        .filter_map(|held| held.whole_file);
    for path in left_by_a_killed_writer.chain(going) {
        std::fs::remove_file(&path).with_context(|| format!("cannot remove {}", path.display()))?;
    }
    Ok(())
}

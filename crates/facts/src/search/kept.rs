use std::collections::BTreeMap;
use std::fs::{DirBuilder, File};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use anyhow::Context;

use super::indexed::Indexed;
use crate::kept::{Goes, Held, Place};

const FOLDER: &str = "search-index";
const INDEXED: &str = "json";
const OWNER_ONLY_FOLDER: u32 = 0o700;

pub const SEARCH_INDEX: Place = Place {
    name: "search-index",
    path: FOLDER,
    holds: "what facts find looks in: what a person typed, the agent's last message of each turn, the names of the files each session changed and the subjects of its commits",
    typed_by_a_person: true,
    count,
    remove,
};

pub struct Index {
    folder: PathBuf,
    _locked_folder: File,
}

impl Index {
    pub fn open(state_dir: &Path) -> anyhow::Result<Index> {
        let folder = state_dir.join(FOLDER);
        DirBuilder::new()
            .recursive(true)
            .mode(OWNER_ONLY_FOLDER)
            .create(&folder)
            .with_context(|| format!("cannot create {}", folder.display()))?;
        Index::in_folder(folder)
    }

    fn in_folder(folder: PathBuf) -> anyhow::Result<Index> {
        let locked_folder = File::open(&folder)
            .and_then(|opened| opened.lock().map(|()| opened))
            .with_context(|| format!("cannot lock {}", folder.display()))?;
        Ok(Index {
            folder,
            _locked_folder: locked_folder,
        })
    }

    pub fn every(&self) -> anyhow::Result<BTreeMap<String, Indexed>> {
        Ok(files_in(&self.folder)?
            .iter()
            .filter(|path| is_indexed(path))
            .filter_map(|path| read(path))
            .map(|indexed| (indexed.session.clone(), indexed))
            .collect())
    }

    pub fn keep(&self, indexed: &Indexed) -> anyhow::Result<()> {
        let path = self
            .folder
            .join(&indexed.session)
            .with_added_extension(INDEXED);
        let unwritten = || format!("cannot write {}", path.display());
        let mut partial = tempfile::NamedTempFile::new_in(&self.folder).with_context(unwritten)?;
        partial
            .write_all(&serde_json::to_vec(indexed)?)
            .with_context(unwritten)?;
        partial.persist(&path).with_context(unwritten)?;
        Ok(())
    }
}

fn read(path: &Path) -> Option<Indexed> {
    std::fs::read(path)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| {
            serde_json::from_slice(&bytes).map_err(|error| {
                anyhow::anyhow!("not in this build's form at column {}", error.column())
            })
        })
        .inspect_err(|error| {
            tracing::warn!(
                name: "search_index.unread",
                path = %path.display(),
                error = format!("{error:#}"),
                "search_index.unread"
            );
        })
        .ok()
}

fn is_indexed(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == INDEXED)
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

fn count(state_dir: &Path) -> anyhow::Result<Vec<Held>> {
    let mut held = Vec::new();
    for path in files_in(&state_dir.join(FOLDER))? {
        if !is_indexed(&path) {
            continue;
        }
        let session = path
            .file_stem()
            .map(|session| session.to_string_lossy().into_owned());
        let Some(of_file) = Held::of_file(&path, session.into_iter().collect(), None)? else {
            continue;
        };
        let (first, last) = read(&path).map_or((None, None), |known| (known.first, known.last));
        held.push(Held {
            first: first.or(of_file.first),
            last: last.or(of_file.last),
            ..of_file
        });
    }
    Ok(held)
}

fn remove(state_dir: &Path, goes: &Goes<'_>) -> anyhow::Result<()> {
    let folder = state_dir.join(FOLDER);
    if !folder.try_exists()? {
        return Ok(());
    }
    let index = Index::in_folder(folder)?;
    let left_by_a_killed_writer = files_in(&index.folder)?
        .into_iter()
        .filter(|path| !is_indexed(path));
    let going = count(state_dir)?
        .into_iter()
        .filter(goes)
        .filter_map(|held| held.whole_file);
    for path in left_by_a_killed_writer.chain(going) {
        std::fs::remove_file(&path).with_context(|| format!("cannot remove {}", path.display()))?;
    }
    Ok(())
}

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{DirBuilder, File};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use facts::{Goes, Held, Place};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use together::Session;

use crate::recap::Recap;

const FOLDER: &str = "recaps";
const KEPT: &str = "json";
const TOLD: &str = "told";
const LEAVES: &str = "leaves";
const OWNER_ONLY_FOLDER: u32 = 0o700;

pub const RECAPS: Place = Place {
    name: "recaps",
    path: FOLDER,
    holds: "a short recap of each session: what a person typed, shortened, the questions put to them with their answers and the calls they refused with their reasons, whole, the files and commits it made, its checks and what it left open, and of each subagent its description, how it ended, the files it changed and the start of its report; and of which sessions each session was already told, with a SHA-256 of what it was told; and which uncommitted files, stashes and unpushed commits of its own it was told that it leaves",
    typed_by_a_person: true,
    count,
    remove,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Told {
    session: Session,
    digests: BTreeMap<String, String>,
}

impl Told {
    pub fn to(state_dir: &Path, session: Session) -> anyhow::Result<Told> {
        let path = told_path(&state_dir.join(FOLDER), &session);
        Ok(read(&path)?.unwrap_or_else(|| Told::nothing_to(session)))
    }

    pub fn nothing_to(session: Session) -> Told {
        Told {
            session,
            digests: BTreeMap::new(),
        }
    }

    pub fn is_new(&self, about: &str, digest: &str) -> bool {
        self.digests.get(about).is_none_or(|told| told != digest)
    }

    pub fn knows_of(&self, about: &str) -> bool {
        self.digests.contains_key(about)
    }

    pub fn note(&mut self, about: String, digest: String) {
        self.digests.insert(about, digest);
    }

    pub fn keep(&self, state_dir: &Path) -> anyhow::Result<()> {
        let folder = folder_in(state_dir)?;
        let _locked_folder = lock(&folder)?;
        if lane::forgotten_on_request(state_dir, &self.session.id).is_some() {
            return Ok(());
        }
        write(&folder, &told_path(&folder, &self.session), self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToldItLeaves {
    session: Session,
    left: BTreeSet<String>,
}

impl ToldItLeaves {
    pub fn to(state_dir: &Path, session: Session) -> anyhow::Result<ToldItLeaves> {
        let path = leaves_path(&state_dir.join(FOLDER), &session);
        Ok(read(&path)?.unwrap_or_else(|| ToldItLeaves {
            session,
            left: BTreeSet::new(),
        }))
    }

    pub fn has(&self, left: &str) -> bool {
        self.left.contains(left)
    }

    pub fn is_now(&mut self, left: BTreeSet<String>, state_dir: &Path) -> anyhow::Result<()> {
        if self.left == left {
            return Ok(());
        }
        self.left = left;
        let folder = folder_in(state_dir)?;
        let _locked_folder = lock(&folder)?;
        if lane::forgotten_on_request(state_dir, &self.session.id).is_some() {
            return Ok(());
        }
        write(&folder, &leaves_path(&folder, &self.session), self)
    }
}

fn leaves_path(folder: &Path, session: &Session) -> PathBuf {
    path_of(folder, &session.app, &session.id).with_extension(LEAVES)
}

fn told_path(folder: &Path, session: &Session) -> PathBuf {
    path_of(folder, &session.app, &session.id).with_extension(TOLD)
}

fn path_of(folder: &Path, app: &str, session: &str) -> PathBuf {
    let [app, session] = [app, session].map(together::as_file_name);
    folder.join(format!("{app}.{session}.{KEPT}"))
}

pub fn read<T: DeserializeOwned>(path: &Path) -> anyhow::Result<Option<T>> {
    let unread = || format!("cannot read {}", path.display());
    match std::fs::read(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        read => serde_json::from_slice(&read.with_context(unread)?)
            .map(Some)
            .with_context(unread),
    }
}

pub fn kept_of(state_dir: &Path, app: &str, session: &str) -> anyhow::Result<Option<Recap>> {
    read(&path_of(&state_dir.join(FOLDER), app, session))
}

pub fn every_kept(state_dir: &Path) -> anyhow::Result<Vec<Recap>> {
    let paths = files_in(&state_dir.join(FOLDER))?;
    let of_recaps = paths.iter().filter(|path| is_a(KEPT, path));
    Ok(of_recaps
        .filter_map(|path| {
            read(path).unwrap_or_else(|error| {
                tracing::warn!(name: "recap.passed_over", error = format!("{error:#}"), "recap.passed_over");
                None
            })
        })
        .collect())
}

pub fn lock(folder: &Path) -> anyhow::Result<File> {
    File::open(folder)
        .and_then(|opened| opened.lock().map(|()| opened))
        .with_context(|| format!("cannot lock {}", folder.display()))
}

fn folder_in(state_dir: &Path) -> anyhow::Result<PathBuf> {
    made(state_dir.join(FOLDER))
}

pub fn made(folder: PathBuf) -> anyhow::Result<PathBuf> {
    DirBuilder::new()
        .recursive(true)
        .mode(OWNER_ONLY_FOLDER)
        .create(&folder)
        .with_context(|| format!("cannot create {}", folder.display()))?;
    Ok(folder)
}

pub fn write(folder: &Path, path: &Path, kept: &impl Serialize) -> anyhow::Result<()> {
    let unwritten = || format!("cannot write {}", path.display());
    let mut partial = tempfile::NamedTempFile::new_in(folder).with_context(unwritten)?;
    partial
        .write_all(&serde_json::to_vec(kept)?)
        .with_context(unwritten)?;
    partial.persist(path).with_context(unwritten)?;
    Ok(())
}

pub fn keep(state_dir: &Path, recap: &Recap) -> anyhow::Result<()> {
    let folder = folder_in(state_dir)?;
    let _locked_folder = lock(&folder)?;
    if lane::forgotten_on_request(state_dir, &recap.session).is_some() {
        return Ok(());
    }
    let path = path_of(&folder, &recap.app, &recap.session);
    if let Ok(Some(known)) = read::<Recap>(&path)
        && known.written_at > recap.written_at
    {
        return Ok(());
    }
    write(&folder, &path, recap)?;
    tracing::info!(
        app = recap.app.as_str(),
        session = recap.session.as_str(),
        lines = recap.lines().len(),
        "recap.written"
    );
    Ok(())
}

pub fn files_in(folder: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let unread = || format!("cannot list {}", folder.display());
    let entries = match folder.read_dir() {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.with_context(unread)?,
    };
    entries
        .map(|entry| Ok(entry.with_context(unread)?.path()))
        .collect()
}

pub fn is_a(kind: &str, path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == kind)
}

fn count(state_dir: &Path) -> anyhow::Result<Vec<Held>> {
    let mut held = Vec::new();
    for path in files_in(&state_dir.join(FOLDER))? {
        if is_a(TOLD, &path) {
            if let Some(told) = read::<Told>(&path)? {
                held.extend(Held::of_file(&path, vec![told.session.id], None)?);
            }
        } else if is_a(LEAVES, &path) {
            if let Some(told) = read::<ToldItLeaves>(&path)? {
                held.extend(Held::of_file(&path, vec![told.session.id], None)?);
            }
        } else if is_a(KEPT, &path)
            && let Some(recap) = read::<Recap>(&path)?
        {
            let of_file = Held::of_file(&path, vec![recap.session], None)?;
            held.extend(of_file.map(|held| Held {
                first: recap.first.or(held.first),
                last: recap.last.or(held.last),
                ..held
            }));
        }
    }
    Ok(held)
}

fn remove(state_dir: &Path, goes: &Goes<'_>) -> anyhow::Result<()> {
    let folder = state_dir.join(FOLDER);
    if !folder.try_exists()? {
        return Ok(());
    }
    let _locked_folder = lock(&folder)?;
    let left_by_a_killed_writer = files_in(&folder)?
        .into_iter()
        .filter(|path| ![KEPT, TOLD, LEAVES].iter().any(|kind| is_a(kind, path)));
    let going = count(state_dir)?.into_iter().filter(goes);
    for path in left_by_a_killed_writer.chain(going.filter_map(|held| held.whole_file)) {
        std::fs::remove_file(&path).with_context(|| format!("cannot remove {}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use together::Session;
    use wf::hook::App;

    use super::{RECAPS, ToldItLeaves};

    #[test]
    fn what_a_session_was_told_that_it_leaves_is_counted_and_goes_with_that_session() {
        let state = tempfile::tempdir().unwrap();
        let told = |id: &str| {
            let session = Session::new(App::ClaudeCode, id);
            ToldItLeaves::to(state.path(), session).unwrap()
        };
        for id in ["one", "two"] {
            let left = [String::from("stash 1")].into();
            told(id).is_now(left, state.path()).unwrap();
        }
        assert_eq!((RECAPS.count)(state.path()).unwrap().len(), 2);
        (RECAPS.remove)(state.path(), &|held| held.sessions == ["one"]).unwrap();
        assert!(!told("one").has("stash 1"));
        assert!(told("two").has("stash 1"));
    }
}

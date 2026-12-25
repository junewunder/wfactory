use std::fs::{DirBuilder, File};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use facts::{Goes, Held, Place};

use crate::recap::Recap;

const FOLDER: &str = "recaps";
const KEPT: &str = "json";
const OWNER_ONLY_FOLDER: u32 = 0o700;

pub const RECAPS: Place = Place {
    name: "recaps",
    path: FOLDER,
    holds: "a short recap of each session: what a person typed, shortened, the files and commits it made, its checks and what it left open",
    typed_by_a_person: true,
    count,
    remove,
};

fn path_of(folder: &Path, app: &str, session: &str) -> PathBuf {
    let [app, session] = [app, session].map(together::as_file_name);
    folder.join(format!("{app}.{session}.{KEPT}"))
}

fn read(path: &Path) -> anyhow::Result<Option<Recap>> {
    let unread = || format!("cannot read the recap {}", path.display());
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

fn lock(folder: &Path) -> anyhow::Result<File> {
    File::open(folder)
        .and_then(|opened| opened.lock().map(|()| opened))
        .with_context(|| format!("cannot lock {}", folder.display()))
}

pub fn keep(state_dir: &Path, recap: &Recap) -> anyhow::Result<()> {
    let folder = state_dir.join(FOLDER);
    DirBuilder::new()
        .recursive(true)
        .mode(OWNER_ONLY_FOLDER)
        .create(&folder)
        .with_context(|| format!("cannot create {}", folder.display()))?;
    let _locked_folder = lock(&folder)?;
    if lane::forgotten_on_request(state_dir, &recap.session).is_some() {
        return Ok(());
    }
    let path = path_of(&folder, &recap.app, &recap.session);
    if let Ok(Some(known)) = read(&path)
        && known.written_at > recap.written_at
    {
        return Ok(());
    }
    let unwritten = || format!("cannot write the recap {}", path.display());
    let mut partial = tempfile::NamedTempFile::new_in(&folder).with_context(unwritten)?;
    partial
        .write_all(&serde_json::to_vec(recap)?)
        .with_context(unwritten)?;
    partial.persist(&path).with_context(unwritten)?;
    tracing::info!(
        app = recap.app.as_str(),
        session = recap.session.as_str(),
        lines = recap.lines().len(),
        "recap.written"
    );
    Ok(())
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

fn is_whole(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == KEPT)
}

fn count(state_dir: &Path) -> anyhow::Result<Vec<Held>> {
    let mut held = Vec::new();
    for path in files_in(&state_dir.join(FOLDER))? {
        if is_whole(&path)
            && let Some(recap) = read(&path)?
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
        .filter(|path| !is_whole(path));
    let going = count(state_dir)?.into_iter().filter(goes);
    for path in left_by_a_killed_writer.chain(going.filter_map(|held| held.whole_file)) {
        std::fs::remove_file(&path).with_context(|| format!("cannot remove {}", path.display()))?;
    }
    Ok(())
}

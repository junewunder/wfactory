use std::fs::File;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use machines::Machine;
use machines::entry::{Event, State};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::json;
use store::{Change, Store};

use crate::check::Globs;
use crate::{Error, LANE_ACTOR};

pub const BUILDS_DIR: &str = "builds";
pub const ENTRIES_DIR: &str = "entries";
pub const ASSEMBLING_DIR: &str = "new";
pub const LOCKS_DIR: &str = "locks";
pub const MANIFEST: &str = "manifest.json";
pub const FILES_DIR: &str = "files";
pub const DEFAULT_BUILDS_KEPT_UNUSED: SignedDuration = SignedDuration::from_hours(14 * 24);
const WRITE_BITS: u32 = 0o222;
const MODE_BITS: u32 = 0o7777;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryRow {
    pub id: i64,
    pub state: State,
    pub builder: Option<i64>,
    pub used_at: Option<Timestamp>,
}

pub fn entry_of(conn: &Connection, key: &str) -> Result<Option<EntryRow>, Error> {
    let found: Option<(i64, String, Option<i64>, Option<i64>)> = conn
        .query_row(
            "SELECT id, state, builder, used_at FROM build_entry WHERE key = ?1",
            params![key],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    found
        .map(|(id, state, builder, used_at)| {
            let corrupt = |column: &'static str, value: String| {
                Error::Store(store::Error::Corrupt {
                    table: "build_entry",
                    id,
                    column,
                    value,
                })
            };
            Ok(EntryRow {
                id,
                state: state.parse().map_err(|_| corrupt("state", state.clone()))?,
                builder,
                used_at: used_at
                    .map(|at| {
                        Timestamp::from_millisecond(at)
                            .map_err(|_| corrupt("used_at", at.to_string()))
                    })
                    .transpose()?,
            })
        })
        .transpose()
}

pub(crate) fn last_claimed_at(conn: &Connection, key: &str) -> Result<Option<Timestamp>, Error> {
    let at: Option<i64> = conn.query_row(
        "SELECT max(transition.at) FROM transition JOIN build_entry ON build_entry.id = transition.subject
         WHERE transition.machine = ?1 AND transition.event = ?2 AND build_entry.key = ?3",
        params![State::NAME, Event::Claim.to_string(), key],
        |row| row.get(0),
    )?;
    at.map(|at| {
        Timestamp::from_millisecond(at).map_err(|_| {
            Error::Store(store::Error::Corrupt {
                table: "transition",
                id: 0,
                column: "at",
                value: at.to_string(),
            })
        })
    })
    .transpose()
}

pub fn state_of(conn: &Connection, key: &str) -> Result<State, Error> {
    Ok(entry_of(conn, key)?.map_or(State::INITIAL, |row| row.state))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryChange {
    Claim { by: i64 },
    Publish { by: i64 },
    Fail { by: i64 },
    BuilderLost { of: i64 },
    Prune { unused_since: Timestamp },
}

impl EntryChange {
    fn event(self) -> Event {
        match self {
            EntryChange::Claim { .. } => Event::Claim,
            EntryChange::Publish { .. } => Event::Publish,
            EntryChange::Fail { .. } => Event::Fail,
            EntryChange::BuilderLost { .. } => Event::BuilderLost,
            EntryChange::Prune { .. } => Event::Prune,
        }
    }

    fn holds(self, row: Option<&EntryRow>) -> bool {
        let state = row.map_or(State::INITIAL, |row| row.state);
        let builder = row.and_then(|row| row.builder);
        match self {
            EntryChange::Claim { .. } => state == State::Absent,
            EntryChange::Publish { by } | EntryChange::Fail { by } => {
                state == State::Building && builder == Some(by)
            }
            EntryChange::BuilderLost { of } => state == State::Building && builder == Some(of),
            EntryChange::Prune { unused_since } => {
                state == State::Published
                    && row
                        .and_then(|row| row.used_at)
                        .is_some_and(|used| used < unused_since)
            }
        }
    }
}

pub(crate) fn change_entry(
    change: &mut Change<'_>,
    key: &str,
    asked: EntryChange,
    note: &str,
    now: Timestamp,
) -> Result<Option<State>, Error> {
    let row = entry_of(change.sql(), key)?;
    if !asked.holds(row.as_ref()) {
        return Ok(None);
    }
    let id = match &row {
        Some(row) => row.id,
        None => {
            change.sql().execute(
                "INSERT INTO build_entry (key, state) VALUES (?1, ?2)",
                params![key, State::INITIAL.to_string()],
            )?;
            change.sql().last_insert_rowid()
        }
    };
    let from = row.as_ref().map_or(State::INITIAL, |row| row.state);
    let builder = match asked {
        EntryChange::Claim { by } | EntryChange::Publish { by } | EntryChange::Fail { by } => {
            Some(by)
        }
        EntryChange::BuilderLost { of } => Some(of),
        EntryChange::Prune { .. } => row.as_ref().and_then(|row| row.builder),
    };
    let to = change.transition(
        id,
        from,
        asked.event(),
        LANE_ACTOR,
        note,
        json!({ "key": key, "builder": builder }),
        now,
    )?;
    let (kept_builder, used_at) = match to {
        State::Absent => (None, None),
        State::Building => (builder, None),
        State::Published => (builder, Some(now.as_millisecond())),
    };
    change.sql().execute(
        "UPDATE build_entry SET state = ?1, builder = ?2, used_at = ?3 WHERE id = ?4",
        params![to.to_string(), kept_builder, used_at, id],
    )?;
    Ok(Some(to))
}

pub(crate) fn used(conn: &Connection, key: &str, now: Timestamp) -> Result<Option<i64>, Error> {
    Ok(conn
        .query_row(
            "UPDATE build_entry SET used_at = max(used_at, ?2) WHERE key = ?1 AND state = 'published' RETURNING builder",
            params![key, now.as_millisecond()],
            |row| row.get(0),
        )
        .optional()?)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeptFile {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub kept: Vec<KeptFile>,
}

#[derive(Debug, Clone)]
pub struct Entries {
    root: PathBuf,
}

fn io(what: &'static str, path: &Path) -> impl FnOnce(std::io::Error) -> Error {
    let path = path.to_path_buf();
    move |source| Error::Io { what, path, source }
}

pub(crate) enum Lock {
    Shared,
    Exclusive,
    ExclusiveIfFree,
}

impl Entries {
    pub fn of(state_dir: &Path) -> Entries {
        Entries {
            root: state_dir.join(BUILDS_DIR),
        }
    }

    pub fn entry(&self, key: &str) -> PathBuf {
        self.root.join(ENTRIES_DIR).join(key)
    }

    fn assembling(&self, key: &str) -> PathBuf {
        self.root.join(ASSEMBLING_DIR).join(key)
    }

    pub(crate) fn lock(&self, key: &str, how: Lock) -> Result<Option<File>, Error> {
        let dir = self.root.join(LOCKS_DIR);
        std::fs::create_dir_all(&dir).map_err(io("create", &dir))?;
        let path = dir.join(key);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(io("open", &path))?;
        match how {
            Lock::Shared => file.lock_shared().map_err(io("lock", &path))?,
            Lock::Exclusive => file.lock().map_err(io("lock", &path))?,
            Lock::ExclusiveIfFree => match file.try_lock() {
                Ok(()) => {}
                Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
                Err(std::fs::TryLockError::Error(source)) => return Err(io("lock", &path)(source)),
            },
        }
        Ok(Some(file))
    }

    pub(crate) fn clear(&self, key: &str) -> Result<(), Error> {
        remove_dir(&self.entry(key))?;
        remove_dir(&self.assembling(key))
    }

    pub(crate) fn assemble(
        &self,
        key: &str,
        tree: &Path,
        keeps: &Globs,
    ) -> Result<Result<(), String>, Error> {
        let found = match kept_in(tree, keeps)? {
            Ok(found) => found,
            Err(why) => return Ok(Err(why)),
        };
        if found.is_empty() {
            return Ok(Err(nothing_matched(keeps)));
        }
        let at = self.assembling(key);
        remove_dir(&at)?;
        let files = at.join(FILES_DIR);
        std::fs::create_dir_all(&files).map_err(io("create", &files))?;
        let mut kept = Vec::new();
        for path in found {
            let from = tree.join(&path);
            let to = files.join(&path);
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent).map_err(io("create", parent))?;
            }
            let meta = std::fs::symlink_metadata(&from).map_err(io("look at", &from))?;
            if meta.file_type().is_symlink() {
                let target = std::fs::read_link(&from).map_err(io("read the link of", &from))?;
                std::os::unix::fs::symlink(&target, &to).map_err(io("link", &to))?;
                kept.push(KeptFile {
                    path,
                    mode: None,
                    link: Some(target.to_string_lossy().into_owned()),
                });
            } else {
                let mode = meta.permissions().mode() & MODE_BITS;
                std::fs::copy(&from, &to).map_err(io("copy", &from))?;
                std::fs::set_permissions(&to, std::fs::Permissions::from_mode(mode & !WRITE_BITS))
                    .map_err(io("make read-only", &to))?;
                kept.push(KeptFile {
                    path,
                    mode: Some(mode),
                    link: None,
                });
            }
        }
        let manifest = at.join(MANIFEST);
        std::fs::write(&manifest, serde_json::to_vec(&Manifest { kept })?)
            .map_err(io("write", &manifest))?;
        std::fs::set_permissions(&manifest, std::fs::Permissions::from_mode(0o444))
            .map_err(io("make read-only", &manifest))?;
        Ok(Ok(()))
    }

    pub(crate) fn put_in_place(&self, key: &str) -> Result<(), Error> {
        let entry = self.entry(key);
        if entry.exists() {
            return remove_dir(&self.assembling(key));
        }
        if let Some(parent) = entry.parent() {
            std::fs::create_dir_all(parent).map_err(io("create", parent))?;
        }
        let assembled = self.assembling(key);
        std::fs::rename(&assembled, &entry).map_err(io("move into place", &assembled))
    }

    pub(crate) fn replace_in_place(&self, key: &str) -> Result<(), Error> {
        remove_dir(&self.entry(key))?;
        self.put_in_place(key)
    }

    pub(crate) fn unassembled(&self, key: &str) -> Result<(), Error> {
        remove_dir(&self.assembling(key))
    }

    pub fn manifest(&self, key: &str) -> Result<Manifest, Error> {
        let path = self.entry(key).join(MANIFEST);
        let bytes = std::fs::read(&path).map_err(io("read", &path))?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    fn keys_in(&self, dir: &str) -> Result<Vec<String>, Error> {
        let dir = self.root.join(dir);
        let listed = match std::fs::read_dir(&dir) {
            Ok(listed) => listed,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(source) => return Err(io("list", &dir)(source)),
        };
        let mut keys = Vec::new();
        for found in listed {
            let found = found.map_err(io("list", &dir))?;
            keys.push(found.file_name().to_string_lossy().into_owned());
        }
        keys.sort();
        Ok(keys)
    }
}

pub(crate) fn nothing_matched(keeps: &Globs) -> String {
    format!(
        "it kept nothing: nothing in its tree matched what it keeps ({}): a build's outputs are written inside its tree, not through a link out of it",
        keeps.patterns().join(", ")
    )
}

pub(crate) fn kept_in(tree: &Path, keeps: &Globs) -> Result<Result<Vec<String>, String>, Error> {
    let mut found = Vec::new();
    let mut links = Vec::new();
    let mut left = vec![PathBuf::new()];
    while let Some(below) = left.pop() {
        let dir = tree.join(&below);
        let listing = match std::fs::read_dir(&dir) {
            Ok(listing) => listing,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(source) => return Err(io("list", &dir)(source)),
        };
        for listed in listing {
            let listed = listed.map_err(io("list", &dir))?;
            let relative = below.join(listed.file_name());
            let kind = listed.file_type().map_err(io("look at", &listed.path()))?;
            if kind.is_dir() {
                left.push(relative);
                continue;
            }
            if !(kind.is_file() || kind.is_symlink()) {
                continue;
            }
            let Some(path) = relative.to_str() else {
                if keeps.matches(&relative.to_string_lossy()) {
                    return Ok(Err(format!(
                        "it keeps {}, whose name is not UTF-8: give a kept file a UTF-8 name",
                        relative.display()
                    )));
                }
                continue;
            };
            if keeps.matches(path) {
                found.push(path.to_owned());
                if kind.is_symlink() {
                    let at = tree.join(path);
                    links.push((
                        path.to_owned(),
                        std::fs::read_link(&at).map_err(io("read the link of", &at))?,
                    ));
                }
            }
        }
    }
    found.sort();
    let kept: std::collections::BTreeSet<&str> = found.iter().map(String::as_str).collect();
    for (path, target) in &links {
        if let Err(why) = link_stays_in_entry(path, target, &kept) {
            return Ok(Err(format!(
                "it keeps {path}, a link to {}, which {why}: a kept link must name another file it keeps by a path inside its tree, or what is read through it is not the entry",
                target.display()
            )));
        }
    }
    Ok(Ok(found))
}

fn link_stays_in_entry(
    path: &str,
    target: &Path,
    kept: &std::collections::BTreeSet<&str>,
) -> Result<(), &'static str> {
    let mut at: Vec<&str> = path.split('/').collect();
    at.pop();
    let mut named_a_folder = false;
    for part in target.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if named_a_folder => {
                return Err("names a folder and then climbs back out of it");
            }
            Component::ParentDir => {
                if at.pop().is_none() {
                    return Err("climbs out of its tree");
                }
            }
            Component::Normal(name) => {
                named_a_folder = true;
                at.push(name.to_str().ok_or("is not UTF-8")?);
            }
            Component::RootDir | Component::Prefix(_) => return Err("is absolute"),
        }
    }
    if kept.contains(at.join("/").as_str()) {
        Ok(())
    } else {
        Err("is not a file it keeps")
    }
}

fn remove_dir(path: &Path) -> Result<(), Error> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(io("remove", path)(source)),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Taken {
    Files(Vec<String>),
    NotPublished,
}

pub fn take_entry(
    store: &Store,
    state_dir: &Path,
    key: &str,
    into: &Path,
    now: Timestamp,
) -> Result<Taken, Error> {
    let entries = Entries::of(state_dir);
    let _reading = entries.lock(key, Lock::Shared)?;
    if used(store.sql()?, key, now)?.is_none() {
        return Ok(Taken::NotPublished);
    }
    let manifest = entries.manifest(key)?;
    for kept in &manifest.kept {
        if std::fs::symlink_metadata(into.join(&kept.path)).is_ok() {
            return Err(Error::KeptPathTaken {
                path: kept.path.clone(),
                into: into.to_path_buf(),
            });
        }
    }
    copy_out(&entries, key, &manifest, into)?;
    Ok(Taken::Files(
        manifest.kept.iter().map(|kept| kept.path.clone()).collect(),
    ))
}

fn same_as_stored(stored: &Path, kept: &KeptFile, at: &Path) -> bool {
    match &kept.link {
        Some(target) => std::fs::read_link(at).is_ok_and(|found| found == Path::new(target)),
        None => {
            std::fs::symlink_metadata(at).is_ok_and(|meta| meta.file_type().is_file())
                && same_bytes(stored, at).unwrap_or(false)
        }
    }
}

fn same_bytes(left: &Path, right: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    let (mut left, mut right) = (File::open(left)?, File::open(right)?);
    if left.metadata()?.len() != right.metadata()?.len() {
        return Ok(false);
    }
    let (mut from_left, mut from_right) = ([0_u8; 64 * 1024], [0_u8; 64 * 1024]);
    loop {
        let read = left.read(&mut from_left)?;
        if read == 0 {
            return Ok(right.read(&mut from_right[..1])? == 0);
        }
        right.read_exact(&mut from_right[..read])?;
        if from_left[..read] != from_right[..read] {
            return Ok(false);
        }
    }
}

fn copy_out(entries: &Entries, key: &str, manifest: &Manifest, into: &Path) -> Result<(), Error> {
    copy_out_resuming(entries, key, manifest, into, false)
}

fn copy_out_resuming(
    entries: &Entries,
    key: &str,
    manifest: &Manifest,
    into: &Path,
    resuming: bool,
) -> Result<(), Error> {
    let files = entries.entry(key).join(FILES_DIR);
    for kept in &manifest.kept {
        let to = inside(into, &kept.path)?;
        if resuming && same_as_stored(&files.join(&kept.path), kept, &to) {
            continue;
        }
        if std::fs::symlink_metadata(&to).is_ok() {
            return Err(Error::KeptPathTaken {
                path: kept.path.clone(),
                into: into.to_path_buf(),
            });
        }
        let from = files.join(&kept.path);
        match (&kept.link, kept.mode) {
            (Some(target), _) => {
                std::os::unix::fs::symlink(target, &to).map_err(io("link", &to))?;
            }
            (None, mode) => {
                std::fs::copy(&from, &to).map_err(io("copy", &from))?;
                std::fs::set_permissions(
                    &to,
                    std::fs::Permissions::from_mode(mode.unwrap_or(0o644)),
                )
                .map_err(io("set the mode of", &to))?;
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlacedFile {
    pub(crate) path: String,
    pub(crate) key: String,
    pub(crate) dated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Holds<'a> {
    Reads,
    Tracked,
    Present,
    Build(&'a str),
}

impl std::fmt::Display for Holds<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Holds::Reads => f.write_str("a file the step reads"),
            Holds::Tracked => f.write_str("a file git tracks there"),
            Holds::Present => f.write_str("already present there"),
            Holds::Build(name) => write!(f, "a file the build {name} keeps"),
        }
    }
}

pub(crate) struct Paths<'a> {
    files: std::collections::BTreeMap<String, Holds<'a>>,
    folders: std::collections::BTreeMap<String, Holds<'a>>,
}

fn folders_of(path: &str) -> impl Iterator<Item = &str> {
    path.char_indices()
        .filter(|(_, letter)| *letter == '/')
        .map(move |(at, _)| &path[..at])
}

impl<'a> Paths<'a> {
    pub(crate) fn new() -> Paths<'a> {
        Paths {
            files: std::collections::BTreeMap::new(),
            folders: std::collections::BTreeMap::new(),
        }
    }

    pub(crate) fn hold(&mut self, path: &str, holds: Holds<'a>) -> Result<(), (String, Holds<'a>)> {
        let clash = self
            .files
            .get(path)
            .or_else(|| self.folders.get(path))
            .copied()
            .map(|by| (path.to_owned(), by))
            .or_else(|| {
                folders_of(path)
                    .find_map(|folder| self.files.get(folder).map(|by| (folder.to_owned(), *by)))
            });
        if let Some(clash) = clash {
            return Err(clash);
        }
        self.files.insert(path.to_owned(), holds);
        for folder in folders_of(path) {
            self.folders.entry(folder.to_owned()).or_insert(holds);
        }
        Ok(())
    }
}

pub(crate) fn kept_path_taken(build: &str, path: &str, by: Holds<'_>, at: &str) -> String {
    format!(
        "the build {build} keeps {path}, and {at} is {by}: a build's kept files are placed at their own paths, so give them paths no file it is placed beside holds"
    )
}

pub(crate) fn take_entries<'a>(
    store: &Store,
    state_dir: &Path,
    uses: &[(&'a str, &'a str)],
    held: Paths<'a>,
    into: &Path,
    now: Timestamp,
) -> Result<Result<Vec<PlacedFile>, String>, Error> {
    take_entries_resuming(store, state_dir, uses, held, into, now, false)
}

pub(crate) fn take_entries_resuming<'a>(
    store: &Store,
    state_dir: &Path,
    uses: &[(&'a str, &'a str)],
    mut held: Paths<'a>,
    into: &Path,
    now: Timestamp,
    resuming: bool,
) -> Result<Result<Vec<PlacedFile>, String>, Error> {
    let entries = Entries::of(state_dir);
    let mut reading = Vec::new();
    let mut manifests = Vec::new();
    for (name, key) in uses {
        reading.push(entries.lock(key, Lock::Shared)?);
        if used(store.sql()?, key, now)?.is_none() {
            return Ok(Err(format!(
                "the build {name} it uses is not published under its key {key}, so its files cannot be placed"
            )));
        }
        let manifest = entries.manifest(key)?;
        let stored = entries.entry(key).join(FILES_DIR);
        for kept in &manifest.kept {
            if let Err((at, by)) = held.hold(&kept.path, Holds::Build(name)) {
                return Ok(Err(kept_path_taken(name, &kept.path, by, &at)));
            }
            let at = into.join(&kept.path);
            let present = std::fs::symlink_metadata(&at).is_ok();
            if present && !(resuming && same_as_stored(&stored.join(&kept.path), kept, &at)) {
                return Ok(Err(kept_path_taken(
                    name,
                    &kept.path,
                    Holds::Present,
                    &kept.path,
                )));
            }
        }
        manifests.push(manifest);
    }
    let mut placed = Vec::new();
    for ((name, key), manifest) in uses.iter().zip(&manifests) {
        match copy_out_resuming(&entries, key, manifest, into, resuming) {
            Ok(()) => {}
            Err(Error::KeptPathTaken { path, .. } | Error::WritesOutsideTree { path, .. }) => {
                return Ok(Err(kept_path_taken(name, &path, Holds::Present, &path)));
            }
            Err(other) => return Err(other),
        }
        placed.extend(manifest.kept.iter().map(|kept| PlacedFile {
            path: kept.path.clone(),
            key: (*key).to_owned(),
            dated: kept.link.is_none(),
        }));
    }
    drop(reading);
    Ok(Ok(placed))
}

fn inside(into: &Path, path: &str) -> Result<PathBuf, Error> {
    let relative = Path::new(path);
    let outside = |through: &Path| Error::WritesOutsideTree {
        path: path.to_owned(),
        through: through.display().to_string(),
    };
    let parts: Vec<Component<'_>> = relative.components().collect();
    if parts.is_empty()
        || parts
            .iter()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(outside(relative));
    }
    let mut at = into.to_path_buf();
    for part in &parts[..parts.len() - 1] {
        at.push(part);
        match std::fs::symlink_metadata(&at) {
            Ok(found) if found.file_type().is_dir() => {}
            Ok(_) => return Err(outside(&at)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&at).map_err(io("create", &at))?;
            }
            Err(source) => return Err(io("look at", &at)(source)),
        }
    }
    Ok(into.join(relative))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pruned {
    pub pruned: Vec<String>,
    pub in_use: Vec<String>,
    pub cleared: Vec<String>,
}

pub(crate) fn prune(
    store: &mut Store,
    state_dir: &Path,
    unused_for: SignedDuration,
    now: Timestamp,
) -> Result<Pruned, Error> {
    let entries = Entries::of(state_dir);
    let unused_since = now.checked_sub(unused_for).unwrap_or(Timestamp::MIN);
    let old: Vec<String> = store
        .sql()?
        .prepare(
            "SELECT key FROM build_entry WHERE state = 'published' AND used_at < ?1 ORDER BY key",
        )?
        .query_map(params![unused_since.as_millisecond()], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let mut pruned = Pruned::default();
    for key in old {
        let Some(_alone) = entries.lock(&key, Lock::ExclusiveIfFree)? else {
            tracing::info!(name: "build.prune_skipped", key, why = "a step is copying from it", "build.prune_skipped");
            pruned.in_use.push(key);
            continue;
        };
        let mut change = store.change()?;
        let note = format!("not used since {unused_since}");
        let changed = change_entry(
            &mut change,
            &key,
            EntryChange::Prune { unused_since },
            &note,
            now,
        )?;
        change.commit()?;
        if changed.is_some() {
            entries.clear(&key)?;
            pruned.pruned.push(key);
        }
    }
    let mut left: Vec<String> = entries.keys_in(ENTRIES_DIR)?;
    left.extend(entries.keys_in(ASSEMBLING_DIR)?);
    left.sort();
    left.dedup();
    for key in left {
        if state_of(store.sql()?, &key)? != State::Absent {
            continue;
        }
        let Some(_alone) = entries.lock(&key, Lock::ExclusiveIfFree)? else {
            continue;
        };
        if state_of(store.sql()?, &key)? != State::Absent {
            continue;
        }
        entries.clear(&key)?;
        tracing::info!(name: "build.cleared", key, "build.cleared");
        pruned.cleared.push(key);
    }
    Ok(pruned)
}

#[cfg(test)]
mod tests {
    use super::{KeptFile, same_as_stored};

    #[test]
    fn a_placed_file_is_the_stored_one_only_if_every_byte_matches_compared_a_chunk_at_a_time() {
        let held = tempfile::tempdir().unwrap();
        let stored = held.path().join("stored");
        let large: Vec<u8> = (0..200_000_u32).map(|at| (at % 251) as u8).collect();
        std::fs::write(&stored, &large).unwrap();
        let kept = KeptFile {
            path: String::from("out/lib.a"),
            mode: Some(0o644),
            link: None,
        };
        let at = held.path().join("placed");
        std::fs::write(&at, &large).unwrap();
        assert!(same_as_stored(&stored, &kept, &at));
        let mut late = large.clone();
        late[150_000] ^= 1;
        std::fs::write(&at, &late).unwrap();
        assert!(!same_as_stored(&stored, &kept, &at));
        std::fs::write(&at, &large[..199_999]).unwrap();
        assert!(!same_as_stored(&stored, &kept, &at));
        std::fs::remove_file(&at).unwrap();
        std::os::unix::fs::symlink(&stored, &at).unwrap();
        assert!(!same_as_stored(&stored, &kept, &at));
    }
}

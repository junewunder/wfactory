use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use jiff::{SignedDuration, Timestamp};
use jobs::Job;
use os::Sandbox;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::build::{Build, in_build_order};
use crate::check::{CANNOT_FENCE, CheckRecord, Globs, Judged, RunCheck};
use crate::command::Run;
use crate::entries::{Holds, Paths, PlacedFile, take_entries};
use crate::git::Git;
use crate::journal::InFlight;
use crate::session::Candidate;
use crate::unsteady::NotOnRecordYet;
use crate::wait::Launch;
use crate::workspace::hold_trees;
use crate::{Cx, Error, Stop, kept_dir};

pub const KEYED_DIR: &str = "keyed";
pub const KEYED_TREE: &str = "tree";
pub const TREE_MADE_FOR: &str = "tree.made-for";
const TREE_HOLDS: &str = "tree.holds";
pub const TREE_LOCK: &str = "tree.lock";
pub const KEY_ENCODING: &str = "wf check key 2";
pub const HOME_PREFIX: &str = "~/";
const INDEX: &str = "index";
const SEEN_INDEX: &str = "seen.index";
pub const KEPT_TIMES: &str = ".times.json";
pub const KEPT_TIMES_LOCK: &str = ".times.lock";
const GITLINK: &str = "160000";
const SYMLINK: &str = "120000";
const EXECUTABLE: &str = "100755";
pub const SHARED_TEMPORARY: [&str; 2] = ["/tmp", "/var/tmp"];
pub const NO_REPLACE_OBJECTS: (&str, &str) = ("GIT_NO_REPLACE_OBJECTS", "1");

#[derive(Clone, Copy)]
pub(crate) struct Unreplaced<'s>(pub(crate) Git<'s>);

impl Unreplaced<'_> {
    fn bytes(
        &self,
        dir: &Path,
        args: &[&str],
        env: &[(&str, &str)],
        input: Option<&[u8]>,
    ) -> Result<Vec<u8>, Error> {
        let mut env = env.to_vec();
        env.push(NO_REPLACE_OBJECTS);
        Ok(self.0.bytes_with(dir, args, &env, input)?)
    }

    fn line(&self, dir: &Path, args: &[&str]) -> Result<String, Error> {
        Ok(String::from_utf8_lossy(&self.bytes(dir, args, &[], None)?)
            .trim()
            .to_owned())
    }

    fn each_blob(
        &self,
        dir: &Path,
        objects: &[&str],
        each: impl FnMut(usize, &mut dyn Read) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.0.each_blob(dir, &[NO_REPLACE_OBJECTS], objects, each)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "KeyedPatterns", into = "KeyedPatterns")]
pub struct Keyed {
    reads: Globs,
    sees: Vec<String>,
    uses: Vec<Build>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyedPatterns {
    reads: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sees: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    uses: Vec<Build>,
}

impl TryFrom<KeyedPatterns> for Keyed {
    type Error = Error;

    fn try_from(patterns: KeyedPatterns) -> Result<Keyed, Error> {
        let mut keyed = Keyed::reads(patterns.reads)?;
        for path in &patterns.sees {
            seen_form(path)?;
        }
        keyed.sees = patterns.sees;
        keyed.uses = patterns.uses;
        in_build_order(None, &keyed.uses)?;
        Ok(keyed)
    }
}

impl From<Keyed> for KeyedPatterns {
    fn from(keyed: Keyed) -> KeyedPatterns {
        KeyedPatterns {
            reads: keyed.reads.patterns().to_vec(),
            sees: keyed.sees,
            uses: keyed.uses,
        }
    }
}

fn seen_form(path: &str) -> Result<(), Error> {
    if path.starts_with('/') || path.starts_with(HOME_PREFIX) {
        Ok(())
    } else {
        Err(Error::BadSeenPath {
            path: path.to_owned(),
        })
    }
}

pub(crate) fn home() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| String::from("HOME is not set, so the home folder cannot be hidden"))?;
    if home.is_absolute() {
        Ok(home)
    } else {
        Err(format!(
            "HOME is {}, which is not absolute, so the home folder cannot be hidden",
            home.display()
        ))
    }
}

fn seen_at(path: &str, home: &Path) -> PathBuf {
    match path.strip_prefix(HOME_PREFIX) {
        Some(below) => home.join(below),
        None => PathBuf::from(path),
    }
}

fn missing_seen(path: &str, home: &Path) -> Option<PathBuf> {
    let at = seen_at(path, home);
    (!at.exists()).then_some(at)
}

impl Keyed {
    pub fn reads(patterns: impl IntoIterator<Item = impl Into<String>>) -> Result<Keyed, Error> {
        Ok(Keyed {
            reads: Globs::new(patterns, |pattern, why| Error::BadReadPattern {
                pattern,
                why,
            })?,
            sees: Vec::new(),
            uses: Vec::new(),
        })
    }

    pub fn uses(mut self, builds: impl IntoIterator<Item = Build>) -> Result<Keyed, Error> {
        self.uses.extend(builds);
        in_build_order(None, &self.uses)?;
        Ok(self)
    }

    pub fn used(&self) -> &[Build] {
        &self.uses
    }

    pub fn used_names(&self) -> Vec<String> {
        self.uses.iter().map(|build| build.name.clone()).collect()
    }

    pub fn sees(
        mut self,
        paths: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<Keyed, Error> {
        let home = home().map_err(|why| Error::CannotFence { why })?;
        for path in paths.into_iter().map(Into::into) {
            seen_form(&path)?;
            if let Some(at) = missing_seen(&path, &home) {
                return Err(Error::SeenMissing { path, at });
            }
            self.sees.push(path);
        }
        Ok(self)
    }

    pub fn patterns(&self) -> &[String] {
        self.reads.patterns()
    }

    pub fn seen(&self) -> &[String] {
        &self.sees
    }

    pub fn selects(&self, path: &str) -> bool {
        self.reads.matches(path)
    }
}

pub(crate) struct Walls<'a> {
    pub(crate) state_dir: &'a Path,
    pub(crate) checkouts: &'a [PathBuf],
    pub(crate) tree: &'a Path,
    pub(crate) kept: &'a Path,
}

pub(crate) fn checkouts_of(git: &Git, state_dir: &Path, dir: &Path) -> Result<Vec<PathBuf>, Error> {
    let mut found = vec![dir.to_path_buf()];
    let common = PathBuf::from(git.run(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?);
    if common.file_name() == Some(OsStr::new(".git")) {
        found.extend(common.parent().map(Path::to_path_buf));
    }
    found.push(common);
    let trees = hold_trees(state_dir)?;
    let listed = git.bytes(dir, &["worktree", "list", "--porcelain", "-z"], None)?;
    drop(trees);
    found.extend(
        listed
            .split(|byte| *byte == 0)
            .filter_map(|field| field.strip_prefix(b"worktree "))
            .map(|path| PathBuf::from(OsStr::from_bytes(path))),
    );
    Ok(found.into_iter().filter(|path| path.is_dir()).collect())
}

fn both_forms(path: &Path) -> Result<Vec<PathBuf>, String> {
    let given = std::path::absolute(path)
        .map_err(|error| format!("cannot resolve {}: {error}", path.display()))?;
    let mut forms = vec![given.clone()];
    if let Ok(real) = std::fs::canonicalize(&given)
        && real != given
    {
        forms.push(real);
    }
    Ok(forms)
}

fn overlap(seen: &Path, wall: &Path) -> Option<&'static str> {
    if seen == wall {
        Some("is")
    } else if wall.starts_with(seen) {
        Some("holds")
    } else if seen.starts_with(wall) {
        Some("lies inside")
    } else {
        None
    }
}

pub(crate) fn writes_into(spec: &jobs::StoredSpec, tree: &Path, kept: &Path) -> bool {
    spec.dir == tree
        || spec
            .sandbox
            .as_ref()
            .is_some_and(|sandbox| sandbox.writable.iter().any(|path| path == kept))
}

pub(crate) fn sandbox_of(keyed: &Keyed, walls: &Walls<'_>) -> Result<Sandbox, String> {
    let home = home()?;
    let state = both_forms(walls.state_dir)?;
    let mut checkouts = Vec::new();
    for checkout in walls.checkouts {
        checkouts.extend(both_forms(checkout)?);
    }
    let mut every: Vec<PathBuf> = both_forms(&home)?;
    every.extend(checkouts.iter().cloned());
    every.extend(state.iter().cloned());
    let mut hidden: Vec<PathBuf> = Vec::new();
    for path in &every {
        let covered = every
            .iter()
            .any(|other| other != path && path.starts_with(other));
        if !covered && !hidden.contains(path) {
            hidden.push(path.clone());
        }
    }
    let mut walled: Vec<(PathBuf, &'static str)> = Vec::new();
    walled.extend(state.into_iter().map(|path| (path, "the state folder")));
    walled.extend(checkouts.into_iter().map(|path| (path, "the checkout")));
    walled.extend(
        os::hidden_by_every_fence()
            .into_iter()
            .map(|path| (path, "a runtime, shared memory or temporary folder")),
    );
    walled.extend(
        SHARED_TEMPORARY
            .iter()
            .map(|path| (PathBuf::from(path), "a shared temporary folder")),
    );
    let mut read_only = Vec::new();
    for path in keyed.seen() {
        if let Some(at) = missing_seen(path, &home) {
            return Err(format!(
                "the check sees {path}, and {} does not exist here",
                at.display()
            ));
        }
        let at = seen_at(path, &home);
        for form in both_forms(&at)? {
            for (wall, what) in &walled {
                if let Some(how) = overlap(&form, wall) {
                    return Err(format!(
                        "the check sees {path}, which {how} {what} {}: the fence hides that, and a path the check sees would show it again, so name a folder apart from it",
                        wall.display()
                    ));
                }
            }
        }
        read_only.push(at);
    }
    let absolute = |path: &Path| {
        std::path::absolute(path)
            .map_err(|error| format!("cannot resolve {}: {error}", path.display()))
    };
    Ok(Sandbox {
        hidden,
        writable: vec![absolute(walls.tree)?, absolute(walls.kept)?],
        read_only,
    })
}

pub const BUILD_KEY_ENCODING: &str = "wf build key 1";

#[derive(Debug, Clone, Copy)]
pub(crate) enum KeyOf<'a> {
    Check,
    Build { keeps: &'a [String] },
}

#[derive(Serialize)]
struct KeyInput<'a> {
    command: &'a [String],
    reads_tree: &'a str,
    env_sha256: &'a str,
    sees: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    keeps: Option<&'a [String]>,
    #[serde(skip_serializing_if = "<[UsedKey]>::is_empty")]
    uses: &'a [UsedKey],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UsedKey {
    pub(crate) name: String,
    pub(crate) key: String,
}

pub(crate) fn key_of(
    of: KeyOf<'_>,
    command: &[String],
    reads_tree: &str,
    env_sha256: &str,
    sees: &[String],
    uses: &[UsedKey],
) -> Result<String, Error> {
    let (encoding, keeps) = match of {
        KeyOf::Check => (KEY_ENCODING, None),
        KeyOf::Build { keeps } => (BUILD_KEY_ENCODING, Some(keeps)),
    };
    let mut hasher = Sha256::new();
    hasher.update(encoding.as_bytes());
    hasher.update(b"\n");
    hasher.update(serde_json::to_vec(&KeyInput {
        command,
        reads_tree,
        env_sha256,
        sees,
        keeps,
        uses,
    })?);
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

#[derive(Debug, Clone)]
struct Entry {
    line: Vec<u8>,
    raw_path: Vec<u8>,
    path: String,
    mode: String,
    object: String,
}

impl Entry {
    fn is_written(&self) -> bool {
        self.mode != GITLINK
    }

    fn is_dated(&self) -> bool {
        self.is_written() && self.mode != SYMLINK
    }

    fn is_executable(&self) -> bool {
        self.mode == EXECUTABLE
    }

    fn in_tree(&self, tree: &Path) -> PathBuf {
        tree.join(OsStr::from_bytes(&self.raw_path))
    }
}

fn time_key(raw_path: &[u8]) -> String {
    raw_path.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn entries(listing: &[u8], object_at: usize) -> Vec<Entry> {
    listing
        .split(|byte| *byte == 0)
        .filter_map(|line| {
            let tab = line.iter().position(|byte| *byte == b'\t')?;
            let meta = String::from_utf8_lossy(&line[..tab]).into_owned();
            let fields: Vec<&str> = meta.split(' ').collect();
            let raw_path = line[tab + 1..].to_vec();
            Some(Entry {
                path: String::from_utf8_lossy(&raw_path).into_owned(),
                raw_path,
                line: line.to_vec(),
                mode: (*fields.first()?).to_owned(),
                object: (*fields.get(object_at)?).to_owned(),
            })
        })
        .collect()
}

#[derive(Debug, Clone)]
pub(crate) struct Selected {
    entries: Vec<Entry>,
    in_commit: BTreeSet<Vec<u8>>,
    pub(crate) reads_tree: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Given {
    object: String,
    time: Timestamp,
}

pub(crate) struct KeyedPlace {
    dir: PathBuf,
    kept: PathBuf,
}

fn beside(kept: &Path, suffix: &str) -> PathBuf {
    let mut named = kept.as_os_str().to_os_string();
    named.push(suffix);
    PathBuf::from(named)
}

impl KeyedPlace {
    pub(crate) fn of(state_dir: &Path, place: &str, kept_by: &str) -> KeyedPlace {
        KeyedPlace {
            dir: state_dir.join(KEYED_DIR).join(place),
            kept: kept_dir(state_dir, kept_by),
        }
    }

    pub(crate) fn kept(&self) -> &Path {
        &self.kept
    }

    pub(crate) fn tree(&self) -> PathBuf {
        self.dir.join(KEYED_TREE)
    }

    fn made(&self) -> Result<(), Error> {
        std::fs::create_dir_all(&self.dir).map_err(|source| Error::Io {
            what: "create",
            path: self.dir.clone(),
            source,
        })
    }

    fn index(&self) -> Result<String, Error> {
        let index = self.dir.join(INDEX);
        let index = std::path::absolute(&index).map_err(|source| Error::Io {
            what: "resolve",
            path: index.clone(),
            source,
        })?;
        Ok(index.to_string_lossy().into_owned())
    }

    pub(crate) fn select_at(
        &self,
        git: &Unreplaced,
        root: &Path,
        commit: &str,
        keyed: &Keyed,
    ) -> Result<Selected, Error> {
        let listing = git.bytes(
            root,
            &["ls-tree", "-r", "-z", "--full-tree", commit],
            &[],
            None,
        )?;
        self.selected(git, root, entries(&listing, 2), keyed)
    }

    pub(crate) fn select_as_it_stands(
        &self,
        git: &Unreplaced,
        work_tree: &Path,
        keyed: &Keyed,
    ) -> Result<Selected, Error> {
        self.made()?;
        let seen = self.dir.join(SEEN_INDEX);
        let seen = std::path::absolute(&seen).map_err(|source| Error::Io {
            what: "resolve",
            path: seen.clone(),
            source,
        })?;
        remove_file(&seen)?;
        let real = git.line(
            work_tree,
            &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        )?;
        if Path::new(&real).exists() {
            std::fs::copy(&real, &seen).map_err(|source| Error::Io {
                what: "copy",
                path: PathBuf::from(&real),
                source,
            })?;
        }
        let shown = seen.to_string_lossy().into_owned();
        let env = [("GIT_INDEX_FILE", shown.as_str())];
        crate::git::stage_changes(
            |args| git.bytes(work_tree, args, &env, None).map(drop),
            true,
        )?;
        let listing = git.bytes(work_tree, &["ls-files", "-s", "-z"], &env, None)?;
        remove_file(&seen)?;
        self.selected(git, work_tree, entries(&listing, 1), keyed)
    }

    fn selected(
        &self,
        git: &Unreplaced,
        at: &Path,
        all: Vec<Entry>,
        keyed: &Keyed,
    ) -> Result<Selected, Error> {
        self.made()?;
        let in_commit = all.iter().map(|entry| entry.raw_path.clone()).collect();
        let index = self.index()?;
        remove_file(Path::new(&index))?;
        let env = [("GIT_INDEX_FILE", index.as_str())];
        let mut listed = Vec::new();
        for entry in all.iter().filter(|entry| keyed.selects(&entry.path)) {
            listed.extend_from_slice(&entry.line);
            listed.push(0);
        }
        git.bytes(
            at,
            &["update-index", "-z", "--index-info"],
            &env,
            Some(&listed),
        )?;
        let indexed = git.bytes(at, &["ls-files", "-s", "-z"], &env, None)?;
        let entries = entries(&indexed, 1);
        let reads_tree = String::from_utf8_lossy(&git.bytes(at, &["write-tree"], &env, None)?)
            .trim()
            .to_owned();
        Ok(Selected {
            entries,
            in_commit,
            reads_tree,
        })
    }

    #[cfg(test)]
    pub(crate) fn check_out(
        &self,
        git: &Unreplaced,
        at: &Path,
        selected: &Selected,
        now: Timestamp,
    ) -> Result<PathBuf, Error> {
        self.made()?;
        let _alone = hold_tree(&self.tree(), TreeLock::Exclusive)?;
        let tree = self.write_selected(git, at, selected)?;
        self.give_times(&tree, selected, &[], now)?;
        Ok(tree)
    }

    pub(crate) fn check_out_with(
        &self,
        git: &Unreplaced,
        at: &Path,
        selected: &Selected,
        made_for: &str,
        place: impl FnOnce(&Path, Paths<'_>) -> Result<Result<Vec<PlacedFile>, String>, Error>,
        now: Timestamp,
    ) -> Result<Result<PathBuf, String>, Error> {
        self.made()?;
        let _alone = hold_tree(&self.tree(), TreeLock::Exclusive)?;
        let tree = self.write_selected(git, at, selected)?;
        let mut held = Paths::new();
        for entry in &selected.entries {
            if let Ok(path) = std::str::from_utf8(&entry.raw_path) {
                held.hold(path, Holds::Reads).ok();
            }
        }
        let placed = match place(&tree, held)? {
            Ok(placed) => placed,
            Err(why) => return Ok(Err(why)),
        };
        self.give_times(&tree, selected, &placed, now)?;
        self.note_held(selected, &placed)?;
        let marker = self.dir.join(TREE_MADE_FOR);
        std::fs::write(&marker, made_for).map_err(|source| Error::Io {
            what: "write",
            path: marker.clone(),
            source,
        })?;
        Ok(Ok(tree))
    }

    fn note_held(&self, selected: &Selected, placed: &[PlacedFile]) -> Result<(), Error> {
        let mut noted = Vec::new();
        let placed = placed.iter().map(|file| file.path.as_bytes());
        for path in selected.in_commit.iter().map(Vec::as_slice).chain(placed) {
            noted.extend_from_slice(path);
            noted.push(0);
        }
        let path = self.dir.join(TREE_HOLDS);
        std::fs::write(&path, noted).map_err(|source| Error::Io {
            what: "write",
            path: path.clone(),
            source,
        })
    }

    fn write_selected(
        &self,
        git: &Unreplaced,
        at: &Path,
        selected: &Selected,
    ) -> Result<PathBuf, Error> {
        let tree = self.tree();
        unmade(&tree)?;
        std::fs::create_dir_all(&tree).map_err(|source| Error::Io {
            what: "create",
            path: tree.clone(),
            source,
        })?;
        let absolute = std::path::absolute(&tree).map_err(|source| Error::Io {
            what: "resolve",
            path: tree.clone(),
            source,
        })?;
        let written: Vec<&Entry> = selected
            .entries
            .iter()
            .filter(|entry| entry.is_written())
            .collect();
        let objects: Vec<&str> = written.iter().map(|entry| entry.object.as_str()).collect();
        git.each_blob(at, &objects, |index, blob| {
            write_entry(&absolute, written[index], blob)
        })?;
        Ok(absolute)
    }

    fn give_times(
        &self,
        tree: &Path,
        selected: &Selected,
        placed: &[PlacedFile],
        now: Timestamp,
    ) -> Result<(), Error> {
        let path = beside(&self.kept, KEPT_TIMES);
        let lock_path = beside(&self.kept, KEPT_TIMES_LOCK);
        let io = |what, path: &Path| {
            let path = path.to_path_buf();
            move |source| Error::Io { what, path, source }
        };
        if let Some(parent) = lock_path.parent() {
            std::fs::create_dir_all(parent).map_err(io("create", parent))?;
        }
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .map_err(io("open", &lock_path))?;
        lock.lock().map_err(io("lock", &lock_path))?;
        let mut given: BTreeMap<String, Given> = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(source) => return Err(io("read", &path)(source)),
        };
        let placed_keys: BTreeSet<String> = placed
            .iter()
            .map(|file| time_key(file.path.as_bytes()))
            .collect();
        let in_commit: BTreeSet<String> = selected
            .in_commit
            .iter()
            .map(|raw_path| time_key(raw_path))
            .collect();
        given.retain(|key, _| in_commit.contains(key) || placed_keys.contains(key));
        let dated = selected
            .entries
            .iter()
            .filter(|entry| entry.is_dated())
            .map(|entry| (entry.raw_path.as_slice(), entry.object.as_str()))
            .chain(
                placed
                    .iter()
                    .filter(|file| file.dated)
                    .map(|file| (file.path.as_bytes(), file.key.as_str())),
            );
        for (raw_path, object) in dated {
            let key = time_key(raw_path);
            let time = match given.get(&key) {
                Some(before) if before.object == object => before.time,
                Some(before) => now.max(
                    before
                        .time
                        .checked_add(SignedDuration::from_secs(1))
                        .unwrap_or(now),
                ),
                None => now,
            };
            given.insert(
                key,
                Given {
                    object: object.to_owned(),
                    time,
                },
            );
            let file = tree.join(OsStr::from_bytes(raw_path));
            std::fs::File::open(&file)
                .map_err(io("open", &file))?
                .set_modified(system_time(time))
                .map_err(io("date", &file))?;
        }
        let written = beside(&self.kept, &format!("{KEPT_TIMES}.new"));
        std::fs::write(&written, serde_json::to_vec(&given)?).map_err(io("write", &written))?;
        std::fs::rename(&written, &path).map_err(io("replace", &path))?;
        drop(lock);
        Ok(())
    }

    pub(crate) fn remove_tree(&self) -> Result<(), Error> {
        remove_tree_at(self.tree())
    }
}

pub(crate) fn remove_place_tree(state_dir: &Path, place: &str) -> Result<(), Error> {
    remove_tree_at(state_dir.join(KEYED_DIR).join(place).join(KEYED_TREE))
}

fn remove_tree_at(tree: PathBuf) -> Result<(), Error> {
    let Some(_alone) = hold_tree(&tree, TreeLock::Exclusive)? else {
        return Ok(());
    };
    unmade(&tree)
}

fn unmade(tree: &Path) -> Result<(), Error> {
    if let Some(dir) = tree.parent() {
        remove_file(&dir.join(TREE_MADE_FOR))?;
        remove_file(&dir.join(TREE_HOLDS))?;
    }
    match std::fs::remove_dir_all(tree) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(Error::Io {
            what: "remove",
            path: tree.to_path_buf(),
            source,
        }),
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum TreeLock {
    Shared,
    Exclusive,
}

pub(crate) fn hold_tree(tree: &Path, how: TreeLock) -> Result<Option<std::fs::File>, Error> {
    let Some(dir) = tree.parent().filter(|dir| dir.is_dir()) else {
        return Ok(None);
    };
    let path = dir.join(TREE_LOCK);
    let io = |what| {
        let path = path.clone();
        move |source| Error::Io { what, path, source }
    };
    let file = match std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(io("open")(source)),
    };
    match how {
        TreeLock::Shared => file.lock_shared().map_err(io("lock"))?,
        TreeLock::Exclusive => file.lock().map_err(io("lock"))?,
    }
    Ok(Some(file))
}

pub(crate) fn held_by_its_source(tree: &Path) -> std::io::Result<Vec<PathBuf>> {
    let noted = std::fs::read(tree.with_file_name(TREE_HOLDS))?;
    Ok(noted
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(OsStr::from_bytes(path)))
        .collect())
}

pub(crate) fn made_for(tree: &Path) -> Result<Option<String>, Error> {
    let Some(dir) = tree.parent() else {
        return Ok(None);
    };
    let path = dir.join(TREE_MADE_FOR);
    match std::fs::read_to_string(&path) {
        Ok(found) => Ok(Some(found)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(Error::Io {
            what: "read",
            path,
            source,
        }),
    }
}

fn write_entry(tree: &Path, entry: &Entry, blob: &mut dyn Read) -> Result<(), Error> {
    let file = entry.in_tree(tree);
    let io = |what, source| Error::Io {
        what,
        path: file.clone(),
        source,
    };
    folders_within(tree, entry)?;
    if entry.mode == SYMLINK {
        let mut target = Vec::new();
        blob.read_to_end(&mut target)
            .map_err(|source| io("read the link of", source))?;
        return std::os::unix::fs::symlink(OsStr::from_bytes(&target), &file)
            .map_err(|source| io("link", source));
    }
    let mut written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(if entry.is_executable() { 0o777 } else { 0o666 })
        .open(&file)
        .map_err(|source| io("create", source))?;
    std::io::copy(blob, &mut written).map_err(|source| io("write", source))?;
    Ok(())
}

fn folders_within(tree: &Path, entry: &Entry) -> Result<(), Error> {
    use std::path::Component;
    let relative = Path::new(OsStr::from_bytes(&entry.raw_path));
    let outside = |through: &Path| Error::WritesOutsideTree {
        path: entry.path.clone(),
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
    let mut at = tree.to_path_buf();
    for part in &parts[..parts.len() - 1] {
        at.push(part);
        match std::fs::symlink_metadata(&at) {
            Ok(found) if found.file_type().is_dir() => {}
            Ok(_) => return Err(outside(&at)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&at).map_err(|source| Error::Io {
                    what: "create",
                    path: at.clone(),
                    source,
                })?;
            }
            Err(source) => {
                return Err(Error::Io {
                    what: "look at",
                    path: at.clone(),
                    source,
                });
            }
        }
    }
    Ok(())
}

fn system_time(time: Timestamp) -> SystemTime {
    SystemTime::UNIX_EPOCH + std::time::Duration::try_from(time.as_duration()).unwrap_or_default()
}

fn remove_file(path: &Path) -> Result<(), Error> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(Error::Io {
            what: "remove",
            path: path.to_path_buf(),
            source,
        }),
    }
}

pub(crate) struct Keying {
    pub(crate) key: String,
    pub(crate) place: KeyedPlace,
    pub(crate) uses: Vec<UsedKey>,
    pub(crate) env_sha256: String,
    selected: Selected,
}

impl Keying {
    pub(crate) fn reads_tree(&self) -> &str {
        &self.selected.reads_tree
    }
}

pub(crate) fn env_not_recorded(job: jobs::JobId) -> String {
    format!(
        "job {job} holds no digest of the environment it ran with, so the key it ran under, and the keys of the builds placed for it, cannot be told"
    )
}

pub(crate) struct Fenced {
    tree: PathBuf,
    kept: PathBuf,
    sandbox: Sandbox,
}

impl Cx<'_> {
    pub(crate) fn key_at(
        &self,
        of: KeyOf<'_>,
        command: &[String],
        keyed: &Keyed,
        commit: &str,
    ) -> Result<Keying, Error> {
        self.key_at_with(
            of,
            command,
            keyed,
            commit,
            &jobs::env_sha256(self.passed_env),
        )
    }

    pub(crate) fn key_ran_at(
        &self,
        of: KeyOf<'_>,
        command: &[String],
        keyed: &Keyed,
        commit: &str,
        job: &Job,
    ) -> Result<Option<Keying>, Error> {
        job.spec
            .env_sha256
            .as_deref()
            .map(|env_sha256| self.key_at_with(of, command, keyed, commit, env_sha256))
            .transpose()
    }

    pub(crate) fn key_at_with(
        &self,
        of: KeyOf<'_>,
        command: &[String],
        keyed: &Keyed,
        commit: &str,
        env_sha256: &str,
    ) -> Result<Keying, Error> {
        let mut uses = Vec::new();
        for build in keyed.used() {
            uses.push(UsedKey {
                name: build.name.clone(),
                key: self
                    .key_at_with(
                        build.key_of(),
                        &build.command,
                        &build.keyed,
                        commit,
                        env_sha256,
                    )?
                    .key,
            });
        }
        let place = KeyedPlace::of(self.state_dir, &self.settings.holder, &self.settings.holder);
        let selected = place.select_at(&Unreplaced(self.git()), &self.repo.root, commit, keyed)?;
        let key = key_of(
            of,
            command,
            &selected.reads_tree,
            env_sha256,
            keyed.seen(),
            &uses,
        )?;
        Ok(Keying {
            key,
            place,
            uses,
            env_sha256: env_sha256.to_owned(),
            selected,
        })
    }

    pub(crate) fn fence_for(
        &self,
        keying: &Keying,
        keyed: &Keyed,
    ) -> Result<Result<Fenced, String>, Error> {
        let resolve = |path: PathBuf| {
            std::path::absolute(&path).map_err(|source| Error::Io {
                what: "resolve",
                path,
                source,
            })
        };
        let tree = resolve(keying.place.tree())?;
        let kept = resolve(keying.place.kept().to_path_buf())?;
        let checkouts = checkouts_of(&self.git(), self.state_dir, &self.repo.root)?;
        let walls = Walls {
            state_dir: self.state_dir,
            checkouts: &checkouts,
            tree: &tree,
            kept: &kept,
        };
        Ok(sandbox_of(keyed, &walls).map(|sandbox| Fenced {
            tree,
            kept,
            sandbox,
        }))
    }

    pub(crate) fn launch_keyed(
        &mut self,
        keying: &Keying,
        fenced: Fenced,
        run: &Run,
        seq: u32,
    ) -> Result<Result<(Job, PathBuf), String>, Stop> {
        self.wait_out_jobs_in(&fenced.tree, &fenced.kept)?;
        let now = self.clock.now();
        let uses: Vec<(&str, &str)> = keying
            .uses
            .iter()
            .map(|used| (used.name.as_str(), used.key.as_str()))
            .collect();
        let store: &store::Store = self.store;
        let state_dir = self.state_dir;
        let made_for = self.tag(seq);
        let dir = match keying.place.check_out_with(
            &Unreplaced(self.git()),
            &self.repo.root,
            &keying.selected,
            &made_for,
            |tree, held| {
                take_entries(store, state_dir, &uses, held, tree, now).map_err(Error::from)
            },
            now,
        )? {
            Ok(dir) => dir,
            Err(why) => {
                keying.place.remove_tree()?;
                return Ok(Err(why));
            }
        };
        std::fs::create_dir_all(&fenced.kept).map_err(|source| Error::Io {
            what: "create",
            path: fenced.kept.clone(),
            source,
        })?;
        self.prepare_tree(&dir)?;
        let job = self.launch(
            seq,
            Launch {
                command: run.command.clone(),
                dir: &dir,
                env: BTreeMap::new(),
                memory_max: run.memory_max,
                memory_needed: run.memory_needed,
                slots: run.slots.clone(),
                merge_check: self.lands_for_every_lane(),
                sandbox: Some(fenced.sandbox),
            },
        )?;
        Ok(Ok((job, dir)))
    }

    pub(crate) fn run_keyed(
        &mut self,
        candidate: &Candidate,
        check: &RunCheck,
        keyed: &Keyed,
        in_flight: InFlight,
    ) -> Result<CheckRecord, Stop> {
        let tree = self.tree_of(candidate.commit())?;
        let (job, keying) = match self.found_by_tag(in_flight.seq)? {
            Some(job) => {
                match self.key_ran_at(
                    KeyOf::Check,
                    &check.command,
                    keyed,
                    candidate.commit(),
                    &job,
                )? {
                    Some(keying) => (job, keying),
                    None => {
                        let waited = self.wait(job.id, check.time_limit, None)?;
                        let place = KeyedPlace::of(
                            self.state_dir,
                            &self.settings.holder,
                            &self.settings.holder,
                        );
                        place.remove_tree()?;
                        let record = CheckRecord {
                            job: Some(job.id.0),
                            stopped: crate::check::was_stopped(&waited.job),
                            ..CheckRecord::of(
                                check,
                                tree,
                                Judged::NoVerdict {
                                    why: env_not_recorded(job.id),
                                },
                                None,
                            )
                        };
                        self.log_check(&check.name, &record, 0);
                        return Ok(record);
                    }
                }
            }
            None => {
                let keying =
                    self.key_at(KeyOf::Check, &check.command, keyed, candidate.commit())?;
                if let Some(effect) = self.passed_under(check, &keying.key)? {
                    tracing::info!(
                        name: "check.reused",
                        unit = self.unit.id.0,
                        attempt = self.attempt,
                        check = check.name,
                        commit = candidate.commit(),
                        key = keying.key,
                        from_effect = effect,
                        "check.reused"
                    );
                    return Ok(CheckRecord {
                        reused_from: Some(effect),
                        ..CheckRecord::of(check, tree, Judged::Pass, Some(keying.key))
                    });
                }
                let fenced = match self.fence_for(&keying, keyed)? {
                    Ok(fenced) => fenced,
                    Err(why) => {
                        let record = CheckRecord::of(
                            check,
                            tree,
                            Judged::NoVerdict {
                                why: format!("{CANNOT_FENCE}: {why}"),
                            },
                            Some(keying.key),
                        );
                        self.log_check(&check.name, &record, 0);
                        return Ok(record);
                    }
                };
                let (job, dir) =
                    match self.launch_keyed(&keying, fenced, &Run::from(check), in_flight.seq)? {
                        Ok(launched) => launched,
                        Err(why) => {
                            let record = CheckRecord::of(
                                check,
                                tree,
                                Judged::NoVerdict { why },
                                Some(keying.key),
                            );
                            self.log_check(&check.name, &record, 0);
                            return Ok(record);
                        }
                    };
                tracing::info!(
                    name: "check.keyed",
                    unit = self.unit.id.0,
                    attempt = self.attempt,
                    check = check.name,
                    commit = candidate.commit(),
                    key = keying.key,
                    reads_tree = keying.selected.reads_tree,
                    tree = %dir.display(),
                    "check.keyed"
                );
                (job, keying)
            }
        };
        let waited = self.wait(job.id, check.time_limit, None)?;
        let never_launched = self.never_launched(check, &waited.job)?;
        if let Err(error) = keying.place.remove_tree() {
            tracing::warn!(
                name: "check.tree_kept",
                unit = self.unit.id.0,
                attempt = self.attempt,
                check = check.name,
                why = %error,
                "check.tree_kept"
            );
        }
        let this_run = NotOnRecordYet {
            job: &waited.job,
            files: &keying.key,
        };
        let key = Some(keying.key.clone());
        let record = self.record_of(check, tree, &waited, never_launched, key)?;
        Ok(CheckRecord {
            what_failed: self.unsteady_noted(check, &record, this_run)?,
            ..record
        })
    }

    pub(crate) fn passed_under(&self, check: &RunCheck, key: &str) -> Result<Option<i64>, Error> {
        let passes: Vec<i64> = self
            .store
            .sql()?
            .prepare(
                "SELECT effect FROM check_run WHERE key = ?1 AND verdict = 'pass' ORDER BY effect",
            )?
            .query_map(params![key], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        for effect in passes {
            if self.pass_counts_for(check, effect)? {
                return Ok(Some(effect));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::Path;
    use std::process::{Command, Stdio};

    use jiff::Timestamp;

    use super::{
        Entry, KeyedPlace, Unreplaced, Walls, checkouts_of, hold_trees, sandbox_of, write_entry,
    };
    use crate::git::Git;
    use crate::{DEFAULT_GIT_LIMIT, Keyed};

    fn git(dir: &Path, args: &[&str], input: &[u8]) -> String {
        let mut child = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn blob(dir: &Path, content: &[u8]) -> String {
        git(dir, &["hash-object", "-w", "--stdin"], content)
    }

    fn commit_of(dir: &Path, tree: &str) -> String {
        git(
            dir,
            &[
                "-c",
                "user.name=wf",
                "-c",
                "user.email=wf@localhost",
                "commit-tree",
                tree,
                "-m",
                "made by hand",
            ],
            b"",
        )
    }

    fn files_under(dir: &Path) -> Vec<String> {
        let mut found = Vec::new();
        let mut left = vec![dir.to_path_buf()];
        while let Some(at) = left.pop() {
            for entry in std::fs::read_dir(&at).unwrap() {
                let path = entry.unwrap().path();
                let kind = std::fs::symlink_metadata(&path).unwrap().file_type();
                if kind.is_dir() {
                    left.push(path);
                } else {
                    found.push(
                        path.strip_prefix(dir)
                            .unwrap()
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
            }
        }
        found.sort();
        found
    }

    struct Repo {
        _held: tempfile::TempDir,
        root: std::path::PathBuf,
        state: std::path::PathBuf,
    }

    fn repo() -> Repo {
        let held = tempfile::tempdir().unwrap();
        let root = held.path().join("repo");
        let state = held.path().join("state");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        git(&root, &["init", "-q"], b"");
        Repo {
            _held: held,
            root,
            state,
        }
    }

    fn unreplaced() -> Unreplaced<'static> {
        Unreplaced(Git::limited_to(DEFAULT_GIT_LIMIT))
    }

    #[test]
    fn a_tree_holding_a_link_and_a_folder_of_one_name_writes_exactly_the_keyed_files_and_nothing_outside_the_tree()
     {
        let repo = repo();
        let outside = repo.state.parent().unwrap().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let inside = blob(&repo.root, b"inside");
        let folder = git(
            &repo.root,
            &["mktree"],
            format!("100644 blob {inside}\tx\n").as_bytes(),
        );
        let link = blob(&repo.root, outside.to_string_lossy().as_bytes());
        let root = git(
            &repo.root,
            &["mktree"],
            format!("120000 blob {link}\ta\n040000 tree {folder}\ta\n").as_bytes(),
        );
        let commit = commit_of(&repo.root, &root);
        let place = KeyedPlace::of(&repo.state, "holder", "holder");
        let keyed = Keyed::reads(["**"]).unwrap();
        let selected = place
            .select_at(&unreplaced(), &repo.root, &commit, &keyed)
            .unwrap();
        let keyed_files = git(
            &repo.root,
            &["ls-tree", "-r", "--name-only", &selected.reads_tree],
            b"",
        );
        let tree = place
            .check_out(&unreplaced(), &repo.root, &selected, Timestamp::UNIX_EPOCH)
            .unwrap();
        assert_eq!(files_under(&outside), Vec::<String>::new());
        assert_eq!(files_under(&tree), vec![keyed_files.clone()]);
        assert_eq!(keyed_files, "a/x");
        assert_eq!(std::fs::read(tree.join("a/x")).unwrap(), b"inside");
    }

    #[test]
    fn a_key_that_uses_no_build_hashes_exactly_what_it_hashed_before_builds_could_be_used() {
        use sha2::{Digest, Sha256};
        let hex = |bytes: &[u8]| -> String {
            Sha256::digest(bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect()
        };
        let command = [String::from("make")];
        let sees = [String::from("~/.cargo")];
        let check = super::key_of(super::KeyOf::Check, &command, "t", "e", &sees, &[]).unwrap();
        assert_eq!(
            check,
            hex(b"wf check key 2\n{\"command\":[\"make\"],\"reads_tree\":\"t\",\"env_sha256\":\"e\",\"sees\":[\"~/.cargo\"]}")
        );
        let keeps = [String::from("out/**")];
        let build = super::key_of(
            super::KeyOf::Build { keeps: &keeps },
            &command,
            "t",
            "e",
            &[],
            &[],
        )
        .unwrap();
        assert_eq!(
            build,
            hex(b"wf build key 1\n{\"command\":[\"make\"],\"reads_tree\":\"t\",\"env_sha256\":\"e\",\"sees\":[],\"keeps\":[\"out/**\"]}")
        );
        let used = [super::UsedKey {
            name: String::from("out"),
            key: build,
        }];
        assert_ne!(
            super::key_of(super::KeyOf::Check, &command, "t", "e", &sees, &used).unwrap(),
            check
        );
    }

    #[test]
    fn a_replaced_blob_is_keyed_and_written_as_the_commit_holds_it() {
        let repo = repo();
        let original = blob(&repo.root, b"original");
        let replacement = blob(&repo.root, b"replacement");
        let root = git(
            &repo.root,
            &["mktree"],
            format!("100644 blob {original}\tf.txt\n").as_bytes(),
        );
        let commit = commit_of(&repo.root, &root);
        git(&repo.root, &["replace", &original, &replacement], b"");
        let place = KeyedPlace::of(&repo.state, "holder", "holder");
        let keyed = Keyed::reads(["*.txt"]).unwrap();
        let selected = place
            .select_at(&unreplaced(), &repo.root, &commit, &keyed)
            .unwrap();
        assert_eq!(selected.reads_tree, root);
        let tree = place
            .check_out(&unreplaced(), &repo.root, &selected, Timestamp::UNIX_EPOCH)
            .unwrap();
        assert_eq!(std::fs::read(tree.join("f.txt")).unwrap(), b"original");
    }

    #[test]
    fn a_file_is_never_written_through_a_link_or_a_path_that_leaves_the_tree() {
        let held = tempfile::tempdir().unwrap();
        let tree = held.path().join("tree");
        let outside = held.path().join("outside");
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, tree.join("a")).unwrap();
        for path in ["a/x", "../x", "b/../../x"] {
            let entry = Entry {
                line: Vec::new(),
                raw_path: path.as_bytes().to_vec(),
                path: path.to_owned(),
                mode: String::from("100644"),
                object: String::new(),
            };
            let refused = write_entry(&tree, &entry, &mut &b"written"[..]).unwrap_err();
            assert!(
                matches!(refused, crate::Error::WritesOutsideTree { .. }),
                "{path}: {refused}"
            );
        }
        assert_eq!(files_under(&outside), Vec::<String>::new());
        assert!(!held.path().join("x").exists());
    }

    fn home() -> std::path::PathBuf {
        std::path::PathBuf::from(std::env::var_os("HOME").unwrap())
    }

    fn git_limit() -> Git<'static> {
        Git::limited_to(DEFAULT_GIT_LIMIT)
    }

    #[test]
    fn a_linked_worktree_and_its_main_checkout_are_both_hidden_whichever_one_the_fence_starts_from()
    {
        let repo = repo();
        git(
            &repo.root,
            &[
                "-c",
                "user.name=wf",
                "-c",
                "user.email=wf@localhost",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "first",
            ],
            b"",
        );
        let linked = repo.state.parent().unwrap().join("linked");
        git(
            &repo.root,
            &["worktree", "add", "-q", linked.to_str().unwrap()],
            b"",
        );
        let real = |path: &Path| std::fs::canonicalize(path).unwrap();
        for start in [&repo.root, &linked] {
            let checkouts: Vec<_> = checkouts_of(&git_limit(), &repo.state, start)
                .unwrap()
                .iter()
                .map(|path| real(path))
                .collect();
            for wanted in [&repo.root, &linked] {
                assert!(
                    checkouts.contains(&real(wanted)),
                    "{} from {}: {checkouts:?}",
                    wanted.display(),
                    start.display()
                );
            }
        }
    }

    #[test]
    fn a_fence_lists_the_work_trees_only_while_no_lane_adds_or_removes_one() {
        let repo = repo();
        let adding = hold_trees(&repo.state).unwrap();
        std::thread::scope(|scope| {
            let listing = scope.spawn(|| checkouts_of(&git_limit(), &repo.state, &repo.root));
            std::thread::sleep(std::time::Duration::from_millis(300));
            assert!(
                !listing.is_finished(),
                "hold the trees lock around git worktree list: git fails to list work trees while another git removes one"
            );
            drop(adding);
            assert!(listing.join().unwrap().unwrap().contains(&repo.root));
        });
    }

    #[test]
    fn a_state_folder_reached_through_a_link_is_hidden_at_its_real_place_too() {
        let held = tempfile::tempdir().unwrap();
        let real = held.path().join("real-state");
        let checkout = held.path().join("checkout");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::create_dir_all(&checkout).unwrap();
        let link = held.path().join("state");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let sandbox = sandbox_of(
            &Keyed::reads(["*"]).unwrap(),
            &Walls {
                state_dir: &link,
                checkouts: std::slice::from_ref(&checkout),
                tree: &link.join("tree"),
                kept: &link.join("kept"),
            },
        )
        .unwrap();
        let real = std::fs::canonicalize(&real).unwrap();
        assert!(sandbox.hidden.contains(&link), "{:?}", sandbox.hidden);
        assert!(sandbox.hidden.contains(&real), "{:?}", sandbox.hidden);
    }

    #[test]
    fn a_seen_path_that_is_holds_or_lies_inside_the_checkout_or_the_state_folder_is_refused_by_name()
     {
        let in_home = tempfile::tempdir_in(home()).unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let checkout = in_home.path().join("checkout");
        let state = elsewhere.path().join("state");
        let inside = checkout.join("tools");
        for dir in [&checkout, &state, &inside] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let walls = Walls {
            state_dir: &state,
            checkouts: std::slice::from_ref(&checkout),
            tree: &state.join("tree"),
            kept: &state.join("kept"),
        };
        let shown = |path: &Path| path.to_str().unwrap().to_owned();
        for (seen, how) in [
            (String::from("~/"), "holds the checkout"),
            (shown(&checkout), "is the checkout"),
            (shown(&inside), "lies inside the checkout"),
            (shown(&state), "is the state folder"),
            (String::from("/var/tmp"), "a shared temporary folder"),
        ] {
            let keyed = Keyed::reads(["*"]).unwrap().sees([seen.as_str()]).unwrap();
            let why = sandbox_of(&keyed, &walls).unwrap_err();
            assert!(why.contains(&seen) && why.contains(how), "{seen}: {why}");
        }
    }

    #[test]
    fn check_and_build_keys_hash_the_same_bytes_they_always_have() {
        let command = [String::from("cargo"), String::from("test")];
        let sees = [String::from("/usr/bin/cc")];
        let uses = [super::UsedKey {
            name: String::from("deps"),
            key: String::from("ab"),
        }];
        let check =
            super::key_of(super::KeyOf::Check, &command, "tree", "env", &sees, &[]).unwrap();
        let keeps = [String::from("target/**")];
        let build = super::key_of(
            super::KeyOf::Build { keeps: &keeps },
            &command,
            "tree",
            "env",
            &sees,
            &uses,
        )
        .unwrap();
        assert_eq!(
            (check.as_str(), build.as_str()),
            (
                "0cb8cf0fff21abbd2570ed5b3ad0a95c3a0ac0756a62cb05d4e0092899892795",
                "51c2cd4ced6528664a56c960166dd2e49d785e34a17a68f47522b89071ffa496"
            )
        );
    }
}

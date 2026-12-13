use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use jiff::{SignedDuration, Timestamp};
use os::Sandbox;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::check::{CANNOT_FENCE, CheckRecord, Globs, Judged, RunCheck};
use crate::git::Git;
use crate::journal::InFlight;
use crate::session::Candidate;
use crate::wait::Launch;
use crate::{Cx, Error, Stop, kept_dir};

pub const KEYED_DIR: &str = "keyed";
pub const KEYED_TREE: &str = "tree";
pub const KEY_ENCODING: &str = "wf check key 2";
pub const HOME_PREFIX: &str = "~/";
const INDEX: &str = "index";
const SEEN_INDEX: &str = "seen.index";
const TIMES: &str = "times.json";
const GITLINK: &str = "160000";
const SYMLINK: &str = "120000";
const EXECUTABLE: &str = "100755";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "KeyedPatterns", into = "KeyedPatterns")]
pub struct Keyed {
    reads: Globs,
    sees: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyedPatterns {
    reads: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sees: Vec<String>,
}

impl TryFrom<KeyedPatterns> for Keyed {
    type Error = Error;

    fn try_from(patterns: KeyedPatterns) -> Result<Keyed, Error> {
        let mut keyed = Keyed::reads(patterns.reads)?;
        for path in &patterns.sees {
            seen_form(path)?;
        }
        keyed.sees = patterns.sees;
        Ok(keyed)
    }
}

impl From<Keyed> for KeyedPatterns {
    fn from(keyed: Keyed) -> KeyedPatterns {
        KeyedPatterns {
            reads: keyed.reads.patterns().to_vec(),
            sees: keyed.sees,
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
        })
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
    pub(crate) checkout: &'a Path,
    pub(crate) tree: &'a Path,
    pub(crate) kept: &'a Path,
}

pub(crate) fn sandbox_of(keyed: &Keyed, walls: &Walls<'_>) -> Result<Sandbox, String> {
    let home = home()?;
    let absolute = |path: &Path| {
        std::path::absolute(path)
            .map_err(|error| format!("cannot resolve {}: {error}", path.display()))
    };
    let mut hidden = vec![home.clone()];
    for path in [walls.checkout, walls.state_dir] {
        let path = absolute(path)?;
        if !hidden.contains(&path) {
            hidden.push(path);
        }
    }
    let mut read_only = Vec::new();
    for path in keyed.seen() {
        if let Some(at) = missing_seen(path, &home) {
            return Err(format!(
                "the check sees {path}, and {} does not exist here",
                at.display()
            ));
        }
        read_only.push(seen_at(path, &home));
    }
    Ok(Sandbox {
        hidden,
        writable: vec![absolute(walls.tree)?, absolute(walls.kept)?],
        read_only,
    })
}

#[derive(Serialize)]
struct KeyInput<'a> {
    command: &'a [String],
    reads_tree: &'a str,
    env_sha256: &'a str,
    sees: &'a [String],
}

fn key_of(
    command: &[String],
    reads_tree: &str,
    env_sha256: &str,
    sees: &[String],
) -> Result<String, Error> {
    let mut hasher = Sha256::new();
    hasher.update(KEY_ENCODING.as_bytes());
    hasher.update(b"\n");
    hasher.update(serde_json::to_vec(&KeyInput {
        command,
        reads_tree,
        env_sha256,
        sees,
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
    in_commit: BTreeSet<String>,
    pub(crate) reads_tree: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Given {
    object: String,
    time: Timestamp,
}

pub(crate) struct KeyedPlace {
    dir: PathBuf,
}

impl KeyedPlace {
    pub(crate) fn of(state_dir: &Path, holder: &str) -> KeyedPlace {
        KeyedPlace {
            dir: state_dir.join(KEYED_DIR).join(holder),
        }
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
        git: &Git,
        root: &Path,
        commit: &str,
        keyed: &Keyed,
    ) -> Result<Selected, Error> {
        let listing = git.bytes(root, &["ls-tree", "-r", "-z", "--full-tree", commit], None)?;
        self.selected(git, root, entries(&listing, 2), keyed)
    }

    pub(crate) fn select_as_it_stands(
        &self,
        git: &Git,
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
        let real = git.run(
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
        git.bytes_with(work_tree, &["add", "-A"], &env, None)?;
        let listing = git.bytes_with(work_tree, &["ls-files", "-s", "-z"], &env, None)?;
        remove_file(&seen)?;
        self.selected(git, work_tree, entries(&listing, 1), keyed)
    }

    fn selected(
        &self,
        git: &Git,
        at: &Path,
        all: Vec<Entry>,
        keyed: &Keyed,
    ) -> Result<Selected, Error> {
        self.made()?;
        let in_commit = all.iter().map(|entry| time_key(&entry.raw_path)).collect();
        let entries: Vec<Entry> = all
            .into_iter()
            .filter(|entry| keyed.selects(&entry.path))
            .collect();
        let index = self.index()?;
        remove_file(Path::new(&index))?;
        let env = [("GIT_INDEX_FILE", index.as_str())];
        let mut listed = Vec::new();
        for entry in &entries {
            listed.extend_from_slice(&entry.line);
            listed.push(0);
        }
        git.bytes_with(
            at,
            &["update-index", "-z", "--index-info"],
            &env,
            Some(&listed),
        )?;
        let reads_tree =
            String::from_utf8_lossy(&git.bytes_with(at, &["write-tree"], &env, None)?)
                .trim()
                .to_owned();
        Ok(Selected {
            entries,
            in_commit,
            reads_tree,
        })
    }

    pub(crate) fn check_out(
        &self,
        git: &Git,
        at: &Path,
        selected: &Selected,
        now: Timestamp,
    ) -> Result<PathBuf, Error> {
        let tree = self.tree();
        self.remove_tree()?;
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
        self.give_times(&absolute, selected, now)?;
        Ok(absolute)
    }

    fn give_times(&self, tree: &Path, selected: &Selected, now: Timestamp) -> Result<(), Error> {
        let path = self.dir.join(TIMES);
        let mut given: BTreeMap<String, Given> = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(source) => {
                return Err(Error::Io {
                    what: "read",
                    path,
                    source,
                });
            }
        };
        given.retain(|key, _| selected.in_commit.contains(key));
        for entry in selected.entries.iter().filter(|entry| entry.is_dated()) {
            let key = time_key(&entry.raw_path);
            let time = match given.get(&key) {
                Some(before) if before.object == entry.object => before.time,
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
                    object: entry.object.clone(),
                    time,
                },
            );
            let file = entry.in_tree(tree);
            let io = |what, source| Error::Io {
                what,
                path: file.clone(),
                source,
            };
            std::fs::File::open(&file)
                .map_err(|source| io("open", source))?
                .set_modified(system_time(time))
                .map_err(|source| io("date", source))?;
        }
        let written = self.dir.join(format!("{TIMES}.new"));
        std::fs::write(&written, serde_json::to_vec(&given)?).map_err(|source| Error::Io {
            what: "write",
            path: written.clone(),
            source,
        })?;
        std::fs::rename(&written, &path).map_err(|source| Error::Io {
            what: "replace",
            path,
            source,
        })
    }

    pub(crate) fn remove_tree(&self) -> Result<(), Error> {
        let tree = self.tree();
        match std::fs::remove_dir_all(&tree) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(source) => Err(Error::Io {
                what: "remove",
                path: tree,
                source,
            }),
        }
    }
}

fn write_entry(tree: &Path, entry: &Entry, blob: &mut dyn Read) -> Result<(), Error> {
    let file = entry.in_tree(tree);
    let io = |what, source| Error::Io {
        what,
        path: file.clone(),
        source,
    };
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|source| io("create", source))?;
    }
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
    place: KeyedPlace,
    selected: Selected,
}

impl Cx<'_> {
    pub(crate) fn key_at(
        &self,
        check: &RunCheck,
        keyed: &Keyed,
        commit: &str,
    ) -> Result<Keying, Error> {
        let place = KeyedPlace::of(self.state_dir, &self.settings.holder);
        let selected = place.select_at(&self.git(), &self.repo.root, commit, keyed)?;
        let key = key_of(
            &check.command,
            &selected.reads_tree,
            &jobs::env_sha256(self.passed_env),
            keyed.seen(),
        )?;
        Ok(Keying {
            key,
            place,
            selected,
        })
    }

    pub(crate) fn run_keyed(
        &mut self,
        candidate: &Candidate,
        check: &RunCheck,
        keyed: &Keyed,
        in_flight: InFlight,
    ) -> Result<CheckRecord, Stop> {
        let keying = self.key_at(check, keyed, candidate.commit())?;
        let tree = self.tree_of(candidate.commit())?;
        let (job, key) = match self.found_by_tag(in_flight.seq)? {
            Some(job) => {
                let env_sha256 = job
                    .spec
                    .env_sha256
                    .as_deref()
                    .ok_or(Error::NoEnvDigest { job: job.id })?;
                let key = key_of(
                    &check.command,
                    &keying.selected.reads_tree,
                    env_sha256,
                    keyed.seen(),
                )?;
                (job, key)
            }
            None => {
                if let Some(effect) = self.passed_under(&keying.key)? {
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
                let resolve = |path: PathBuf| {
                    std::path::absolute(&path).map_err(|source| Error::Io {
                        what: "resolve",
                        path,
                        source,
                    })
                };
                let own_tree = resolve(keying.place.tree())?;
                let kept = resolve(kept_dir(self.state_dir, &self.settings.holder))?;
                let walls = Walls {
                    state_dir: self.state_dir,
                    checkout: &self.repo.root,
                    tree: &own_tree,
                    kept: &kept,
                };
                let sandbox = match sandbox_of(keyed, &walls) {
                    Ok(sandbox) => sandbox,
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
                self.wait_out_jobs_in(&own_tree)?;
                let dir = keying.place.check_out(
                    &self.git(),
                    &self.repo.root,
                    &keying.selected,
                    self.clock.now(),
                )?;
                std::fs::create_dir_all(&kept).map_err(|source| Error::Io {
                    what: "create",
                    path: kept.clone(),
                    source,
                })?;
                self.prepare_tree(&dir)?;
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
                let job = self.launch(
                    in_flight.seq,
                    Launch {
                        command: check.command.clone(),
                        dir: &dir,
                        env: BTreeMap::new(),
                        memory_max: check.memory_max,
                        memory_needed: check.memory_needed,
                        slots: check.slots.clone(),
                        sandbox: Some(sandbox),
                    },
                )?;
                (job, keying.key)
            }
        };
        let waited = self.wait(job.id, check.time_limit, None)?;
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
        self.record_of(check, tree, &waited, Some(key))
    }

    fn passed_under(&self, key: &str) -> Result<Option<i64>, Error> {
        Ok(self
            .store
            .sql()
            .query_row(
                "SELECT effect FROM check_run WHERE key = ?1 AND verdict = 'pass' ORDER BY effect LIMIT 1",
                params![key],
                |row| row.get(0),
            )
            .optional()?)
    }
}

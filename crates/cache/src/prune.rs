use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use machines::entry::State;
use rusqlite::params;
use store::Store;

use crate::Error;
use crate::files::{ASSEMBLING_DIR, ENTRIES_DIR, Entries, Lock, SCRATCH_DIR, io, remove_dir};
use crate::row::{EntryChange, change_entry, state_of};
use crate::seen::entries_in;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pruned {
    pub pruned: Vec<String>,
    pub in_use: Vec<String>,
    pub cleared: Vec<String>,
    pub scratch: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Unused {
    published: Vec<String>,
    left: Vec<String>,
    scratch: Vec<String>,
}

impl Unused {
    pub fn folders(&self, state_dir: &Path) -> Vec<(String, PathBuf)> {
        let entries = Entries::of(state_dir);
        let of_entries =
            self.published.iter().chain(&self.left).flat_map(|key| {
                [entries.entry(key), entries.assembling(key)].map(|dir| (key, dir))
            });
        let of_scratch = self.scratch.iter().map(|key| (key, entries.scratch(key)));
        of_entries
            .chain(of_scratch)
            .filter(|(_, dir)| dir.exists())
            .map(|(key, dir)| (key.clone(), dir))
            .collect()
    }
}

pub fn unused(store: &Store, state_dir: &Path, unused_since: Timestamp) -> Result<Unused, Error> {
    let entries = Entries::of(state_dir);
    let published = store
        .sql()?
        .prepare(
            "SELECT key FROM cache_entry WHERE state = 'published' AND used_at < ?1 ORDER BY key",
        )?
        .query_map(params![unused_since.as_millisecond()], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let mut in_folders: Vec<String> = entries.keys_in(ENTRIES_DIR)?;
    in_folders.extend(entries.keys_in(ASSEMBLING_DIR)?);
    in_folders.sort();
    in_folders.dedup();
    let mut left = Vec::new();
    for key in in_folders {
        if state_of(store.sql()?, &key)? == State::Absent {
            left.push(key);
        }
    }
    let mut scratch = Vec::new();
    for key in entries.keys_in(SCRATCH_DIR)? {
        if is_unwritten_since(&entries.scratch(&key), unused_since)? {
            scratch.push(key);
        }
    }
    Ok(Unused {
        published,
        left,
        scratch,
    })
}

pub fn forget_every_entry(
    store: &mut Store,
    actor: &str,
    why: &str,
    now: Timestamp,
) -> Result<usize, Error> {
    let mut forgotten = 0;
    for row in entries_in(store.sql()?, None)? {
        let asked = match (row.state, row.builder) {
            (State::Published, _) => EntryChange::Prune {
                unused_since: Timestamp::MAX,
            },
            (State::Building, Some(of)) => EntryChange::BuilderLost { of },
            _ => continue,
        };
        let mut change = store.change()?;
        change_entry(&mut change, &row.key, asked, actor, why, now)?;
        change.commit()?;
        forgotten += 1;
    }
    Ok(forgotten)
}

fn is_unwritten_since(folder: &Path, unused_since: Timestamp) -> Result<bool, Error> {
    Ok(last_written(folder)?.is_none_or(|at| at < unused_since))
}

pub fn prune(
    store: &mut Store,
    state_dir: &Path,
    actor: &str,
    unused_for: SignedDuration,
    now: Timestamp,
) -> Result<Pruned, Error> {
    let entries = Entries::of(state_dir);
    let unused_since = now.checked_sub(unused_for).unwrap_or(Timestamp::MIN);
    let unused = unused(store, state_dir, unused_since)?;
    let mut pruned = Pruned::default();
    for key in unused.published {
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
            actor,
            &note,
            now,
        )?;
        change.commit()?;
        if changed.is_some() {
            entries.clear(&key)?;
            pruned.pruned.push(key);
        }
    }
    for key in unused.left {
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
    for key in unused.scratch {
        let Some(_alone) = entries.hold_writing(&key, Lock::ExclusiveIfFree)? else {
            continue;
        };
        let scratch = entries.scratch(&key);
        if !is_unwritten_since(&scratch, unused_since)? {
            continue;
        }
        remove_dir(&scratch)?;
        tracing::info!(name: "build.scratch_pruned", key, "build.scratch_pruned");
        pruned.scratch.push(key);
    }
    Ok(pruned)
}

fn last_written(folder: &Path) -> Result<Option<Timestamp>, Error> {
    let mut newest: Option<Timestamp> = None;
    let mut left = vec![folder.to_path_buf()];
    while let Some(at) = left.pop() {
        let meta = match std::fs::symlink_metadata(&at) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(source) => return Err(io("look at", &at)(source)),
        };
        let written = meta
            .modified()
            .ok()
            .and_then(|time| Timestamp::try_from(time).ok());
        newest = newest.max(written);
        if meta.file_type().is_dir() {
            let listing = match std::fs::read_dir(&at) {
                Ok(listing) => listing,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(source) => return Err(io("list", &at)(source)),
            };
            for listed in listing {
                left.push(listed.map_err(io("list", &at))?.path());
            }
        }
    }
    Ok(newest)
}

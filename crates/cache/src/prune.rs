use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use machines::entry::State;
use rusqlite::params;
use store::Store;

use crate::Error;
use crate::files::{ASSEMBLING_DIR, ENTRIES_DIR, Entries, Lock, SCRATCH_DIR, io, remove_dir};
use crate::row::{EntryChange, change_entry, state_of};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pruned {
    pub pruned: Vec<String>,
    pub in_use: Vec<String>,
    pub cleared: Vec<String>,
    pub scratch: Vec<String>,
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
    let old: Vec<String> = store
        .sql()?
        .prepare(
            "SELECT key FROM cache_entry WHERE state = 'published' AND used_at < ?1 ORDER BY key",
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
    for key in entries.keys_in(SCRATCH_DIR)? {
        let Some(_alone) = entries.hold_writing(&key, Lock::ExclusiveIfFree)? else {
            continue;
        };
        let scratch = entries.scratch(&key);
        if last_written(&scratch)?.is_some_and(|at| at >= unused_since) {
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

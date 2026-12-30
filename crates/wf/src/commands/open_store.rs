use std::path::Path;
use std::time::Duration;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use store::Store;

use crate::logging::log_path;

pub const DATABASE_FILE: &str = "state.db";
const A_LIVE_PROCESS_LOGS_WITHIN: SignedDuration = SignedDuration::from_secs(10);
const WAITS_FOR_THE_LOG: Duration = Duration::from_millis(200);

pub fn open_store(state_dir: &Path, now: Timestamp) -> anyhow::Result<Store> {
    listed(state_dir, now, open_store_with(state_dir, now, Store::open))
}

pub fn open_store_reporting_moves(state_dir: &Path, now: Timestamp) -> anyhow::Result<Store> {
    listed(
        state_dir,
        now,
        open_store_with(state_dir, now, Store::open_reporting_moves),
    )
}

pub fn open_store_as_it_stands(state_dir: &Path, now: Timestamp) -> anyhow::Result<Store> {
    listed(
        state_dir,
        now,
        open_store_with(state_dir, now, Store::open_as_it_stands),
    )
}

pub fn open_store_to_show(state_dir: &Path, now: Timestamp) -> anyhow::Result<Store> {
    listed(
        state_dir,
        now,
        open_store_with(state_dir, now, Store::open_to_show),
    )
}

pub fn with_the_store_or_an_empty_one_aside<T>(
    state_dir: &Path,
    now: Timestamp,
    read: impl FnOnce(&mut Store) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    if state_dir.join(DATABASE_FILE).try_exists()? {
        return read(&mut open_store(state_dir, now)?);
    }
    let aside = tempfile::tempdir().context("cannot make a temporary directory")?;
    let mut empty = open_store_with(aside.path(), now, Store::open)?;
    read(&mut empty)
}

pub fn open_store_being_restored(staging: &Path, now: Timestamp) -> anyhow::Result<Store> {
    open_store_with(staging, now, Store::open)
}

fn listed(
    state_dir: &Path,
    now: Timestamp,
    opened: anyhow::Result<Store>,
) -> anyhow::Result<Store> {
    let store = opened?;
    crate::factories_here::enter(state_dir, &store);
    log_what_a_killed_process_left_out(state_dir, now, &store);
    Ok(store)
}

fn log_what_a_killed_process_left_out(state_dir: &Path, now: Timestamp, store: &Store) {
    let log = log_path(state_dir);
    if !log.exists() {
        return;
    }
    let compared = os::busy_for_at_most(WAITS_FOR_THE_LOG, || {
        let Some(after_row) = store.last_row_before_rows_were_logged()? else {
            return Ok(0);
        };
        let saved_before = now.checked_sub(A_LIVE_PROCESS_LOGS_WITHIN)?;
        anyhow::Ok(logdb::add_left_out(
            &log,
            store.sql()?,
            after_row,
            saved_before,
            store::detail_as_logged,
        )?)
    });
    match compared {
        Ok(0) => {}
        Ok(added) => tracing::info!(name: "log.added_later", added, "log.added_later"),
        Err(error) => {
            tracing::info!(name: "log.not_compared", error = format!("{error:#}"), "log.not_compared");
        }
    }
}

pub fn open_store_to_move_the_run(
    state_dir: &Path,
    now: Timestamp,
    mut while_nobody_writes: impl FnMut(&store::Standing<'_>) -> anyhow::Result<()>,
) -> anyhow::Result<Store> {
    let opened = open_store_with(state_dir, now, |path, id_if_new| {
        Store::open_to_move_the_run(path, id_if_new, &mut |standing| {
            while_nobody_writes(standing)
                .map_err(anyhow::Error::reallocate_into_boxed_dyn_error_without_backtrace)
        })
    });
    listed(state_dir, now, opened)
}

fn open_store_with(
    state_dir: &Path,
    now: Timestamp,
    open: impl FnOnce(&Path, uuid::Uuid) -> Result<Store, store::Error>,
) -> anyhow::Result<Store> {
    let path = state_dir.join(DATABASE_FILE);
    let id_if_new = crate::uuid_v7(now);
    #[cfg(test)]
    store::copy_a_new_store_to(&path, id_if_new).ok();
    let store = match open(&path, id_if_new) {
        Err(error @ (store::Error::SchemaTooNew { .. } | store::Error::BeforeTheMove(_))) => {
            return Err(error.into());
        }
        opened => opened.with_context(|| format!("cannot open the state at {}", path.display()))?,
    };
    if store.migrated_on_open() {
        crate::hook::which_build::ask_again(state_dir);
    }
    store.tell_running_build_once_asked()?;
    Ok(store)
}

#[cfg(test)]
pub fn open_a_store_of_a_test(path: &Path, id_if_new: uuid::Uuid) -> Store {
    #![allow(clippy::unwrap_used)]
    store::copy_a_new_store_to(path, id_if_new).unwrap();
    Store::open(path, id_if_new).unwrap()
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_store_wf_opens_is_told_the_running_build_so_rows_of_another_build_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let store = super::open_store(dir.path(), crate::now()).unwrap();
        for conn in [store.sql().unwrap(), &store.read_only().unwrap()] {
            assert_eq!(
                store::told_build(conn).unwrap().as_deref(),
                Some(os::Build::running().unwrap().hex())
            );
        }
    }
}

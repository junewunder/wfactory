use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use machines::entry::State;
use store::{Change, Store};

pub use cache::{
    ASSEMBLING_DIR, BUILDS_DIR, DEFAULT_BUILDS_KEPT_UNUSED, ENTRIES_DIR, Entries, EntryRow,
    FILES_DIR, KeptFile, LOCKS_DIR, MANIFEST, Manifest, Placing, Pruned, SCRATCH_DIR, Taken,
    take_entry,
};
pub(crate) use cache::{
    Builder, EntryChange, Holds, Lock, Paths, PlacedFile, entry_of, kept_in, last_claimed_at,
    nothing_matched, state_of, take_entries, take_entries_resuming, used,
};

use crate::check::Globs;
use crate::{Error, LANE_ACTOR};

impl cache::Selects for Globs {
    fn selects(&self, path: &str) -> bool {
        self.matches(path)
    }

    fn patterns(&self) -> &[String] {
        Globs::patterns(self)
    }
}

pub(crate) fn change_entry(
    change: &mut Change<'_>,
    key: &str,
    asked: EntryChange,
    note: &str,
    now: Timestamp,
) -> Result<Option<State>, Error> {
    Ok(cache::change_entry(
        change, key, asked, LANE_ACTOR, note, now,
    )?)
}

pub(crate) fn prune(
    store: &mut Store,
    state_dir: &Path,
    unused_for: SignedDuration,
    now: Timestamp,
) -> Result<Pruned, Error> {
    Ok(cache::prune(store, state_dir, LANE_ACTOR, unused_for, now)?)
}

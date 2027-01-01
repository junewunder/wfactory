#![deny(clippy::print_stdout, clippy::print_stderr)]

mod cache;
mod error;
mod files;
mod key;
mod pages;
mod prune;
mod row;
mod seen;
mod serve;

pub use crate::cache::{
    CACHE_ACTOR, Cache, Claim, Entry, Got, Hit, STATE_DATABASE, STEP_POLL, WRITER_DROPPED,
    WRITER_GONE, Writer,
};
pub use crate::error::Error;
pub use crate::files::{
    ASSEMBLING_DIR, BUILDS_DIR, DEFAULT_BUILDS_KEPT_UNUSED, ENTRIES_DIR, Entries, FILES_DIR, Holds,
    KeptFile, LOCKS_DIR, Lock, MANIFEST, Manifest, Paths, PlacedFile, SCRATCH_DIR, Selects, Taken,
    WAITING_SUFFIX, WRITING_SUFFIX, kept_in, kept_path_taken, nothing_matched, take_entries,
    take_entries_resuming, take_entry,
};
pub use crate::key::{CACHE_KEY_ENCODING, COPIED_KEY_FILE, Key, KeyBuilder, content_of};
pub use crate::pages::{PAGES_BEFORE_A_MERGE, WRITTEN_BY_ANOTHER};
pub use crate::prune::{Pruned, Unused, forget_every_entry, prune, unused};
pub use crate::row::{
    Builder, EntryChange, EntryRow, Input, InputKind, ProcessWriter, Recorded, Trust, change_entry,
    entry_of, last_claimed_at, last_named, record_inputs, state_of, used,
};
pub use crate::seen::{Changed, Why, entries_in, why};
pub use crate::serve::serve;
pub use kept_results::{Each, Problem as EachProblem};

pub fn writer_is_gone(entries: &Entries, key: &str) -> Result<bool, Error> {
    Ok(entries.hold_writing(key, Lock::ExclusiveIfFree)?.is_some())
}

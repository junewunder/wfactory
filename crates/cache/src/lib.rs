#![deny(clippy::print_stdout, clippy::print_stderr)]

mod error;
mod files;
mod prune;
mod row;

pub use crate::error::Error;
pub use crate::files::{
    ASSEMBLING_DIR, BUILDS_DIR, DEFAULT_BUILDS_KEPT_UNUSED, ENTRIES_DIR, Entries, FILES_DIR, Holds,
    KeptFile, LOCKS_DIR, Lock, MANIFEST, Manifest, Paths, PlacedFile, SCRATCH_DIR, Selects, Taken,
    WRITING_SUFFIX, kept_in, kept_path_taken, nothing_matched, take_entries, take_entries_resuming,
    take_entry,
};
pub use crate::prune::{Pruned, prune};
pub use crate::row::{
    Builder, EntryChange, EntryRow, Input, InputKind, ProcessWriter, Recorded, Trust, change_entry,
    entry_of, last_claimed_at, last_named, record_inputs, state_of, used,
};

pub fn writer_is_gone(entries: &Entries, key: &str) -> Result<bool, Error> {
    Ok(entries.hold_writing(key, Lock::ExclusiveIfFree)?.is_some())
}

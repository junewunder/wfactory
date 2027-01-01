use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::Timestamp;
use machines::entry::State;
use store::Store;

use crate::Error;
use crate::files::{Entries, Lock, Selects, Taken, take_entry};
use crate::key::{COPIED_KEY_FILE, Key, KeyBuilder, is_key};
use crate::row::{Builder, EntryChange, ProcessWriter, change_entry, entry_of, record_inputs};

pub const STATE_DATABASE: &str = "state.db";
pub const CACHE_ACTOR: &str = "cache";
pub const STEP_POLL: Duration = Duration::from_secs(2);

#[expect(
    clippy::disallowed_methods,
    reason = "a factory's own code calls the cache with no clock to pass, so the cache reads it at its edge"
)]
pub(crate) fn now() -> Timestamp {
    Timestamp::now()
}

pub struct Cache {
    pub(crate) store: Store,
    pub(crate) entries: Entries,
}

pub enum Entry<'c> {
    Hit(Hit<'c>),
    Miss(Writer<'c>),
}

pub struct Hit<'c> {
    cache: &'c Cache,
    key: String,
    _reading: File,
}

pub struct Writer<'c> {
    cache: &'c mut Cache,
    key: Key,
    me: Builder,
    _writing: File,
    done: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Got {
    Hit,
    Built,
}

struct Everything;

impl Selects for Everything {
    fn selects(&self, path: &str) -> bool {
        path != COPIED_KEY_FILE
    }

    fn patterns(&self) -> &[String] {
        &[]
    }

    fn may_keep_nothing(&self) -> bool {
        true
    }
}

impl Cache {
    pub fn open(state_dir: &Path) -> Result<Cache, Error> {
        let path = state_dir.join(STATE_DATABASE);
        if !path.is_file() {
            return Err(Error::NoStateFolder {
                path: state_dir.to_path_buf(),
            });
        }
        let store = Store::open_reporting_moves(&path, uuid::Uuid::now_v7())?;
        Ok(Cache {
            store,
            entries: Entries::of(state_dir),
        })
    }

    pub fn key(&self, name: &str) -> Result<KeyBuilder<'_>, Error> {
        Ok(KeyBuilder::new(&self.entries, self.store.sql()?, name))
    }

    pub fn entry(&mut self, key: &Key) -> Result<Entry<'_>, Error> {
        loop {
            if let Some(claim) = self.claim_as(key, Lock::Exclusive)? {
                return Ok(self.entry_from(claim));
            }
            self.wait_on_a_step(key.hex())?;
        }
    }

    pub fn try_claim(&mut self, key: &Key) -> Result<Option<Claim>, Error> {
        self.claim_as(key, Lock::ExclusiveIfFree)
    }

    pub fn entry_from(&mut self, claim: Claim) -> Entry<'_> {
        match claim.got {
            Claimed::Hit { reading } => Entry::Hit(Hit {
                cache: self,
                key: claim.key.hex().to_owned(),
                _reading: reading,
            }),
            Claimed::Mine { me, writing } => Entry::Miss(Writer {
                cache: self,
                key: claim.key,
                me,
                _writing: writing,
                done: false,
            }),
        }
    }

    pub fn get_or_build<E>(
        &mut self,
        key: &Key,
        out: &Path,
        build: impl FnOnce(&Path, &Path) -> Result<(), E>,
    ) -> Result<Got, E>
    where
        E: From<Error>,
    {
        let _held = hold_folder(out)?;
        empty_folder(out)?;
        match self.entry(key)? {
            Entry::Hit(hit) => {
                hit.copy_into(out)?;
                Ok(Got::Hit)
            }
            Entry::Miss(writer) => {
                mark_copy(out, key.hex())?;
                let scratch = writer.scratch_dir()?;
                build(&scratch, out)?;
                writer.commit(out)?;
                Ok(Got::Built)
            }
        }
    }

    pub fn wait(&mut self, key: &str) -> Result<Option<Hit<'_>>, Error> {
        if !is_key(key) {
            return Err(Error::NotAKey {
                text: key.to_owned(),
            });
        }
        loop {
            let row = entry_of(self.store.sql()?, key)?;
            match row.map(|row| (row.state, row.builder)) {
                Some((State::Published, _)) => {
                    let reading = self.entries.lock(key, Lock::Shared)?;
                    if let Some(reading) = reading
                        && entry_of(self.store.sql()?, key)?
                            .is_some_and(|row| row.state == State::Published)
                    {
                        return Ok(Some(Hit {
                            cache: self,
                            key: key.to_owned(),
                            _reading: reading,
                        }));
                    }
                }
                Some((State::Building, Some(writer @ Builder::Process(_)))) => {
                    let _ended = self.entries.hold_writing(key, Lock::Shared)?;
                    let gone = entry_of(self.store.sql()?, key)?.is_some_and(|row| {
                        row.state == State::Building && row.builder.as_ref() == Some(&writer)
                    });
                    if gone {
                        return Ok(None);
                    }
                }
                Some((State::Building, Some(Builder::Step(_)))) => {
                    self.wait_on_a_step(key)?;
                }
                _ => return Ok(None),
            }
        }
    }

    pub(crate) fn wait_on_a_step(&self, key: &str) -> Result<(), Error> {
        let _seen = self.entries.hold_waiting(key)?;
        std::thread::sleep(STEP_POLL);
        Ok(())
    }

    pub(crate) fn claim_as(&mut self, key: &Key, how: Lock) -> Result<Option<Claim>, Error> {
        let hex = key.hex();
        loop {
            let row = entry_of(self.store.sql()?, hex)?;
            match row.as_ref().map(|row| (row.state, row.builder.as_ref())) {
                Some((State::Published, _)) => {
                    let Some(reading) = self.entries.lock(hex, Lock::Shared)? else {
                        continue;
                    };
                    if crate::row::used(self.store.sql()?, hex, now())?.is_some() {
                        tracing::info!(name: "cache.hit", key = hex, entry = key.name(), "cache.hit");
                        return Ok(Some(Claim {
                            key: key.clone(),
                            got: Claimed::Hit { reading },
                        }));
                    }
                }
                Some((State::Building, Some(Builder::Step(_)))) => return Ok(None),
                _ => {
                    let Some(writing) = self.entries.hold_writing(hex, how)? else {
                        return Ok(None);
                    };
                    if let Some(me) = self.claim_writing(key)? {
                        tracing::info!(name: "cache.writing", key = hex, entry = key.name(), "cache.writing");
                        return Ok(Some(Claim {
                            key: key.clone(),
                            got: Claimed::Mine { me, writing },
                        }));
                    }
                }
            }
        }
    }

    fn claim_writing(&mut self, key: &Key) -> Result<Option<Builder>, Error> {
        let hex = key.hex();
        let at = now();
        let me = Builder::Process(ProcessWriter {
            pid: std::process::id(),
            token: token(),
        });
        let mut change = self.store.change()?;
        let row = entry_of(change.sql(), hex)?;
        match row.map(|row| (row.state, row.builder)) {
            Some((State::Published, _) | (State::Building, Some(Builder::Step(_)))) => {
                return Ok(None);
            }
            Some((State::Building, Some(gone))) => {
                change_entry(
                    &mut change,
                    hex,
                    EntryChange::BuilderLost { of: gone },
                    CACHE_ACTOR,
                    WRITER_GONE,
                    at,
                )?;
            }
            _ => {}
        }
        record_inputs(&change, hex, key.recorded())?;
        let claimed = change_entry(
            &mut change,
            hex,
            EntryChange::Claim { by: me.clone() },
            CACHE_ACTOR,
            key.name(),
            at,
        )?;
        if claimed.is_none() {
            return Err(Error::NoLongerWriter {
                key: hex.to_owned(),
            });
        }
        change.commit()?;
        let alone = self.entries.lock(hex, Lock::Exclusive)?;
        self.entries.clear(hex)?;
        drop(alone);
        Ok(Some(me))
    }
}

impl Claim {
    pub(crate) fn is_a_hit(&self) -> bool {
        matches!(self.got, Claimed::Hit { .. })
    }
}

pub struct Claim {
    key: Key,
    got: Claimed,
}

enum Claimed {
    Hit { reading: File },
    Mine { me: Builder, writing: File },
}

pub const WRITER_GONE: &str =
    "its writer ended without committing, and the next writer of the key found its lock free";
pub const WRITER_DROPPED: &str = "its writer was dropped without committing";

fn token() -> String {
    uuid::Uuid::now_v7().to_string()
}

impl Hit<'_> {
    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn copy_to(&self, out: &Path) -> Result<Vec<String>, Error> {
        let _held = hold_folder(out)?;
        empty_folder(out)?;
        self.copy_into(out)
    }

    fn copy_into(&self, out: &Path) -> Result<Vec<String>, Error> {
        mark_copy(out, &self.key)?;
        match take_entry(
            &self.cache.store,
            self.cache.entries.state_dir(),
            &self.key,
            out,
            now(),
        )? {
            Taken::Files(files) => Ok(files),
            Taken::NotPublished => Err(Error::Pruned {
                key: self.key.clone(),
            }),
        }
    }
}

fn hold_folder(out: &Path) -> Result<File, Error> {
    let io = |what: &'static str| {
        let path = out.to_path_buf();
        move |source| Error::Io { what, path, source }
    };
    std::fs::create_dir_all(out).map_err(io("create"))?;
    let folder = File::open(out).map_err(io("open"))?;
    folder.lock().map_err(io("lock"))?;
    Ok(folder)
}

fn empty_folder(out: &Path) -> Result<(), Error> {
    let io = |what: &'static str, path: &Path| {
        let path = path.to_path_buf();
        move |source| Error::Io { what, path, source }
    };
    let held: Vec<std::fs::DirEntry> = std::fs::read_dir(out)
        .map_err(io("list", out))?
        .collect::<Result<_, _>>()
        .map_err(io("list", out))?;
    let (markers, files): (Vec<_>, Vec<_>) = held
        .into_iter()
        .partition(|entry| entry.file_name() == COPIED_KEY_FILE);
    if markers.is_empty() && !files.is_empty() {
        return Err(Error::NotTheCachesFolder {
            path: out.to_path_buf(),
        });
    }
    for entry in files.into_iter().chain(markers) {
        let path = entry.path();
        let removed = if entry.file_type().map_err(io("look at", &path))?.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        removed.map_err(io("remove", &path))?;
    }
    Ok(())
}

fn mark_copy(out: &Path, key: &str) -> Result<(), Error> {
    let marker = out.join(COPIED_KEY_FILE);
    std::fs::write(&marker, key).map_err(|source| Error::Io {
        what: "write",
        path: marker,
        source,
    })
}

impl Writer<'_> {
    pub fn key(&self) -> &Key {
        &self.key
    }

    pub fn scratch_dir(&self) -> Result<PathBuf, Error> {
        let scratch = self.cache.entries.scratch(self.key.hex());
        std::fs::create_dir_all(&scratch).map_err(|source| Error::Io {
            what: "create",
            path: scratch.clone(),
            source,
        })?;
        Ok(scratch)
    }

    pub fn commit(mut self, out: &Path) -> Result<(), Error> {
        let hex = self.key.hex().to_owned();
        if !out.is_dir() {
            return Err(Error::NotAFolder {
                path: out.to_path_buf(),
            });
        }
        let entries = &self.cache.entries;
        if let Err(why) = entries.assemble(&hex, out, &Everything)? {
            entries.unassembled(&hex)?;
            return Err(Error::NotKept { why });
        }
        let marked_before = out.join(COPIED_KEY_FILE).exists();
        let published = self.publish_assembled(&hex, out);
        if published.is_err() {
            let entries = &self.cache.entries;
            if let Err(error) = entries.unassembled(&hex) {
                tracing::warn!(name: "cache.assembled_kept", key = hex, why = %error, "cache.assembled_kept");
            }
            if !marked_before && let Err(error) = std::fs::remove_file(out.join(COPIED_KEY_FILE)) {
                tracing::warn!(name: "cache.marker_kept", key = hex, why = %error, "cache.marker_kept");
            }
        }
        published?;
        self.done = true;
        let scratch = self.cache.entries.scratch(&hex);
        if let Err(error) = crate::files::remove_dir(&scratch) {
            tracing::warn!(name: "cache.scratch_kept", key = hex, why = %error, "cache.scratch_kept");
        }
        tracing::info!(name: "cache.committed", key = hex, entry = self.key.name(), "cache.committed");
        Ok(())
    }
}

impl Writer<'_> {
    fn publish_assembled(&mut self, hex: &str, out: &Path) -> Result<(), Error> {
        if let Some(changed) = self
            .key
            .changed_file(&self.cache.entries, self.cache.store.sql()?)?
        {
            return Err(Error::InputChanged { path: changed });
        }
        mark_copy(out, hex)?;
        let at = now();
        let cache = &mut *self.cache;
        let entries = &cache.entries;
        let alone = entries.lock(hex, Lock::Exclusive)?;
        let mut change = cache.store.change()?;
        let ours = entry_of(change.sql(), hex)?.is_some_and(|row| {
            row.state == State::Building && row.builder.as_ref() == Some(&self.me)
        });
        if !ours {
            return Err(Error::NoLongerWriter {
                key: hex.to_owned(),
            });
        }
        entries.replace_in_place(hex)?;
        change_entry(
            &mut change,
            hex,
            EntryChange::Publish {
                by: self.me.clone(),
            },
            CACHE_ACTOR,
            self.key.name(),
            at,
        )?;
        change.commit()?;
        drop(alone);
        Ok(())
    }

    fn fail(&mut self) -> Result<(), Error> {
        let hex = self.key.hex().to_owned();
        let mut change = self.cache.store.change()?;
        change_entry(
            &mut change,
            &hex,
            EntryChange::Fail {
                by: self.me.clone(),
            },
            CACHE_ACTOR,
            WRITER_DROPPED,
            now(),
        )?;
        change.commit()?;
        Ok(())
    }
}

impl Drop for Writer<'_> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        if let Err(error) = self.fail() {
            tracing::warn!(name: "cache.not_failed", key = self.key.hex(), why = %error, "cache.not_failed");
        }
    }
}

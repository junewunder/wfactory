use cache::{Builder, Cache, Entry, Key};

use crate::build::Waiting;
use crate::{Cx, ROOM_LOG_EVERY, Stop, WrittenBy};

impl Cx<'_> {
    pub fn cache(&self) -> Result<Cache, Stop> {
        Ok(Cache::open(self.state_dir)?)
    }

    pub fn cache_entry<'c>(&mut self, cache: &'c mut Cache, key: &Key) -> Result<Entry<'c>, Stop> {
        let mut since = None;
        let mut logged: Option<jiff::Timestamp> = None;
        let mut waiting = Waiting::default();
        let mut described = false;
        let claim = loop {
            match cache.try_claim(key) {
                Ok(Some(claim)) => break claim,
                Ok(None) => {}
                Err(error) => {
                    self.end_build_wait(&mut waiting);
                    return Err(error.into());
                }
            }
            let now = self.clock.now();
            let started = *since.get_or_insert(now);
            if logged.is_none_or(|logged| now.duration_since(logged) >= ROOM_LOG_EVERY) {
                tracing::info!(
                    name: "cache.waits",
                    unit = self.unit.id.0,
                    attempt = self.attempt,
                    key = key.hex(),
                    entry = key.name(),
                    waited_ms = now.duration_since(started).as_millis(),
                    "cache.waits"
                );
                logged = Some(now);
            }
            if !described {
                described = true;
                let by = self.writer_of(key)?;
                self.record_build_wait(&mut waiting, || {
                    waits_for_cache_entry(key.name(), key.hex(), by)
                });
            }
            if self.recalling() {
                self.end_build_wait(&mut waiting);
                return Err(Stop::Recalled);
            }
            self.keep_lease(now)?;
            self.clock.sleep(self.settings.poll);
        };
        self.end_build_wait(&mut waiting);
        if let Some(started) = since {
            tracing::info!(
                name: "cache.waited",
                unit = self.unit.id.0,
                attempt = self.attempt,
                key = key.hex(),
                entry = key.name(),
                waited_ms = self.clock.now().duration_since(started).as_millis(),
                "cache.waited"
            );
        }
        Ok(cache.entry_from(claim))
    }

    fn writer_of(&mut self, key: &Key) -> Result<Option<WrittenBy>, Stop> {
        let row = cache::entry_of(self.store.sql()?, key.hex())?;
        Ok(match row.and_then(|row| row.builder) {
            Some(Builder::Process(writer)) => Some(WrittenBy::Process(writer.pid)),
            Some(Builder::Step(step)) => crate::build::step_writing(
                self.store,
                self.os,
                self.state_dir,
                key.hex(),
                step,
                self.clock.now(),
            )?,
            None => None,
        })
    }
}

pub fn waits_for_cache_entry(name: &str, key: &str, by: Option<WrittenBy>) -> String {
    match by {
        Some(by) => format!(
            "the cache entry {name} under key {} is being written by {by}",
            &key[..12]
        ),
        None => format!(
            "the cache entry {name} under key {} is being handed to its next writer",
            &key[..12]
        ),
    }
}

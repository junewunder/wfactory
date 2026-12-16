use cache::{Builder, Cache, Claim, Entry, Key};

use crate::build::Waiting;
use crate::{Cx, ROOM_LOG_EVERY, Stop, WrittenBy};

const CACHE: &str = "cache";

impl Cx<'_> {
    pub fn cache(&self) -> Result<Cache, Stop> {
        self.refuse_in_a_preview(CACHE)?;
        Ok(Cache::open(self.state_dir)?)
    }

    pub fn cache_entry<'c>(&mut self, cache: &'c mut Cache, key: &Key) -> Result<Entry<'c>, Stop> {
        self.unless_previewing_work(CACHE)?;
        let mut waiting = Waiting::default();
        let claimed = self.wait_for_key(cache, key, &mut waiting);
        self.end_build_wait(&mut waiting);
        Ok(cache.entry_from(claimed?))
    }

    fn wait_for_key(
        &mut self,
        cache: &mut Cache,
        key: &Key,
        waiting: &mut Waiting,
    ) -> Result<Claim, Stop> {
        let mut since = None;
        let mut logged: Option<jiff::Timestamp> = None;
        let mut described: Option<Option<WrittenBy>> = None;
        let claim = loop {
            if let Some(claim) = cache.try_claim(key)? {
                break claim;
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
            let builder =
                cache::entry_of(self.store.sql()?, key.hex())?.and_then(|row| row.builder);
            let by = self.writer_of(key, builder.as_ref())?;
            if described != Some(by) {
                self.end_build_wait(waiting);
                self.record_build_wait(waiting, || {
                    waits_for_cache_entry(key.name(), key.hex(), by)
                });
                described = Some(by);
            }
            if self.recalling() {
                return Err(Stop::Recalled);
            }
            self.keep_lease(now)?;
            self.clock.sleep(self.settings.poll);
        };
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
        Ok(claim)
    }

    fn writer_of(
        &mut self,
        key: &Key,
        builder: Option<&Builder>,
    ) -> Result<Option<WrittenBy>, Stop> {
        Ok(match builder {
            Some(Builder::Process(writer)) => Some(WrittenBy::Process(writer.pid)),
            Some(Builder::Step(step)) => crate::build::step_writing(
                self.store,
                self.os,
                self.state_dir,
                key.hex(),
                *step,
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

use cache::{Cache, Entry, Key};

use crate::{Cx, ROOM_LOG_EVERY, Stop};

impl Cx<'_> {
    pub fn cache(&self) -> Result<Cache, Stop> {
        Ok(Cache::open(self.state_dir)?)
    }

    pub fn cache_entry<'c>(&mut self, cache: &'c mut Cache, key: &Key) -> Result<Entry<'c>, Stop> {
        let mut since = None;
        let mut logged: Option<jiff::Timestamp> = None;
        let held = loop {
            if let Some(held) = cache.try_lock(key)? {
                break held;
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
        Ok(cache.entry_holding(key, held)?)
    }
}

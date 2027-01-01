use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;

use jiff::{SignedDuration, Timestamp};
use kept_results::{AFew, Each, Failed, Shelf, Turn};
use rusqlite::params;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::Error;
use crate::cache::{Cache, Claim, Entry, now};
use crate::files::{DEFAULT_BUILDS_KEPT_UNUSED, FILES_DIR, Lock, io};
use crate::key::{Key, PAGE_INPUT};

pub const PAGES_BEFORE_A_MERGE: u32 = 32;
pub const WRITTEN_BY_ANOTHER: &str =
    "another process is making results of the same name, and these were too few to wait for it";
const PAGE_FILE: &str = "page";
const NOT_THERE: &[u8] = b"not there";
const WRITTEN_AGAIN_AFTER: SignedDuration = SignedDuration::from_hours(7 * 24);

impl Cache {
    #[doc = "The result of each item, for many small ones at once: a folder of its own for each, as `get_or_build` keeps, would cost more than the results. `shared` is the key of what they all depend on. `make` gets the items that have no kept result, a batch at a time, as they read back from the JSON their keys are made from, so nothing of an item reaches it that its key leaves out."]
    pub fn get_or_build_each<I, T, E>(
        &mut self,
        shared: &Key,
        items: &[I],
        make: impl FnMut(Vec<I>) -> Result<Vec<T>, E>,
    ) -> Result<Each<T>, E>
    where
        I: Serialize + DeserializeOwned,
        T: Serialize + DeserializeOwned,
        E: From<Error>,
    {
        let mut pages = Pages::of(self, shared);
        let got = kept_results::each(&mut pages, items, AFew::AreMade, make).map_err(|failed| {
            match failed {
                Failed::Shelf(error) => E::from(error),
                Failed::Problem(problem) => E::from(Error::from(problem)),
                Failed::Make(error) => error,
            }
        })?;
        pages.keeps_what_was_wanted();
        drop(pages);
        if got.made > 0
            && let Some(path) =
                shared.changed_file(&self.entries, self.store.sql().map_err(Error::from)?)?
        {
            return Err(E::from(Error::InputChanged { path }));
        }
        tracing::info!(name: "cache.each", entry = shared.name(), items = items.len(), made = got.made, not_kept = got.not_kept, "cache.each");
        Ok(got)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Line {
    wanted_at: i64,
    json: String,
}

pub(crate) struct Pages<'c> {
    cache: &'c mut Cache,
    shared: Key,
    read: BTreeSet<u32>,
    lines: BTreeMap<String, Line>,
    aged: BTreeSet<String>,
    claim: Option<(u32, Claim)>,
}

fn is_merged(page: u32) -> bool {
    (page + 1).is_multiple_of(PAGES_BEFORE_A_MERGE)
}

fn lines_of(text: &str) -> Option<BTreeMap<String, Line>> {
    if !text.is_empty() && !text.ends_with('\n') {
        return None;
    }
    text.lines()
        .map(|line| {
            let mut parts = line.splitn(3, ' ');
            let key = parts.next()?.to_owned();
            let wanted_at = parts.next()?.parse().ok()?;
            let json = parts.next()?.to_owned();
            Some((key, Line { wanted_at, json }))
        })
        .collect()
}

fn text_of(lines: &BTreeMap<String, Line>) -> String {
    lines
        .iter()
        .map(|(key, line)| format!("{key} {} {}\n", line.wanted_at, line.json))
        .collect()
}

impl<'c> Pages<'c> {
    pub(crate) fn of(cache: &'c mut Cache, shared: &Key) -> Pages<'c> {
        Pages {
            cache,
            shared: shared.clone(),
            read: BTreeSet::new(),
            lines: BTreeMap::new(),
            aged: BTreeSet::new(),
            claim: None,
        }
    }

    fn published(&self) -> Result<BTreeSet<u32>, Error> {
        let named: Vec<(String, String)> = self
            .cache
            .store
            .sql()?
            .prepare(
                "SELECT key, json_extract(inputs, '$.inputs[#-1].shown') FROM cache_entry
                 WHERE name = ?1 AND state = 'published'
                   AND json_extract(inputs, '$.inputs[#-1].name') = ?2",
            )?
            .query_map(params![self.shared.name(), PAGE_INPUT], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<Result<_, _>>()?;
        let mut pages = BTreeSet::new();
        for (key, number) in named {
            if let Ok(number) = number.parse()
                && self.shared.page(number)?.hex() == key
            {
                pages.insert(number);
            }
        }
        Ok(pages)
    }

    fn unread(&self) -> Result<Vec<u32>, Error> {
        let pages = self.published()?;
        let from = pages.iter().rev().copied().find(|page| is_merged(*page));
        Ok(pages
            .range(from.unwrap_or(0)..)
            .filter(|page| !self.read.contains(page))
            .copied()
            .collect())
    }

    fn page(&self, number: u32) -> Result<BTreeMap<String, Line>, Error> {
        let key = self.shared.page(number)?;
        let _reading = self.cache.entries.lock(key.hex(), Lock::Shared)?;
        if crate::row::used(self.cache.store.sql()?, key.hex(), now())?.is_none() {
            return Ok(BTreeMap::new());
        }
        let path = self
            .cache
            .entries
            .entry(key.hex())
            .join(FILES_DIR)
            .join(PAGE_FILE);
        let text = match std::fs::read(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => NOT_THERE.to_vec(),
            Err(error) => return Err(io("read", &path)(error)),
        };
        let lines = std::str::from_utf8(&text).ok().and_then(lines_of);
        Ok(lines.unwrap_or_else(|| {
            tracing::warn!(name: "cache.page_unreadable", key = key.hex(), entry = key.name(), path = %path.display(), "cache.page_unreadable");
            BTreeMap::new()
        }))
    }

    fn claim_page(&mut self, wait: bool) -> Result<Option<(u32, Claim)>, Error> {
        let last = self.published()?.last().copied();
        let number = last
            .max(self.read.last().copied())
            .map_or(0, |last| last + 1);
        let key = self.shared.page(number)?;
        loop {
            let how = if wait {
                Lock::Exclusive
            } else {
                Lock::ExclusiveIfFree
            };
            match self.cache.claim_as(&key, how)? {
                Some(claim) => return Ok(Some((number, claim))),
                None if wait => self.cache.wait_on_a_step(key.hex())?,
                None => return Ok(None),
            }
        }
    }

    pub(crate) fn keeps_what_was_wanted(&mut self) {
        if self.aged.is_empty() {
            return;
        }
        let kept = match self.claim(false) {
            Ok(Turn::Yours) => self.keep(BTreeMap::new()).map(drop),
            Ok(Turn::ThereIsMore | Turn::NotKept(_)) => Ok(()),
            Err(error) => Err(error),
        };
        if let Err(error) = kept {
            tracing::warn!(name: "cache.wanted_not_kept", entry = self.shared.name(), why = %error, "cache.wanted_not_kept");
        }
    }

    fn merged(&self, now: Timestamp) -> BTreeMap<String, Line> {
        let oldest = now
            .checked_sub(DEFAULT_BUILDS_KEPT_UNUSED)
            .unwrap_or(Timestamp::MIN)
            .as_millisecond();
        self.lines
            .iter()
            .filter(|(_, line)| line.wanted_at >= oldest)
            .map(|(key, line)| (key.clone(), line.clone()))
            .collect()
    }
}

impl Shelf for Pages<'_> {
    type Error = Error;

    fn read(&mut self, wanted: &[String]) -> Result<BTreeMap<String, String>, Error> {
        let mut new = BTreeMap::new();
        for number in self.unread()? {
            new.extend(self.page(number)?);
            self.read.insert(number);
        }
        let now = now();
        let at = now.as_millisecond();
        let aged = now
            .checked_sub(WRITTEN_AGAIN_AFTER)
            .unwrap_or(Timestamp::MIN)
            .as_millisecond();
        let mut found = BTreeMap::new();
        for key in wanted {
            if let Some(line) = new.get_mut(key) {
                if line.wanted_at < aged {
                    self.aged.insert(key.clone());
                }
                line.wanted_at = at;
                found.insert(key.clone(), line.json.clone());
            }
        }
        self.lines.extend(new);
        Ok(found)
    }

    fn claim(&mut self, wait: bool) -> Result<Turn, Error> {
        if !self.unread()?.is_empty() {
            return Ok(Turn::ThereIsMore);
        }
        Ok(match self.claim_page(wait)? {
            None => Turn::NotKept(WRITTEN_BY_ANOTHER.to_owned()),
            Some((_, claim)) if claim.is_a_hit() => Turn::ThereIsMore,
            Some(mine) => {
                self.claim = Some(mine);
                Turn::Yours
            }
        })
    }

    fn keep(&mut self, made: BTreeMap<String, String>) -> Result<Option<String>, Error> {
        let Some((number, claim)) = self.claim.take() else {
            return Ok(Some(WRITTEN_BY_ANOTHER.to_owned()));
        };
        let at = now();
        let aged = std::mem::take(&mut self.aged);
        let aged = aged
            .iter()
            .filter_map(|key| Some((key.clone(), self.lines.get(key)?.clone())));
        let made = made.into_iter().map(|(key, json)| {
            let wanted_at = at.as_millisecond();
            (key, Line { wanted_at, json })
        });
        let made: BTreeMap<String, Line> = aged.chain(made).collect();
        self.lines.extend(made.clone());
        let lines = if is_merged(number) {
            self.merged(at)
        } else {
            made
        };
        let Entry::Miss(writer) = self.cache.entry_from(claim) else {
            return Ok(Some(WRITTEN_BY_ANOTHER.to_owned()));
        };
        let out = writer.scratch_dir()?.join(FILES_DIR);
        std::fs::create_dir_all(&out).map_err(io("create", &out))?;
        let path = out.join(PAGE_FILE);
        std::fs::write(&path, text_of(&lines)).map_err(io("write", &path))?;
        writer.commit(&out)?;
        self.read.insert(number);
        Ok(None)
    }
}

impl Drop for Pages<'_> {
    fn drop(&mut self) {
        if let Some((_, claim)) = self.claim.take() {
            drop(self.cache.entry_from(claim));
        }
    }
}
